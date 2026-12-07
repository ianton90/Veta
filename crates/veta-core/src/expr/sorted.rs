//! Whole-column values from the order of a column's values (ranks), when
//! they don't fit memory: each value goes with its row number into a sort
//! on disk, the places of equal values are found in that order, and a
//! second sort by row number puts the results back in row order
//! (decision 105).

use std::sync::Arc;

use arrow::array::{Array, ArrayRef, AsArray, Float64Array, UInt64Array};
use arrow::compute::cast;
use arrow::datatypes::{DataType, Field, Schema, SchemaRef, UInt64Type};
use arrow::record_batch::RecordBatch;
use arrow::row::{OwnedRow, RowConverter, SortField};

use super::Place;
use crate::error::Result;
use crate::plan::Progress;
use crate::plan::store::Spool;
use crate::transforms::sort::{Sort, SortKey, sort_spool};

const VALUE: &str = "value";
const ROW: &str = "row";
/// Rows per batch of places.
const BATCH_ROWS: usize = 64 * 1024;

/// A column's values of type `t` with their row numbers.
pub(super) fn schema(t: &DataType) -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new(VALUE, t.clone(), true),
        Field::new(ROW, DataType::UInt64, false),
    ]))
}

/// Row numbers with their values' places.
fn placed_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new(ROW, DataType::UInt64, false),
        Field::new(VALUE, DataType::Float64, true),
    ]))
}

fn ascending(column: &str) -> Sort {
    Sort {
        keys: vec![SortKey {
            column: column.into(),
            descending: false,
            nulls_first: false,
        }],
    }
}

/// `values` (rows of [`schema`], `n` of them not null) placed: each value
/// that isn't null gets `place(first, last, n)`, where `first..=last` are
/// the places (from 1) of the values equal to it; nulls get null. In row
/// order, as values of type `to` (one column).
pub(super) fn places(
    values: &Spool,
    n: usize,
    place: &Place,
    to: &DataType,
    progress: Option<&Progress>,
) -> Result<Spool> {
    let check = || progress.map_or(Ok(()), Progress::check);
    let report = |from: f32| move |f: f32| progress.is_none_or(|p| p.set_fraction(from + f / 2.0));
    let t = values.schema().field(0).data_type();
    let mut runs = Runs {
        converter: RowConverter::new(vec![SortField::new(t.clone())])?,
        n,
        place: place.clone(),
        placed: 0,
        open: None,
        out: Placed::default(),
        spool: Spool::new(placed_schema()),
    };
    for batch in sort_spool(&ascending(VALUE), values, &mut report(0.0))? {
        check()?;
        runs.add(&batch?)?;
    }
    let placed = runs.finish()?;

    let schema = Arc::new(Schema::new(vec![Field::new("v", to.clone(), true)]));
    let mut out = Spool::new(schema.clone());
    for batch in sort_spool(&ascending(ROW), &placed, &mut report(0.5))? {
        check()?;
        let values = cast(batch?.column(1), to)?;
        out.push(RecordBatch::try_new(schema.clone(), vec![values])?)?;
    }
    out.store()?;
    Ok(out)
}

/// Places values as they come in order.
struct Runs {
    converter: RowConverter,
    n: usize,
    place: Place,
    /// Values placed so far, nulls left out.
    placed: usize,
    /// The last run of equal values, which may go on in the next batch.
    open: Option<Run>,
    out: Placed,
    spool: Spool,
}

/// A run of equal values from place `first`, with its rows.
struct Run {
    key: OwnedRow,
    first: usize,
    count: usize,
    rows: Vec<UInt64Array>,
    /// Rows moved out of memory, for long runs.
    stored: Option<Spool>,
}

impl Run {
    fn push(&mut self, rows: UInt64Array) -> Result<()> {
        self.count += rows.len();
        self.rows.push(rows);
        let held: usize = self.rows.iter().map(Array::len).sum();
        if held * size_of::<u64>() >= crate::memory::chunk_bytes() {
            let schema = Arc::new(Schema::new(vec![Field::new(ROW, DataType::UInt64, false)]));
            let rows = UInt64Array::from_iter_values(
                self.rows.drain(..).flat_map(|r| r.values().to_vec()),
            );
            let stored = self
                .stored
                .get_or_insert_with(|| Spool::new(schema.clone()));
            stored.push(RecordBatch::try_new(schema, vec![Arc::new(rows)])?)?;
        }
        Ok(())
    }
}

impl Runs {
    /// Places the values of `batch` (rows of [`schema`], sorted, nulls
    /// last).
    fn add(&mut self, batch: &RecordBatch) -> Result<()> {
        let values = batch.column(0);
        let rows = batch.column(1).as_primitive::<UInt64Type>();
        let len = batch.num_rows();
        let valid = len - values.logical_null_count();
        let keys = self.converter.convert_columns(&[values.slice(0, valid)])?;
        let mut i = 0;
        while i < valid {
            let mut j = i + 1;
            while j < valid && keys.row(j) == keys.row(i) {
                j += 1;
            }
            // Another run, or nulls, follow in this batch.
            let closes = j < len;
            let continues = i == 0
                && self
                    .open
                    .as_ref()
                    .is_some_and(|run| run.key.row() == keys.row(0));
            if continues {
                let run = self.open.as_mut().expect("checked");
                run.push(rows.slice(i, j - i))?;
                if closes {
                    self.close()?;
                }
            } else {
                self.close()?;
                let first = self.placed + 1;
                if closes {
                    let value = (self.place)(first, first + (j - i) - 1, self.n);
                    self.out
                        .extend(&rows.values()[i..j], Some(value), &mut self.spool)?;
                } else {
                    self.open = Some(Run {
                        key: keys.row(i).owned(),
                        first,
                        count: j - i,
                        rows: vec![rows.slice(i, j - i)],
                        stored: None,
                    });
                }
            }
            self.placed += j - i;
            i = j;
        }
        if valid < len {
            self.close()?;
            self.out
                .extend(&rows.values()[valid..], None, &mut self.spool)?;
        }
        Ok(())
    }

    /// Places the rows of the open run, if any.
    fn close(&mut self) -> Result<()> {
        let Some(run) = self.open.take() else {
            return Ok(());
        };
        let value = Some((self.place)(run.first, run.first + run.count - 1, self.n));
        if let Some(stored) = &run.stored {
            for start in (0..stored.num_rows()).step_by(BATCH_ROWS) {
                let batch = stored.read(start..start + BATCH_ROWS)?;
                let rows = batch.column(0).as_primitive::<UInt64Type>();
                self.out.extend(rows.values(), value, &mut self.spool)?;
            }
        }
        for rows in &run.rows {
            self.out.extend(rows.values(), value, &mut self.spool)?;
        }
        Ok(())
    }

    /// Every row with its place, in no order.
    fn finish(mut self) -> Result<Spool> {
        self.close()?;
        self.out.flush(&mut self.spool)?;
        self.spool.store()?;
        Ok(self.spool)
    }
}

/// Rows and their places not in a batch yet.
#[derive(Default)]
struct Placed {
    rows: Vec<u64>,
    values: Vec<Option<f64>>,
}

impl Placed {
    fn extend(&mut self, rows: &[u64], value: Option<f64>, spool: &mut Spool) -> Result<()> {
        for rows in rows.chunks(BATCH_ROWS) {
            self.rows.extend_from_slice(rows);
            self.values.extend(std::iter::repeat_n(value, rows.len()));
            if self.rows.len() >= BATCH_ROWS {
                self.flush(spool)?;
            }
        }
        Ok(())
    }

    fn flush(&mut self, spool: &mut Spool) -> Result<()> {
        if self.rows.is_empty() {
            return Ok(());
        }
        let rows: ArrayRef = Arc::new(UInt64Array::from(std::mem::take(&mut self.rows)));
        let values: ArrayRef = Arc::new(Float64Array::from(std::mem::take(&mut self.values)));
        spool.push(RecordBatch::try_new(placed_schema(), vec![rows, values])?)
    }
}
