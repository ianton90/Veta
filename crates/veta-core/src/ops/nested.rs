//! Nested values: struct fields become columns and columns a struct,
//! fields are added or removed, list items become rows.

use std::sync::Arc;

use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;

use super::derive::ColumnOp;
use crate::display::PathPart;
use crate::error::Result;
use crate::plan::store::Table;
use crate::plan::{Context, Effect, Node, Planned, Step, Task};
use crate::recipe::Op;
use crate::transforms::nested::{
    change_field, change_field_fields, combine, combine_fields, expand_all, expand_levels, explode,
    explode_fields,
};

/// `columns` become the fields of struct column `name` (without a `name.`
/// prefix), where the first of them was; they are removed.
#[derive(Debug)]
pub(crate) struct Combine {
    pub(crate) columns: Vec<String>,
    pub(crate) name: String,
}

impl ColumnOp for Combine {
    fn op(&self) -> Result<Op> {
        Ok(Op::CombineColumns {
            columns: self.columns.clone(),
            name: self.name.clone(),
        })
    }

    fn reads(&self, _schema: &Schema) -> Vec<String> {
        self.columns.clone()
    }

    fn fields(&self, schema: &Schema) -> Result<Vec<Field>> {
        combine_fields(schema, &self.columns, &self.name)
    }

    fn apply(
        &self,
        batch: &RecordBatch,
        schema: &Arc<Schema>,
        _first_row: usize,
    ) -> Result<RecordBatch> {
        combine(batch, &self.columns, &self.name, schema)
    }
}

/// The fields of struct `column` become columns `<column>.<field>` (and,
/// with `all_levels`, those of structs inside it).
#[derive(Debug)]
pub(crate) struct Unnest {
    pub(crate) column: String,
    pub(crate) all_levels: bool,
}

impl ColumnOp for Unnest {
    fn op(&self) -> Result<Op> {
        let column = self.column.clone();
        Ok(match self.all_levels {
            true => Op::UnnestAll { column },
            false => Op::Unnest { column },
        })
    }

    fn reads(&self, _schema: &Schema) -> Vec<String> {
        vec![self.column.clone()]
    }

    fn fields(&self, schema: &Schema) -> Result<Vec<Field>> {
        let (_, schema) = expand_all(schema, &self.column, self.all_levels)?;
        Ok(schema.fields().iter().map(|f| f.as_ref().clone()).collect())
    }

    fn apply(
        &self,
        batch: &RecordBatch,
        schema: &Arc<Schema>,
        _first_row: usize,
    ) -> Result<RecordBatch> {
        expand_levels(batch, &self.column, self.all_levels, schema)
    }
}

/// Adds a null field `name` of type `add` to the struct at `path` in
/// `column` (`None`: removes it).
#[derive(Debug)]
pub(crate) struct ChangeField {
    pub(crate) column: String,
    pub(crate) path: Vec<PathPart>,
    pub(crate) name: String,
    pub(crate) add: Option<DataType>,
}

impl ColumnOp for ChangeField {
    fn op(&self) -> Result<Op> {
        let (column, path, name) = (self.column.clone(), self.path.clone(), self.name.clone());
        Ok(match &self.add {
            Some(data_type) => Op::AddField {
                column,
                path,
                name,
                data_type: data_type.clone(),
            },
            None => Op::RemoveField { column, path, name },
        })
    }

    fn reads(&self, _schema: &Schema) -> Vec<String> {
        vec![self.column.clone()]
    }

    fn fields(&self, schema: &Schema) -> Result<Vec<Field>> {
        change_field_fields(
            schema,
            &self.column,
            &self.path,
            &self.name,
            self.add.as_ref(),
        )
    }

    fn apply(
        &self,
        batch: &RecordBatch,
        schema: &Arc<Schema>,
        _first_row: usize,
    ) -> Result<RecordBatch> {
        change_field(batch, &self.column, schema)
    }
}

/// One row per item of list (or map) `column`.
#[derive(Debug)]
pub(crate) struct Explode {
    pub(crate) column: String,
}

impl Step for Explode {
    fn op(&self) -> Result<Op> {
        Ok(Op::Explode {
            column: self.column.clone(),
        })
    }

    fn plan(&self, input: &Arc<Node>, _context: &Context) -> Result<Planned> {
        let schema = input.schema();
        let fields = explode_fields(schema, &self.column)?;
        Ok(Planned {
            schema: Arc::new(Schema::new_with_metadata(fields, schema.metadata().clone())),
            effect: Effect::Later,
            file: None,
        })
    }

    /// The whole output, window by window, kept as a table.
    fn compute(&self, input: &Arc<Node>, context: &Context) -> Result<Effect> {
        let schema = input.schema();
        let output = Arc::new(Schema::new_with_metadata(
            explode_fields(schema, &self.column)?,
            schema.metadata().clone(),
        ));
        let progress = context.progress.as_ref().map(|p| (p, Task::Computing));
        let (column, again) = (self.column.clone(), output.clone());
        let batches = input
            .read_parallel(None, progress, move |batches, _| {
                batches
                    .iter()
                    .map(|b| explode(b, &column, &again))
                    .collect::<Result<Vec<_>>>()
            })
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect();
        Ok(Effect::Data(Table::new(output, batches)?))
    }
}
