//! Formula steps: a column computed from an expression, and a filter that
//! keeps the rows where an expression holds.

use std::sync::{Arc, Mutex, Weak};

use arrow::array::BooleanArray;
use arrow::buffer::BooleanBuffer;
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::{RecordBatch, RecordBatchOptions};

use super::derive::ColumnOp;
use crate::display::type_name;
use crate::error::{Result, invalid};
use crate::expr::{Expr, Invalid, Prepared, booleans, nulls_false};
use crate::plan::{Context, Effect, Node, Planned, Rows, Selection, Step, Task};

/// The column `name` computed from `expr`: in place of a column of that
/// name, or added at the end.
#[derive(Debug)]
pub(crate) struct Formula {
    pub(crate) name: String,
    pub(crate) expr: Expr,
    pub(crate) invalid: Invalid,
    /// Its whole-column results for the last input, computed once.
    pub(crate) prepared: Mutex<Option<(Weak<Node>, Arc<Prepared>)>>,
}

impl Formula {
    pub(crate) fn new(name: String, expr: Expr, invalid: Invalid) -> Self {
        Formula {
            name,
            expr,
            invalid,
            prepared: Mutex::new(None),
        }
    }

    /// Its whole-column results over `input`.
    fn prepared(&self, input: &Arc<Node>) -> Result<Arc<Prepared>> {
        if !self.expr.has_whole_column() {
            return Ok(Arc::default());
        }
        // Held while computing, so pieces read at once compute it once.
        let mut cache = self.prepared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((node, prepared)) = cache.as_ref()
            && node.upgrade().is_some_and(|n| Arc::ptr_eq(&n, input))
        {
            return Ok(prepared.clone());
        }
        let prepared = Arc::new(self.expr.prepare(input, self.invalid, None)?);
        *cache = Some((Arc::downgrade(input), prepared.clone()));
        Ok(prepared)
    }

    fn with_values(
        &self,
        batch: &RecordBatch,
        schema: &Arc<Schema>,
        first_row: usize,
        prepared: &Prepared,
    ) -> Result<RecordBatch> {
        let values = self
            .expr
            .eval_prepared(batch, first_row, self.invalid, prepared)?;
        let mut columns = batch.columns().to_vec();
        match batch.schema().index_of(&self.name) {
            Ok(i) => columns[i] = values,
            Err(_) => columns.push(values),
        }
        Ok(RecordBatch::try_new(schema.clone(), columns)?)
    }
}

impl ColumnOp for Formula {
    fn reads(&self, schema: &Schema) -> Vec<String> {
        let mut reads = self.expr.columns();
        // A column it replaces is read too, so it isn't passed through.
        if schema.index_of(&self.name).is_ok() && !reads.contains(&self.name) {
            reads.push(self.name.clone());
        }
        reads
    }

    fn fields(&self, schema: &Schema) -> Result<Vec<Field>> {
        if self.name.trim().is_empty() {
            return Err(invalid!(ColumnNameEmpty));
        }
        let field = Field::new(&self.name, self.expr.data_type(schema)?, true);
        let mut fields: Vec<Field> = schema.fields().iter().map(|f| f.as_ref().clone()).collect();
        match schema.index_of(&self.name) {
            Ok(i) => fields[i] = field,
            Err(_) => fields.push(field),
        }
        Ok(fields)
    }

    fn apply(
        &self,
        batch: &RecordBatch,
        schema: &Arc<Schema>,
        first_row: usize,
    ) -> Result<RecordBatch> {
        self.with_values(batch, schema, first_row, &Prepared::default())
    }

    fn apply_from(
        &self,
        input: &Arc<Node>,
        batch: &RecordBatch,
        schema: &Arc<Schema>,
        first_row: usize,
    ) -> Result<RecordBatch> {
        let prepared = self.prepared(input)?;
        self.with_values(batch, schema, first_row, &prepared)
    }
}

/// Keeps the rows where `condition` is true (null counts as false).
#[derive(Debug)]
pub(crate) struct Filter {
    pub(crate) condition: Expr,
}

impl Filter {
    /// Positions of the columns the condition reads.
    fn positions(&self, schema: &Schema) -> Result<Vec<usize>> {
        self.condition
            .columns()
            .iter()
            .map(|name| {
                schema
                    .index_of(name)
                    .map_err(|_| invalid!(ColumnNotFound, column = name))
            })
            .collect()
    }
}

impl Step for Filter {
    fn plan(&self, input: &Arc<Node>, _context: &Context) -> Result<Planned> {
        let t = self.condition.data_type(input.schema())?;
        if !matches!(t, DataType::Boolean | DataType::Null) {
            return Err(invalid!(FilterNeedsCondition, data_type = type_name(&t)));
        }
        self.positions(input.schema())?;
        Ok(Planned {
            schema: input.schema().clone(),
            effect: Effect::Later,
            file: None,
        })
    }

    fn compute(&self, input: &Arc<Node>, context: &Context) -> Result<Effect> {
        let rows = input.rows()?;
        let positions = self.positions(input.schema())?;
        let progress = context.progress.as_ref();
        let prepared = Arc::new(self.condition.prepare(input, Invalid::Nan, progress)?);
        let mut keep: Vec<bool> = Vec::with_capacity(rows);
        if positions.is_empty() {
            // A condition on no column: evaluated once over all the rows.
            let options = RecordBatchOptions::new().with_row_count(Some(rows));
            let batch =
                RecordBatch::try_new_with_options(Arc::new(Schema::empty()), vec![], &options)?;
            keep.extend(held(&self.condition, &batch, 0, &prepared)?.values().iter());
        } else {
            let condition = self.condition.clone();
            let progress = progress.map(|p| (p, Task::Computing));
            let pieces =
                input.read_parallel(Some(positions), progress, move |batches, first_row| {
                    let mut row = first_row;
                    let mut held_rows = Vec::new();
                    for batch in &batches {
                        held_rows.push(held(&condition, batch, row, &prepared)?);
                        row += batch.num_rows();
                    }
                    Ok(held_rows)
                });
            for piece in pieces {
                for mask in piece? {
                    keep.extend(mask.values().iter());
                }
            }
        }
        let selection = Selection::new(Rows::Mask(BooleanBuffer::from(keep)), rows, false)?;
        Ok(Effect::Rows(Arc::new(selection)))
    }
}

/// Where `condition` holds in `batch`, nulls as false.
fn held(
    condition: &Expr,
    batch: &RecordBatch,
    first_row: usize,
    prepared: &Prepared,
) -> Result<BooleanArray> {
    let values = condition.eval_prepared(batch, first_row, Invalid::Nan, prepared)?;
    Ok(nulls_false(booleans(&values)?))
}
