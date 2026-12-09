//! Splitting a column's text into columns, and merging columns' text.

use std::sync::Arc;

use arrow::datatypes::{Field, Schema};
use arrow::record_batch::RecordBatch;

use super::derive::ColumnOp;
use crate::error::Result;
use crate::recipe::Op;
use crate::transforms::split::{Merge, Split};

impl ColumnOp for Split {
    fn op(&self) -> Result<Op> {
        Ok(Op::Split {
            column: self.column.clone(),
            by: self.by.clone(),
            keep: self.keep,
        })
    }

    fn reads(&self, _schema: &Schema) -> Vec<String> {
        vec![self.column.clone()]
    }

    fn fields(&self, schema: &Schema) -> Result<Vec<Field>> {
        self.output_fields(schema)
    }

    fn apply(
        &self,
        batch: &RecordBatch,
        schema: &Arc<Schema>,
        _first_row: usize,
    ) -> Result<RecordBatch> {
        Split::apply(self, batch, schema)
    }
}

impl ColumnOp for Merge {
    fn op(&self) -> Result<Op> {
        Ok(Op::MergeColumns {
            columns: self.columns.clone(),
            separator: self.separator.clone(),
            name: self.name.clone(),
        })
    }

    fn reads(&self, _schema: &Schema) -> Vec<String> {
        self.columns.clone()
    }

    fn fields(&self, schema: &Schema) -> Result<Vec<Field>> {
        self.output_fields(schema)
    }

    fn apply(
        &self,
        batch: &RecordBatch,
        schema: &Arc<Schema>,
        _first_row: usize,
    ) -> Result<RecordBatch> {
        Merge::apply(self, batch, schema)
    }
}
