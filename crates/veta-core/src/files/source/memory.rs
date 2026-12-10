//! [`MemorySource`]: a source holding all its batches in memory.

use std::ops::Range;
use std::sync::Arc;

use arrow::compute::concat_batches;
use arrow::datatypes::{Schema, SchemaRef};
use arrow::record_batch::RecordBatch;

use crate::error::{Error, Result};

use super::{DataSource, SourceMode, clamp, take_rows};

/// A source holding all its rows in memory.
#[derive(Debug)]
pub struct MemorySource {
    schema: SchemaRef,
    batches: Vec<RecordBatch>,
    /// Row index at which each batch starts, plus the total row count.
    offsets: Vec<usize>,
}

impl MemorySource {
    /// Batches must all have the fields of `schema` (schema-level metadata may
    /// differ).
    pub fn new(schema: SchemaRef, batches: Vec<RecordBatch>) -> Result<Self> {
        if let Some(bad) = batches
            .iter()
            .find(|b| b.schema().fields() != schema.fields())
        {
            return Err(Error::from(arrow::error::ArrowError::SchemaError(format!(
                "batch schema {:?} does not match source schema",
                bad.schema()
            ))));
        }
        let batches: Vec<_> = batches.into_iter().filter(|b| b.num_rows() > 0).collect();
        let mut offsets = Vec::with_capacity(batches.len() + 1);
        let mut total = 0;
        for batch in &batches {
            offsets.push(total);
            total += batch.num_rows();
        }
        offsets.push(total);
        Ok(Self {
            schema,
            batches,
            offsets,
        })
    }

    /// A source with no columns and no rows.
    pub fn empty() -> Self {
        Self {
            schema: Arc::new(Schema::empty()),
            batches: Vec::new(),
            offsets: vec![0],
        }
    }
}

impl DataSource for MemorySource {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }

    fn num_rows(&self) -> usize {
        self.offsets.last().copied().unwrap_or(0)
    }

    fn mode(&self) -> SourceMode {
        SourceMode::InMemory
    }

    fn take(&self, rows: &[u32], names: &[String]) -> Option<Result<RecordBatch>> {
        Some(take_rows(
            &self.offsets,
            |b| Ok(self.batches[b].clone()),
            rows,
            names,
        ))
    }

    fn read(&self, range: Range<usize>) -> Result<RecordBatch> {
        let range = clamp(range, self.num_rows());
        let mut parts = Vec::new();
        for (i, batch) in self.batches.iter().enumerate() {
            let (start, end) = (self.offsets[i], self.offsets[i + 1]);
            if end <= range.start {
                continue;
            }
            if start >= range.end {
                break;
            }
            let from = range.start.max(start) - start;
            let to = range.end.min(end) - start;
            parts.push(batch.slice(from, to - from));
        }
        Ok(concat_batches(&self.schema, &parts)?)
    }
}
