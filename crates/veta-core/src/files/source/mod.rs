//! Data sources: where a document's original rows come from.
//!
//! Here: the [`DataSource`] trait and helpers. `memory.rs`:
//! [`MemorySource`], everything in memory. `paged.rs`: [`PagedSource`],
//! a Parquet file read in chunks on demand, recently used chunks kept in
//! a cache bounded by a memory budget; `pages.rs`: its page index.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use arrow::compute::concat_batches;
use arrow::datatypes::{Schema, SchemaRef};
use arrow::record_batch::RecordBatch;

use crate::error::Result;
use crate::expr::Groups;
use crate::plan::Progress;

/// How a source holds its data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceMode {
    InMemory,
    Paged,
}

/// Read access to a table of rows.
pub trait DataSource: fmt::Debug + Send + Sync {
    fn schema(&self) -> SchemaRef;

    fn num_rows(&self) -> usize;

    fn mode(&self) -> SourceMode;

    /// Reads rows in `range` (clamped to the number of rows) as one batch.
    fn read(&self, range: Range<usize>) -> Result<RecordBatch>;

    /// Like [`Self::read`], with only the columns named in `names` (in the
    /// schema's order). Sources that store columns apart read only those.
    fn read_columns(&self, range: Range<usize>, names: &[String]) -> Result<RecordBatch> {
        project(&self.read(range)?, names)
    }

    /// Rows `rows` (in any order) of the columns named in `names` (in the
    /// schema's order), in the order given; `None` when the source can't
    /// pick rows itself (it isn't held in memory).
    fn take(&self, _rows: &[u32], _names: &[String]) -> Option<Result<RecordBatch>> {
        None
    }

    /// The row groups (or pages) of a file read as needed, with the
    /// statistics the file keeps for the columns named in `names`; `None`
    /// for other sources.
    fn row_groups(&self, _names: &[String]) -> Option<Groups> {
        None
    }

    /// Reads a source read as needed into memory, if it fits the memory
    /// budget, reporting to `progress` (which can cancel it); later reads
    /// come from memory. Whether the source is now in memory; `false` for
    /// sources that can't be.
    fn load_into_memory(&self, _progress: Option<&Progress>) -> Result<bool> {
        Ok(false)
    }

    /// Rows `runs` (sorted, apart) of the columns named in `names` (in the
    /// schema's order), one run after another. Sources that store rows in
    /// pages skip the pages between runs.
    fn read_runs(&self, runs: &[Range<usize>], names: &[String]) -> Result<RecordBatch> {
        let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
            return self.read_columns(0..0, names);
        };
        let batch = self.read_columns(first.start..last.end, names)?;
        crate::plan::take_runs(&batch, first.start, runs)
    }
}

/// Rows `rows` (in any order) of `names`, from batches starting at
/// `offsets` (plus the total), each got by `batch`. The rows are picked
/// batch by batch in the order they are stored (fast), then put in the
/// order asked for.
pub(crate) fn take_rows(
    offsets: &[usize],
    mut batch: impl FnMut(usize) -> Result<RecordBatch>,
    rows: &[u32],
    names: &[String],
) -> Result<RecordBatch> {
    let mut by_place: Vec<(u32, u32)> = rows
        .iter()
        .enumerate()
        .map(|(i, &r)| (r, i as u32))
        .collect();
    by_place.sort_unstable();
    let mut parts = Vec::new();
    let mut start = 0;
    while start < by_place.len() {
        let row = by_place[start].0 as usize;
        let b = offsets.partition_point(|&o| o <= row) - 1;
        let end =
            start + by_place[start..].partition_point(|(r, _)| (*r as usize) < offsets[b + 1]);
        let local: arrow::array::UInt32Array = by_place[start..end]
            .iter()
            .map(|(r, _)| *r - offsets[b] as u32)
            .collect();
        parts.push(arrow::compute::take_record_batch(
            &project(&batch(b)?, names)?,
            &local,
        )?);
        start = end;
    }
    let Some(first) = parts.first() else {
        return Ok(RecordBatch::new_empty(Arc::new(Schema::empty())));
    };
    let all = concat_batches(&first.schema(), &parts)?;
    // Where each row asked for is in `all`.
    let mut back = vec![0u32; rows.len()];
    for (k, (_, i)) in by_place.iter().enumerate() {
        back[*i as usize] = k as u32;
    }
    Ok(arrow::compute::take_record_batch(
        &all,
        &arrow::array::UInt32Array::from(back),
    )?)
}

/// The columns of `batch` named in `names`, in the batch's order.
pub(crate) fn project(batch: &RecordBatch, names: &[String]) -> Result<RecordBatch> {
    let indices: Vec<usize> = batch
        .schema()
        .fields()
        .iter()
        .enumerate()
        .filter(|(_, f)| names.contains(f.name()))
        .map(|(i, _)| i)
        .collect();
    if indices.is_empty() {
        // No columns, but still the rows (a step adding columns needs them).
        let options =
            arrow::record_batch::RecordBatchOptions::new().with_row_count(Some(batch.num_rows()));
        let schema = Arc::new(Schema::new_with_metadata(
            Vec::<arrow::datatypes::Field>::new(),
            batch.schema().metadata().clone(),
        ));
        return Ok(RecordBatch::try_new_with_options(schema, vec![], &options)?);
    }
    Ok(batch.project(&indices)?)
}

/// Rows per cached chunk in [`PagedSource`]. Chunks never cross row groups.
pub const CHUNK_ROWS: usize = 64 * 1024;

/// `range` cut to `0..len`.
pub(super) fn clamp(range: Range<usize>, len: usize) -> Range<usize> {
    let end = range.end.min(len);
    range.start.min(end)..end
}

mod memory;
mod paged;
mod pages;

pub use memory::MemorySource;
pub use paged::PagedSource;
#[cfg(test)]
pub(crate) use paged::chunk_count;
#[cfg(test)]
use paged::{Batches, rebuild};

#[cfg(test)]
mod tests;
