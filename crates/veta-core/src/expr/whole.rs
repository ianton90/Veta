//! Operations over a whole column: totals (`col("x").mean()`), running
//! values (`cum_sum`), ranks, rolling windows. They need every row of the
//! step's input, so they are computed first ([`Expr::prepare`]), going over
//! it in pieces as each one's [`Pass`] says, so their arguments are never
//! held whole (#217): totals are merged from pieces, windows read the rows
//! around each piece, running values carry a state from batch to batch.
//! Values per row are kept as stored tables, which go to disk past the
//! memory budget. Evaluating a batch then takes their results for its
//! rows.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use arrow::array::{Array, ArrayRef};
use arrow::compute::concat;
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::{RecordBatch, RecordBatchOptions};

use super::{Eval, Expr, Function, Invalid, Kind};
use crate::error::{Result, invalid};
use crate::plan::store::Table;
use crate::plan::{Node, Progress, Task};
use crate::source::DataSource;

/// A whole-column operation's result: one value, or one per input row.
#[derive(Debug, Clone)]
enum Values {
    One(ArrayRef),
    Rows(Arc<Table>),
}

/// The results of an expression's whole-column operations over one input,
/// by operation.
#[derive(Debug, Default, Clone)]
pub(crate) struct Prepared {
    values: HashMap<usize, Values>,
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
        match self.values.get(&key(function)) {
            None => Err(invalid!(ComputeFirst)),
            Some(Values::One(value)) => super::repeat(value, rows),
            Some(Values::Rows(table)) => {
                Ok(table.read(first_row..first_row + rows)?.column(0).clone())
            }
        }
    }

    /// Keeps `function`'s values per row, in batches.
    fn keep_rows(&mut self, function: &Arc<dyn Function>, parts: Vec<ArrayRef>) -> Result<()> {
        let data_type = match parts.first() {
            Some(part) => part.data_type().clone(),
            None => DataType::Null,
        };
        let schema = Arc::new(Schema::new(vec![Field::new("v", data_type, true)]));
        let batches = parts
            .into_iter()
            .filter(|p| !p.is_empty())
            .map(|p| RecordBatch::try_new(schema.clone(), vec![p]))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let table = Table::new(schema, batches)?;
        self.values.insert(key(function), Values::Rows(table));
        Ok(())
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
            let types = args
                .iter()
                .map(|a| a.data_type(input.schema()))
                .collect::<Result<Vec<_>>>()?;
            let pass = Over {
                function: &function,
                args: &args,
                input,
                rows,
                invalid,
                progress,
                prepared: &prepared,
            };
            let out = match function.pass(&types)? {
                super::Pass::All => Out::Values(pass.all()?),
                super::Pass::Window { before, after } => pass.windows(before, after)?,
                super::Pass::Total(make) => Out::Values(pass.total(make)?),
                super::Pass::Running(carry) => pass.running(carry)?,
            };
            match out {
                // A total (or the value of a one-row input).
                Out::Values(value) if value.len() == 1 => {
                    prepared.values.insert(key(&function), Values::One(value));
                }
                Out::Values(value) => prepared.keep_rows(&function, vec![value])?,
                Out::Parts(parts) => prepared.keep_rows(&function, parts)?,
            }
        }
        Ok(prepared)
    }
}

/// What a pass gives: values (one, or one per row), or values per row in
/// parts.
enum Out {
    Values(ArrayRef),
    Parts(Vec<ArrayRef>),
}

/// One whole-column operation computed over a step's input.
struct Over<'a> {
    function: &'a Arc<dyn Function>,
    args: &'a [Expr],
    input: &'a Arc<Node>,
    rows: usize,
    invalid: Invalid,
    progress: Option<&'a Progress>,
    prepared: &'a Prepared,
}

impl Over<'_> {
    /// [`Function::eval`] over every row at once.
    fn all(&self) -> Result<ArrayRef> {
        let args = whole_args(
            self.args,
            self.input,
            self.rows,
            self.invalid,
            self.progress,
            self.prepared,
        )?;
        self.function.eval(&args, &self.at(&empty(self.rows)?, 0))
    }

    /// Evaluating it over no columns of `batch`'s rows from `first_row`.
    fn at<'b>(&'b self, batch: &'b RecordBatch, first_row: usize) -> Eval<'b> {
        Eval {
            batch,
            rows: batch.num_rows(),
            first_row,
            invalid: self.invalid,
            prepared: self.prepared,
        }
    }

    /// For each window of rows (in pieces on all cores), `each` with the
    /// arguments' values over `window` widened by `before` and `after`,
    /// and that wider range; the results in row order.
    fn over_windows<T: Send + 'static>(
        &self,
        before: usize,
        after: usize,
        each: impl Fn(Vec<ArrayRef>, Range<usize>, Range<usize>) -> Result<T> + Send + Sync + 'static,
    ) -> Result<Vec<T>> {
        let positions = positions(self.args, self.input)?;
        let (args, prepared, invalid) = (
            self.args.to_vec(),
            Arc::new(self.prepared.clone()),
            self.invalid,
        );
        let rows = self.rows;
        let pieces = self.input.windows_parallel(
            self.progress.map(|p| (p, Task::Computing)),
            move |input, window| {
                let wide = window.start.saturating_sub(before)..(window.end + after).min(rows);
                let batch = match positions.is_empty() {
                    true => empty(wide.len())?,
                    false => input.read(wide.clone(), &positions)?,
                };
                let values = args
                    .iter()
                    .map(|a| a.eval_prepared(&batch, wide.start, invalid, &prepared))
                    .collect::<Result<Vec<_>>>()?;
                each(values, window, wide)
            },
            |out, _| Ok(out),
        );
        let mut all = Vec::new();
        for piece in pieces {
            all.extend(piece?);
        }
        Ok(all)
    }

    /// Each row's value from the rows around it.
    fn windows(&self, before: usize, after: usize) -> Result<Out> {
        let (function, invalid) = (self.function.clone(), self.invalid);
        let prepared = Arc::new(self.prepared.clone());
        let parts = self.over_windows(before, after, move |args, window, wide| {
            let batch = empty(wide.len())?;
            let at = Eval {
                batch: &batch,
                rows: wide.len(),
                first_row: wide.start,
                invalid,
                prepared: &prepared,
            };
            let values = function.eval(&args, &at)?;
            Ok(values.slice(window.start - wide.start, window.len()))
        })?;
        self.rows_of(parts)
    }

    /// A total merged from pieces.
    fn total(
        &self,
        make: Arc<dyn Fn() -> Result<Box<dyn super::Partial>> + Send + Sync>,
    ) -> Result<ArrayRef> {
        let each = make.clone();
        let parts = self.over_windows(0, 0, move |args, window, _| {
            let mut part = each()?;
            part.add(&args, window.start)?;
            Ok(part)
        })?;
        let mut total = make()?;
        for part in parts {
            total.merge(part)?;
        }
        total.finish()
    }

    /// Running values, batch after batch.
    fn running(&self, mut carry: Box<dyn super::Carry>) -> Result<Out> {
        let pieces = self.over_windows(0, 0, |args, window, _| Ok((args, window)))?;
        let mut parts = Vec::with_capacity(pieces.len());
        for (args, window) in pieces {
            let batch = empty(window.len())?;
            parts.push(carry.next(&args, &self.at(&batch, window.start))?);
        }
        self.rows_of(parts)
    }

    /// Values per row in `parts`; with no rows, none of the type the
    /// function gives.
    fn rows_of(&self, parts: Vec<ArrayRef>) -> Result<Out> {
        if !parts.is_empty() {
            return Ok(Out::Parts(parts));
        }
        let types = self
            .args
            .iter()
            .map(|a| a.data_type(self.input.schema()))
            .collect::<Result<Vec<_>>>()?;
        let t = self.function.data_type(&types)?;
        Ok(Out::Values(arrow::array::new_empty_array(&t)))
    }
}

/// A batch of `rows` rows with no columns.
fn empty(rows: usize) -> Result<RecordBatch> {
    let options = RecordBatchOptions::new().with_row_count(Some(rows));
    Ok(RecordBatch::try_new_with_options(
        Arc::new(Schema::empty()),
        vec![],
        &options,
    )?)
}

/// Positions in `input` of the columns `args` read.
fn positions(args: &[Expr], input: &Arc<Node>) -> Result<Vec<usize>> {
    let mut names = Vec::new();
    args.iter().for_each(|a| a.collect_columns(&mut names));
    let schema = input.schema();
    names
        .iter()
        .map(|n| {
            schema
                .index_of(n)
                .map_err(|_| invalid!(ColumnNotFound, column = n))
        })
        .collect()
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
