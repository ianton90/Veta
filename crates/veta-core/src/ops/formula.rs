//! Formula steps: a column computed from an expression, and a filter that
//! keeps the rows where an expression holds.

use std::ops::Range;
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
use crate::recipe::Op;

/// `expr` as formula text.
fn formula_text(expr: &Expr) -> Result<String> {
    expr.to_formula().ok_or_else(|| invalid!(NoFormulaText))
}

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
    fn op(&self) -> Result<Op> {
        Ok(Op::ApplyFormula {
            name: self.name.clone(),
            formula: formula_text(&self.expr)?,
            invalid: self.invalid,
        })
    }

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
    /// The rows of `input` (of `rows` rows) in row groups of its file where
    /// the condition can't hold, by their statistics: they aren't read.
    /// Neighbouring groups come as one range.
    fn ruled_out(&self, input: &Node, rows: usize) -> Vec<Range<usize>> {
        let Some(groups) = input.row_groups(&self.condition.columns()) else {
            return Vec::new();
        };
        if groups.rows.last().map_or(0, |r| r.end) != rows {
            return Vec::new();
        }
        let may = self.condition.may_hold(&groups);
        let mut out: Vec<Range<usize>> = Vec::new();
        for (group, _) in groups.rows.iter().zip(&may).filter(|(_, may)| !**may) {
            match out.last_mut() {
                Some(last) if last.end == group.start => last.end = group.end,
                _ => out.push(group.clone()),
            }
        }
        out
    }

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
    fn op(&self) -> Result<Op> {
        Ok(Op::Filter {
            condition: formula_text(&self.condition)?,
        })
    }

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
            let skip = self.ruled_out(input, rows);
            let progress = progress.map(|p| (p, Task::Computing));
            let pieces = input.windows_parallel(
                progress,
                move |input, window| {
                    if skip
                        .iter()
                        .any(|s| s.start <= window.start && window.end <= s.end)
                    {
                        return Ok(BooleanArray::from(vec![false; window.len()]));
                    }
                    let batch = input.read(window.clone(), &positions)?;
                    held(&condition, &batch, window.start, &prepared)
                },
                |masks, _| Ok(masks),
            );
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

#[cfg(test)]
mod tests {
    use veta_testkit::{TempDir, fixtures};

    use super::*;
    use crate::expr::col;
    use crate::sources::ReadParquet;

    #[test]
    fn rules_out_row_groups_by_statistics() {
        let dir = TempDir::new();
        let path = dir.path().join("large.parquet");
        fixtures::large(&path, 300_000, 100_000);
        let context = Context {
            lazy: true,
            progress: None,
        };
        let file = Node::empty()
            .push(Arc::new(ReadParquet { path }), &context)
            .unwrap();
        let ruled_out = |condition: Expr| Filter { condition }.ruled_out(&file, 300_000);
        assert_eq!(ruled_out(col("id").greater_eq(200_000)), vec![(0..200_000)]);
        assert_eq!(
            ruled_out(col("id").between(150_000, 160_000)),
            [0..100_000, 200_000..300_000]
        );
        assert!(ruled_out(col("id").greater(col("value"))).is_empty());
    }
}
