//! Statistics: one per [`Column`] method, each computing only what it
//! needs, or several for several columns in one pass ([`DataFrame::stats`],
//! [`DataFrame::describe`]). Exact; on a sample, call them on
//! `df.sample(fraction, seed)?`.

use std::sync::Arc;

use arrow::array::{Array, ArrayRef, StringArray};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;
use arrow::row::{RowConverter, SortField};

use super::{Column, ColumnRef, DataFrame};
use crate::error::Result;
use crate::ops::Columns;
use crate::plan::Task;
use crate::stats::{Aggregate, ColumnStats, Interpolation, Needs, Stat, StatValue};

impl DataFrame {
    /// Rows, nulls, min and max of `column` from the footer of the Parquet
    /// file read last, without reading data or running pending steps: when
    /// every step since keeps the column's values (picking or renaming
    /// columns, formulas on others, sort, reverse; inserted rows count as
    /// nulls) and the file has them for every row group. The other fields
    /// are unset.
    pub fn footer_stats(&self, column: impl ColumnRef) -> Option<ColumnStats> {
        let position = column.position(self.schema_ref()).ok()?;
        let (footer, schema, name, added) = self.node.file_column(position)?;
        let mut stats = crate::stats::quick_stats(&footer, &schema, &name)?;
        stats.column = self.schema_ref().field(position).name().clone();
        stats.count += added;
        stats.nulls += added;
        Some(stats)
    }

    /// The running statistics of the columns at `positions`, each with what
    /// its `needs` say, in one pass.
    fn aggregate(&self, positions: &[usize], needs: &[Needs]) -> Result<Vec<Aggregate>> {
        let schema = self.schema();
        let fields: Vec<(String, DataType)> = positions
            .iter()
            .map(|&p| {
                (
                    schema.field(p).name().clone(),
                    schema.field(p).data_type().clone(),
                )
            })
            .collect();
        let new = {
            let (fields, needs) = (fields.clone(), needs.to_vec());
            move || -> Result<Vec<Aggregate>> {
                fields
                    .iter()
                    .zip(&needs)
                    .map(|((name, data_type), needs)| Aggregate::new(*needs, data_type, name))
                    .collect()
            }
        };
        let mut whole = new()?;
        let pieces = self.node.read_parallel(
            Some(positions.to_vec()),
            self.reporting(Task::Computing),
            move |batches, first| {
                let mut piece = new()?;
                let mut row = first as u64;
                for batch in &batches {
                    for (aggregate, column) in piece.iter_mut().zip(batch.columns()) {
                        aggregate.add(column, row)?;
                    }
                    row += batch.num_rows() as u64;
                }
                Ok(piece)
            },
        );
        for piece in pieces {
            for (mine, theirs) in whole.iter_mut().zip(piece?) {
                mine.merge(theirs)?;
            }
        }
        if let Some(progress) = &self.progress {
            whole.iter_mut().for_each(|a| a.set_progress(progress));
        }
        Ok(whole)
    }

    /// `columns` (by name) read in pieces on all cores, each handed to `map`
    /// in order with its first row.
    pub(crate) fn read_columns_parallel<T: Send + 'static>(
        &self,
        columns: &[String],
        map: impl Fn(Vec<RecordBatch>, usize) -> Result<T> + Send + Sync + 'static,
    ) -> crate::parallel::Ordered<T> {
        let positions = columns
            .iter()
            .filter_map(|c| self.schema_ref().index_of(c).ok())
            .collect();
        self.node.read_parallel(Some(positions), None, map)
    }

    /// `stats` of each of `columns` (`..` for all), in one pass: one list
    /// per column, in the order given.
    pub fn stats(
        &self,
        columns: impl Into<Columns>,
        stats: &[Stat],
    ) -> Result<Vec<Vec<StatValue>>> {
        let positions = columns.into().positions(self.schema_ref())?;
        let needs = vec![Needs::of(stats); positions.len()];
        let aggregates = self.aggregate(&positions, &needs)?;
        aggregates
            .into_iter()
            .zip(&positions)
            .map(|(mut aggregate, &position)| {
                stats
                    .iter()
                    .map(|&stat| match stat {
                        Stat::Mode => self.mode_value(&aggregate, position),
                        stat => aggregate.finish(stat),
                    })
                    .collect()
            })
            .collect()
    }

    /// The mode found by `aggregate`, read from the column.
    fn mode_value(&self, aggregate: &Aggregate, position: usize) -> Result<StatValue> {
        Ok(StatValue::Value(match aggregate.mode_row() {
            Some(row) => self.value(row as usize, position)?,
            None => arrow::array::new_null_array(self.schema_ref().field(position).data_type(), 1),
        }))
    }

    /// A summary of every column, as a frame: a `statistic` column naming
    /// each row (`count`, `null_count`, `n_unique`, `mean`, `std`, `min`,
    /// `25%`, `50%`, `75%`, `max`) and the columns' values as text (empty
    /// where a statistic doesn't apply). In one pass.
    pub fn describe(&self) -> Result<DataFrame> {
        const ROWS: [&str; 10] = [
            "count",
            "null_count",
            "n_unique",
            "mean",
            "std",
            "min",
            "25%",
            "50%",
            "75%",
            "max",
        ];
        let schema = self.schema();
        let positions: Vec<usize> = (0..schema.fields().len()).collect();
        // What applies to each column: counts always, distinct and range
        // when its values compare, the rest for numbers.
        let applies: Vec<(bool, bool)> = schema
            .fields()
            .iter()
            .map(|f| {
                let sortable =
                    RowConverter::supports_fields(&[SortField::new(f.data_type().clone())]);
                let numeric = f.data_type().is_numeric() || f.data_type().is_temporal();
                (sortable, numeric)
            })
            .collect();
        let needs: Vec<Needs> = applies
            .iter()
            .map(|&(sortable, numeric)| {
                let mut stats = vec![Stat::CountValues];
                if sortable {
                    stats.extend([Stat::NUnique, Stat::Min, Stat::Max]);
                }
                if numeric {
                    stats.extend([Stat::Mean, Stat::Median]);
                }
                Needs::of(&stats)
            })
            .collect();
        let aggregates = self.aggregate(&positions, &needs)?;
        let mut columns: Vec<ArrayRef> = vec![Arc::new(StringArray::from(ROWS.to_vec()))];
        let mut fields = vec![Field::new("statistic", DataType::Utf8, false)];
        for ((mut aggregate, &(sortable, numeric)), field) in
            aggregates.into_iter().zip(&applies).zip(schema.fields())
        {
            let count = |a: &mut Aggregate, stat| -> Result<Option<String>> {
                Ok(a.finish(stat)?.as_count().map(|n| n.to_string()))
            };
            let number = |x: Option<f64>| {
                x.and_then(|x| {
                    text(&(Arc::new(arrow::array::Float64Array::from(vec![x])) as ArrayRef))
                })
            };
            let value = |a: &mut Aggregate, stat| -> Result<Option<String>> {
                Ok(match a.finish(stat)? {
                    StatValue::Value(v) => text(&v),
                    _ => None,
                })
            };
            let quantile = |a: &mut Aggregate, q| -> Result<Option<String>> {
                Ok(number(a.quantile(q, Interpolation::Linear)?))
            };
            let mean = |a: &mut Aggregate| -> Result<Option<String>> {
                Ok(number(a.finish(Stat::Mean)?.as_number()))
            };
            let none = || Ok(None);
            let cells: Vec<Option<String>> = vec![
                count(&mut aggregate, Stat::CountValues)?,
                count(&mut aggregate, Stat::CountNulls)?,
                match sortable {
                    true => count(&mut aggregate, Stat::NUnique),
                    false => none(),
                }?,
                match numeric {
                    true => mean(&mut aggregate),
                    false => none(),
                }?,
                numeric
                    .then(|| number(aggregate.variance(false).map(f64::sqrt)))
                    .flatten(),
                match sortable {
                    true => value(&mut aggregate, Stat::Min),
                    false => none(),
                }?,
                match numeric {
                    true => quantile(&mut aggregate, 0.25),
                    false => none(),
                }?,
                match numeric {
                    true => quantile(&mut aggregate, 0.5),
                    false => none(),
                }?,
                match numeric {
                    true => quantile(&mut aggregate, 0.75),
                    false => none(),
                }?,
                match sortable {
                    true => value(&mut aggregate, Stat::Max),
                    false => none(),
                }?,
            ];
            columns.push(Arc::new(StringArray::from(cells)));
            fields.push(Field::new(field.name(), DataType::Utf8, true));
        }
        let schema = Arc::new(Schema::new(fields));
        let batch = RecordBatch::try_new(schema.clone(), columns)?;
        DataFrame::from_batches(schema, vec![batch])
    }
}

/// One value as text, `None` when null.
fn text(value: &ArrayRef) -> Option<String> {
    if value.is_null(0) {
        return None;
    }
    let text = arrow::compute::cast(value, &DataType::Utf8).ok()?;
    text.as_any()
        .downcast_ref::<StringArray>()
        .map(|s| s.value(0).to_owned())
}

impl Column {
    /// The running statistics of this column for `stats`.
    fn aggregate(&self, stats: &[Stat]) -> Result<Aggregate> {
        let mut all = self
            .frame
            .aggregate(&[self.position], &[Needs::of(stats)])?;
        Ok(all.remove(0))
    }

    fn one(&self, stat: Stat) -> Result<StatValue> {
        self.aggregate(&[stat])?.finish(stat)
    }

    fn count(&self, stat: Stat) -> Result<u64> {
        Ok(self.one(stat)?.as_count().unwrap_or(0))
    }

    fn number(&self, stat: Stat) -> Result<Option<f64>> {
        Ok(self.one(stat)?.as_number())
    }

    fn value_of(&self, stat: Stat) -> Result<ArrayRef> {
        match self.one(stat)? {
            StatValue::Value(value) => Ok(value),
            _ => Ok(arrow::array::new_null_array(self.data_type(), 1)),
        }
    }

    /// Values that aren't null.
    pub fn count_values(&self) -> Result<u64> {
        self.count(Stat::CountValues)
    }

    pub fn count_nulls(&self) -> Result<u64> {
        self.count(Stat::CountNulls)
    }

    /// Distinct values, nulls left out.
    pub fn n_unique(&self) -> Result<u64> {
        self.count(Stat::NUnique)
    }

    /// The smallest value (an array of one; null when there are none).
    pub fn min(&self) -> Result<ArrayRef> {
        self.value_of(Stat::Min)
    }

    /// The largest value (an array of one; null when there are none).
    pub fn max(&self) -> Result<ArrayRef> {
        self.value_of(Stat::Max)
    }

    /// The sum of the numbers (0 when there are none).
    pub fn sum(&self) -> Result<f64> {
        Ok(self.number(Stat::Sum)?.unwrap_or(0.0))
    }

    /// The mean (dates and times: of their underlying numbers).
    pub fn mean(&self) -> Result<Option<f64>> {
        self.number(Stat::Mean)
    }

    /// The median, interpolating linearly.
    pub fn median(&self) -> Result<Option<f64>> {
        self.number(Stat::Median)
    }

    /// The standard deviation: of a sample when `sample` (dividing by
    /// n − 1), of the whole population otherwise (dividing by n).
    pub fn std(&self, sample: bool) -> Result<Option<f64>> {
        Ok(self.var(sample)?.map(f64::sqrt))
    }

    /// The variance: of a sample when `sample` (dividing by n − 1), of the
    /// whole population otherwise (dividing by n).
    pub fn var(&self, sample: bool) -> Result<Option<f64>> {
        Ok(self.aggregate(&[Stat::Var(sample)])?.variance(sample))
    }

    /// The `q` quantile (0 to 1), taken between values as `how` says:
    /// `x.quantile(0.25, Interpolation::Linear)`.
    pub fn quantile(&self, q: f64, how: Interpolation) -> Result<Option<f64>> {
        self.aggregate(&[Stat::Quantile(q)])?.quantile(q, how)
    }

    /// The most frequent value (the first to appear, of equals; an array of
    /// one, null when there are none).
    pub fn mode(&self) -> Result<ArrayRef> {
        let aggregate = self.aggregate(&[Stat::Mode])?;
        match self.frame.mode_value(&aggregate, self.position)? {
            StatValue::Value(value) => Ok(value),
            _ => Ok(arrow::array::new_null_array(self.data_type(), 1)),
        }
    }

    /// The skewness: of a sample when `sample` (bias-corrected, as
    /// pandas), of the whole population otherwise (m₃/m₂^1.5).
    pub fn skew(&self, sample: bool) -> Result<Option<f64>> {
        self.number(Stat::Skew(sample))
    }

    /// The excess kurtosis: of a sample when `sample` (bias-corrected, as
    /// pandas), of the whole population otherwise (m₄/m₂² − 3).
    pub fn kurtosis(&self, sample: bool) -> Result<Option<f64>> {
        self.number(Stat::Kurtosis(sample))
    }
}
