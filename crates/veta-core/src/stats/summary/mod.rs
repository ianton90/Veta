//! Per-column statistics: count, nulls, distinct, min, max, mean and
//! standard deviation (of numbers, dates, times and durations), and text
//! lengths, computed in one streaming pass over the document's output.
//!
//! Distinct values are counted exactly (by 64-bit hash) up to
//! [`EXACT_DISTINCT_LIMIT`] values, then estimated with HyperLogLog.
//! `quick_stats` reads nulls, min and max from a Parquet footer without
//! touching the data ([`DataFrame::footer_stats`](crate::DataFrame::footer_stats)).

use arrow::array::{Array, ArrayRef};
use arrow::datatypes::{DataType, SchemaRef};
use arrow::util::display::array_value_to_string;
use serde::Serialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::accumulator::Accumulator;
pub use super::distribution::Distribution;
use super::full::full_column;
use crate::error::{Error, Result, invalid};
use crate::frame::DataFrame;

/// Distinct values counted exactly before switching to an estimate.
pub const EXACT_DISTINCT_LIMIT: usize = 1_000_000;

/// Statistics of one column.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ColumnStats {
    pub column: String,
    #[serde(rename = "type")]
    pub type_name: String,
    /// Rows looked at.
    pub count: u64,
    pub nulls: u64,
    /// Distinct non-null values; `None` if the type can't be compared.
    pub distinct: Option<u64>,
    /// Whether `distinct` is an estimate (too many values to count).
    pub distinct_estimated: bool,
    /// Smallest and largest non-null values, as one-value arrays of the
    /// column's type; only for numbers, dates, times and durations (the
    /// order of text or booleans says nothing about the data). Written as
    /// text in JSON; front ends format them for display.
    #[serde(serialize_with = "value_as_text")]
    pub min: Option<ArrayRef>,
    #[serde(serialize_with = "value_as_text")]
    pub max: Option<ArrayRef>,
    /// Mean, as a one-value array: a float for numbers; for dates, times,
    /// timestamps and durations, in the column's type. A number in JSON
    /// for numbers, text otherwise.
    #[serde(serialize_with = "value_as_json")]
    pub mean: Option<ArrayRef>,
    /// Sample standard deviation, like the mean; a duration for dates,
    /// times and timestamps.
    #[serde(serialize_with = "value_as_json")]
    pub std_dev: Option<ArrayRef>,
    /// Lengths of text values, in characters.
    pub text_lengths: Option<TextLengths>,
    /// Quartiles of numbers, dates, times and durations.
    pub quartiles: Option<Quartiles>,
    /// How those values are spread (histogram and density), in their
    /// underlying numbers.
    pub distribution: Option<Distribution>,
    /// The most frequent values, most frequent first (none when no value
    /// is there twice).
    pub top_values: Vec<TopValue>,
    /// Whether the top values' counts are estimates (too many distinct
    /// values to count each).
    pub top_estimated: bool,
}

/// How many most frequent values statistics list.
pub const TOP_VALUES: usize = 10;

/// A frequent value and how many times it is there.
#[derive(Debug, Clone, Serialize)]
pub struct TopValue {
    /// One-value array of the column's type; text in JSON.
    #[serde(serialize_with = "one_value_as_text")]
    pub value: ArrayRef,
    pub count: u64,
}

impl PartialEq for TopValue {
    fn eq(&self, other: &Self) -> bool {
        self.value.to_data() == other.value.to_data() && self.count == other.count
    }
}

fn one_value_as_text<S: serde::Serializer>(
    value: &ArrayRef,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    value_as_text(&Some(value.clone()), serializer)
}

/// The first quartile, median and third quartile, as one-value arrays like
/// the mean.
#[derive(Debug, Clone, Serialize)]
pub struct Quartiles {
    #[serde(serialize_with = "one_value_as_json")]
    pub low: ArrayRef,
    #[serde(serialize_with = "one_value_as_json")]
    pub median: ArrayRef,
    #[serde(serialize_with = "one_value_as_json")]
    pub high: ArrayRef,
    /// Estimated from a sample of [`SAMPLE_SIZE`](super::SAMPLE_SIZE)
    /// values (there were more).
    pub estimated: bool,
}

/// Lengths of a text column's values, in characters.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TextLengths {
    pub min: u64,
    pub max: u64,
    pub mean: f64,
}

/// A statistics pass, detached from the document so it can run on another
/// thread. Create it with [`StatsJob::new`].
#[derive(Debug, Clone)]
pub struct StatsJob {
    frame: DataFrame,
    columns: Vec<String>,
    options: StatsOptions,
}

/// What a statistics pass computes beyond the basic statistics (count,
/// nulls, distinct, min, max, mean, standard deviation, quartiles), and
/// whether it computes everything in full.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatsOptions {
    /// Distinct counts, quartiles and top-value counts from every value
    /// (one more pass per column, and memory for its values), instead of
    /// estimates past [`EXACT_DISTINCT_LIMIT`] distinct values,
    /// [`SAMPLE_SIZE`](super::SAMPLE_SIZE) values and
    /// [`COUNTED_LIMIT`](super::COUNTED_LIMIT) counted values.
    pub exact: bool,
    /// The most frequent values.
    pub top_values: bool,
    /// Text lengths.
    pub text_lengths: bool,
    /// The values' distribution (histogram and density), for drawing.
    pub distribution: bool,
}

impl StatsOptions {
    /// Everything, estimated where that is faster: what the desktop app
    /// shows.
    pub const ALL: StatsOptions = StatsOptions {
        exact: false,
        top_values: true,
        text_lengths: true,
        distribution: true,
    };
}

impl StatsJob {
    /// Statistics of `columns` (all columns when empty) of `frame`.
    pub fn new(frame: DataFrame, columns: Vec<String>) -> Result<Self> {
        let schema = frame.schema();
        for column in &columns {
            schema
                .index_of(column)
                .map_err(|_| invalid!(ColumnNotFound, column = column))?;
        }
        let columns = if columns.is_empty() {
            schema.fields().iter().map(|f| f.name().clone()).collect()
        } else {
            columns
        };
        Ok(Self {
            frame,
            columns,
            options: StatsOptions::default(),
        })
    }

    /// Computes what `options` asks for (the basic statistics, estimated
    /// where faster, by default).
    pub fn with_options(mut self, options: StatsOptions) -> Self {
        self.options = options;
        self
    }

    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Runs the pass. `progress` gets the fraction done and returns `false`
    /// to cancel ([`Error::Cancelled`]).
    pub fn run(self, progress: &mut dyn FnMut(f32) -> bool) -> Result<Vec<ColumnStats>> {
        let schema = self.frame.schema();
        let indices = self
            .columns
            .iter()
            .map(|c| schema.index_of(c))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut accumulators: Vec<Accumulator> = self
            .columns
            .iter()
            .zip(&indices)
            .map(|(c, &i)| {
                Accumulator::new(c.clone(), schema.field(i).data_type().clone(), self.options)
            })
            .collect();
        let rows = self.frame.num_rows()?;
        let options = self.options;
        // In exact mode a full pass per column follows the shared one; the
        // progress counts them all alike.
        let passes = match options.exact {
            true => 1 + accumulators.len(),
            false => 1,
        } as f32;
        // Pieces are read and counted on several threads, and the counts
        // added up in order. Once a column has too many distinct values to
        // count each (or to count at all), later pieces start that way.
        // Flags: 1 stopped counting, 2 estimating.
        let fields: Vec<(String, DataType)> = self
            .columns
            .iter()
            .zip(&indices)
            .map(|(c, &i)| (c.clone(), schema.field(i).data_type().clone()))
            .collect();
        let estimating: Arc<Vec<AtomicU8>> =
            Arc::new(fields.iter().map(|_| AtomicU8::new(0)).collect());
        let flags = estimating.clone();
        let pieces = self
            .frame
            .read_columns_parallel(&self.columns, move |batches, first| {
                let mut counted = Vec::with_capacity(fields.len());
                for ((name, data_type), flag) in fields.iter().zip(flags.iter()) {
                    let mut acc = Accumulator::new(name.clone(), data_type.clone(), options);
                    if let Some(distinct) = &mut acc.distinct {
                        match flag.load(Ordering::Relaxed) {
                            2 => distinct.start_estimating(),
                            1 => distinct.stop_counting(),
                            _ => {}
                        }
                    }
                    counted.push(acc);
                }
                let mut rows = 0;
                for batch in &batches {
                    for acc in &mut counted {
                        let column = batch
                            .column_by_name(&acc.column)
                            .ok_or_else(|| invalid!(StatsFailed))?;
                        acc.add(column, (first + rows) as u64)?;
                    }
                    rows += batch.num_rows();
                }
                Ok((counted, rows))
            });
        let mut done = 0;
        for piece in pieces {
            let (counted, n) = piece?;
            // Columns are added up at the same time.
            std::thread::scope(|scope| {
                for ((acc, piece), flag) in
                    accumulators.iter_mut().zip(counted).zip(estimating.iter())
                {
                    scope.spawn(move || {
                        acc.merge(piece);
                        if let Some(distinct) = &acc.distinct {
                            let state = match () {
                                _ if distinct.estimated() => 2,
                                _ if distinct.sampled_counts() => 1,
                                _ => 0,
                            };
                            flag.store(state, Ordering::Relaxed);
                        }
                    });
                }
            });
            done += n;
            if !progress(done as f32 / rows.max(1) as f32 / passes) {
                return Err(Error::Cancelled);
            }
        }
        let mut stats = Vec::with_capacity(accumulators.len());
        for (k, acc) in accumulators.into_iter().enumerate() {
            let column = [acc.column.clone()];
            // Reading the column is most of its pass; sorting its numbers on
            // disk, when they don't fit memory, the rest.
            let mut column_progress = |f: f32| progress((1.0 + k as f32 + f) / passes);
            let full = match options.exact && (acc.hashable() || acc.numeric()) {
                true => {
                    let top = if options.top_values { TOP_VALUES } else { 0 };
                    let mut reading = |f: f32| column_progress(0.8 * f);
                    Some(full_column(
                        &self.frame,
                        0..rows,
                        &acc.column,
                        acc.hashable().then(|| acc.data_type().clone()),
                        top,
                        acc.numeric(),
                        &mut reading,
                    )?)
                }
                false => None,
            };
            // The most frequent values, read back from a row holding each.
            let mut sorting = |f: f32| column_progress(0.8 + 0.2 * f);
            let (mut column_stats, top) = acc.finish(full, &mut sorting)?;
            for (row, count) in top {
                let row = row as usize;
                let batch = self.frame.rows(row..row + 1)?;
                if let (1, Some(value)) = (batch.num_rows(), batch.column_by_name(&column[0])) {
                    let value = value.clone();
                    column_stats.top_values.push(TopValue { value, count });
                }
            }
            stats.push(column_stats);
        }
        Ok(stats)
    }
}

/// Nulls, min and max of a top-level column from the Parquet footer, when
/// every row group has them. Count and the other fields stay unset (zero /
/// `None`) except `count`, which is the file's row count.
pub(crate) fn quick_stats(
    metadata: &parquet::file::metadata::ParquetMetaData,
    schema: &SchemaRef,
    column: &str,
) -> Option<ColumnStats> {
    use parquet::arrow::arrow_reader::statistics::StatisticsConverter;
    let field = schema.field_with_name(column).ok()?;
    let converter = StatisticsConverter::try_new(
        column,
        schema.as_ref(),
        metadata.file_metadata().schema_descr(),
    )
    .ok()?;
    let groups = metadata.row_groups();
    let nulls = converter.row_group_null_counts(groups.iter()).ok()?;
    if nulls.null_count() > 0 {
        return None;
    }
    let mut acc = Accumulator::new(
        column.to_owned(),
        field.data_type().clone(),
        StatsOptions::default(),
    );
    for extremes in [
        converter.row_group_mins(groups.iter()).ok()?,
        converter.row_group_maxes(groups.iter()).ok()?,
    ] {
        if extremes.null_count() > 0 && !nulls.is_empty() {
            // A row group without min/max (or with only nulls): unknown.
            let all_null_groups = (0..extremes.len())
                .filter(|&i| extremes.is_null(i))
                .all(|i| nulls.value(i) == groups[i].num_rows() as u64);
            if !all_null_groups {
                return None;
            }
        }
        if acc.orderable {
            acc.update_extremes(&extremes).ok()?;
        }
    }
    let (mut stats, _) = acc.finish(None, &mut |_| true).ok()?;
    stats.count = groups.iter().map(|g| g.num_rows() as u64).sum();
    stats.nulls = nulls.iter().flatten().sum();
    stats.distinct = None;
    Some(stats)
}

/// A min or max in JSON: its text.
fn value_as_text<S: serde::Serializer>(
    value: &Option<ArrayRef>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    let text = value
        .as_ref()
        .and_then(|a| array_value_to_string(a.as_ref(), 0).ok());
    serializer.serialize_some(&text)
}

/// A mean or spread in JSON: a number for floats, else its text.
fn value_as_json<S: serde::Serializer>(
    value: &Option<ArrayRef>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    use arrow::array::AsArray;
    match value {
        Some(v) if v.data_type() == &DataType::Float64 && v.is_valid(0) => {
            serializer.serialize_some(&v.as_primitive::<arrow::datatypes::Float64Type>().value(0))
        }
        other => value_as_text(other, serializer),
    }
}

impl PartialEq for Quartiles {
    fn eq(&self, other: &Self) -> bool {
        let same = |a: &ArrayRef, b: &ArrayRef| a.to_data() == b.to_data();
        same(&self.low, &other.low)
            && same(&self.median, &other.median)
            && same(&self.high, &other.high)
            && self.estimated == other.estimated
    }
}

fn one_value_as_json<S: serde::Serializer>(
    value: &ArrayRef,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    value_as_json(&Some(value.clone()), serializer)
}

/// Statistics as pretty JSON (for `veta-cli stats --json`).
pub fn to_json(stats: &[ColumnStats]) -> Result<String> {
    serde_json::to_string_pretty(stats).map_err(|e| invalid!(Json, error = e))
}

#[cfg(test)]
mod tests;
