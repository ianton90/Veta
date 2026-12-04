//! Operations over a whole column: totals (`col("x").mean()`), running
//! values (`cum_sum`), ranks, rolling windows. They need every row of the
//! step's input, so they are computed first, over all of it, in pieces on
//! all cores ([`Expr::prepare`]); evaluating a batch then takes their
//! results for its rows.

use std::collections::HashMap;
use std::sync::Arc;

use arrow::array::{Array, ArrayRef};
use arrow::compute::concat;
use arrow::datatypes::Schema;
use arrow::record_batch::{RecordBatch, RecordBatchOptions};

use super::{Eval, Expr, Function, Invalid, Kind};
use crate::error::{Result, invalid};
use crate::plan::{Node, Progress, Task};

/// The results of an expression's whole-column operations over one input,
/// by operation: one value (a total) or a value per input row.
#[derive(Debug, Default, Clone)]
pub(crate) struct Prepared {
    values: HashMap<usize, ArrayRef>,
}

/// Identifies one operation of an expression (clones share it).
fn key(function: &Arc<dyn Function>) -> usize {
    Arc::as_ptr(function) as *const () as usize
}

impl Prepared {
    /// The result of `function` for rows `first_row..first_row + rows`.
    pub(super) fn get(
        &self,
        function: &Arc<dyn Function>,
        first_row: usize,
        rows: usize,
    ) -> Result<ArrayRef> {
        let values = self
            .values
            .get(&key(function))
            .ok_or_else(|| invalid!(ComputeFirst))?;
        match values.len() {
            1 => super::repeat(values, rows),
            _ => Ok(values.slice(first_row, rows)),
        }
    }
}

impl Expr {
    /// Whether it has an operation over a whole column.
    pub(crate) fn has_whole_column(&self) -> bool {
        match &self.0 {
            Kind::Call(function, args) => {
                function.whole_column() || args.iter().any(Expr::has_whole_column)
            }
            Kind::Formula(_, expr) => expr.has_whole_column(),
            _ => false,
        }
    }

    /// Its whole-column operations, inner ones first, each once.
    fn whole_calls(&self, calls: &mut Vec<(Arc<dyn Function>, Vec<Expr>)>) {
        if let Kind::Formula(_, expr) = &self.0 {
            expr.whole_calls(calls);
        }
        if let Kind::Call(function, args) = &self.0 {
            args.iter().for_each(|a| a.whole_calls(calls));
            if function.whole_column() && !calls.iter().any(|(f, _)| key(f) == key(function)) {
                calls.push((function.clone(), args.clone()));
            }
        }
    }

    /// Computes its whole-column operations over every row of `input`.
    pub(crate) fn prepare(
        &self,
        input: &Arc<Node>,
        invalid: Invalid,
        progress: Option<&Progress>,
    ) -> Result<Prepared> {
        let mut calls = Vec::new();
        self.whole_calls(&mut calls);
        let mut prepared = Prepared::default();
        let rows = input.rows()?;
        for (function, args) in calls {
            let args = whole_args(&args, input, rows, invalid, progress, &prepared)?;
            let options = RecordBatchOptions::new().with_row_count(Some(rows));
            let batch =
                RecordBatch::try_new_with_options(Arc::new(Schema::empty()), vec![], &options)?;
            let at = Eval {
                batch: &batch,
                rows,
                first_row: 0,
                invalid,
                prepared: &prepared,
            };
            let values = function.eval(&args, &at)?;
            prepared.values.insert(key(&function), values);
        }
        Ok(prepared)
    }
}

/// `args` evaluated over every row of `input`, one array each.
fn whole_args(
    args: &[Expr],
    input: &Arc<Node>,
    rows: usize,
    invalid: Invalid,
    progress: Option<&Progress>,
    prepared: &Prepared,
) -> Result<Vec<ArrayRef>> {
    let mut names = Vec::new();
    args.iter().for_each(|a| a.collect_columns(&mut names));
    let schema = input.schema();
    let positions = names
        .iter()
        .map(|n| {
            schema
                .index_of(n)
                .map_err(|_| invalid!(ColumnNotFound, column = n))
        })
        .collect::<Result<Vec<_>>>()?;
    if positions.is_empty() {
        let options = RecordBatchOptions::new().with_row_count(Some(rows));
        let batch = RecordBatch::try_new_with_options(Arc::new(Schema::empty()), vec![], &options)?;
        return args
            .iter()
            .map(|a| a.eval_prepared(&batch, 0, invalid, prepared))
            .collect();
    }
    if rows == 0 {
        let batch = input.read(0..0, &positions)?;
        return args
            .iter()
            .map(|a| a.eval_prepared(&batch, 0, invalid, prepared))
            .collect();
    }
    let (args_owned, prepared_owned) = (args.to_vec(), Arc::new(prepared.clone()));
    let pieces = input.read_parallel(
        Some(positions),
        progress.map(|p| (p, Task::Computing)),
        move |batches, first_row| {
            let mut row = first_row;
            let mut out = Vec::with_capacity(batches.len());
            for batch in &batches {
                let values = args_owned
                    .iter()
                    .map(|a| a.eval_prepared(batch, row, invalid, &prepared_owned))
                    .collect::<Result<Vec<_>>>()?;
                out.push(values);
                row += batch.num_rows();
            }
            Ok(out)
        },
    );
    let mut parts: Vec<Vec<ArrayRef>> = vec![Vec::new(); args.len()];
    for piece in pieces {
        for values in piece? {
            for (part, value) in parts.iter_mut().zip(values) {
                part.push(value);
            }
        }
    }
    parts
        .into_iter()
        .map(|part| {
            let refs: Vec<&dyn Array> = part.iter().map(|a| a.as_ref()).collect();
            Ok(concat(&refs)?)
        })
        .collect()
}
