//! Operations over a whole column: totals (`col("x").mean()`), running
//! values (`cum_sum`), ranks, rolling windows. They need every row of the
//! step's input, so they are computed first ([`Expr::prepare`]), going over
//! it in pieces as each one's [`Pass`] says, so their arguments are never
//! held whole (#217): totals are merged from pieces, windows read the rows
//! around each piece, running values carry a state from batch to batch,
//! ranks sort on disk what doesn't fit memory ([`super::sorted`]). Values
//! per row are kept as they come in stored tables ([`Spool`]), which go to
//! disk past the memory budget. Evaluating a batch then takes their
//! results for its rows.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use arrow::array::{Array, ArrayRef, UInt64Array};
use arrow::compute::{cast, concat};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::{RecordBatch, RecordBatchOptions};

use super::{Eval, Expr, Function, Invalid, Kind, Place, sorted};
use crate::error::{Result, invalid};
use crate::parallel::Ordered;
use crate::plan::store::Spool;
use crate::plan::{Node, Progress, Task};

/// A whole-column operation's result: one value, or one per input row.
#[derive(Debug, Clone)]
enum Values {
    One(ArrayRef),
    Rows(Arc<Spool>),
    /// For rows from `first` only ([`Expr::prepare_rows`]).
    Around {
        first: usize,
        values: ArrayRef,
    },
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
            Some(Values::Rows(spool)) => {
                Ok(spool.read(first_row..first_row + rows)?.column(0).clone())
            }
            Some(Values::Around { first, values }) => match first_row.checked_sub(*first) {
                Some(at) if at + rows <= values.len() => Ok(values.slice(at, rows)),
                _ => Err(invalid!(ComputeFirst)),
            },
        }
    }
}

impl Expr {
    /// Whether a row's value needs every row of the input over `schema`:
    /// totals, ranks, running values. Otherwise reading some rows of a
    /// formula's step computes only those and, for differences and rolling
    /// windows, a few around them (a preview, #236, #238).
    pub fn reads_every_row(&self, schema: &Schema) -> bool {
        !matches!(self.reach(schema), Ok(Some(_)))
    }

    /// How many rows before and after a range its whole-column operations
    /// need, when each only looks at the rows around a row (differences,
    /// rolling windows; nested ones add up); `None` when one needs every
    /// row.
    pub(crate) fn reach(&self, schema: &Schema) -> Result<Option<(usize, usize)>> {
        let mut calls = Vec::new();
        self.whole_calls(&mut calls);
        let (mut before, mut after) = (0, 0);
        for (function, args) in &calls {
            let types = args
                .iter()
                .map(|a| a.data_type(schema))
                .collect::<Result<Vec<_>>>()?;
            match function.pass(&types)? {
                super::Pass::Window {
                    before: b,
                    after: a,
                } => {
                    before += b;
                    after += a;
                }
                _ => return Ok(None),
            }
        }
        Ok(Some((before, after)))
    }

    /// Its whole-column operations for rows `range` of `input` only, when
    /// they reach `before` and `after` rows around ([`Expr::reach`]): each
    /// is computed over the range widened by those, so the values its
    /// outer operations take from it are right.
    pub(crate) fn prepare_rows(
        &self,
        input: &Arc<Node>,
        range: Range<usize>,
        (before, after): (usize, usize),
        invalid: Invalid,
    ) -> Result<Prepared> {
        let mut calls = Vec::new();
        self.whole_calls(&mut calls);
        let mut prepared = Prepared::default();
        let args: Vec<Expr> = calls.iter().flat_map(|(_, a)| a.clone()).collect();
        let positions = positions(&args, input)?;
        let first = range.start.saturating_sub(before);
        let wide = first..range.end + after;
        let batch = match positions.is_empty() {
            // Past the last row when that isn't known: as many as asked.
            true => empty(wide.len().min(input.rows()?.saturating_sub(first)))?,
            false => input.read(wide, &positions)?,
        };
        for (function, args) in calls {
            let values = args
                .iter()
                .map(|a| a.eval_prepared(&batch, first, invalid, &prepared))
                .collect::<Result<Vec<_>>>()?;
            let rows = empty(batch.num_rows())?;
            let at = Eval {
                batch: &rows,
                rows: batch.num_rows(),
                first_row: first,
                invalid,
                prepared: &prepared,
                items: None,
            };
            let values = function.eval(&values, &at)?;
            prepared
                .values
                .insert(key(&function), Values::Around { first, values });
        }
        Ok(prepared)
    }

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
                to: function.data_type(&types)?,
            };
            let values = match function.pass(&types)? {
                super::Pass::All => pass.one_or_rows(pass.all()?)?,
                super::Pass::Window { before, after } => pass.windows(before, after)?,
                super::Pass::Total(make) => Values::One(pass.total(make)?),
                super::Pass::Running(carry) => pass.running(carry)?,
                super::Pass::Sorted(place) => pass.sorted(place)?,
            };
            prepared.values.insert(key(&function), values);
        }
        Ok(prepared)
    }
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
    /// The type of its result.
    to: DataType,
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
            items: None,
        }
    }

    /// For each window of rows (in pieces on all cores), `each` with the
    /// arguments' values over `window` widened by `before` and `after`,
    /// and that wider range; the results piece by piece, in row order.
    fn over_windows<T: Send + 'static>(
        &self,
        before: usize,
        after: usize,
        each: impl Fn(Vec<ArrayRef>, Range<usize>, Range<usize>) -> Result<T> + Send + Sync + 'static,
    ) -> Result<Ordered<Vec<T>>> {
        let positions = positions(self.args, self.input)?;
        let (args, prepared, invalid) = (
            self.args.to_vec(),
            Arc::new(self.prepared.clone()),
            self.invalid,
        );
        let rows = self.rows;
        Ok(self.input.windows_parallel(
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
        ))
    }

    /// Each row's value from the rows around it.
    fn windows(&self, before: usize, after: usize) -> Result<Values> {
        let (function, invalid) = (self.function.clone(), self.invalid);
        let prepared = Arc::new(self.prepared.clone());
        let mut kept = Kept::new(&self.to);
        for piece in self.over_windows(before, after, move |args, window, wide| {
            let batch = empty(wide.len())?;
            let at = Eval {
                batch: &batch,
                rows: wide.len(),
                first_row: wide.start,
                invalid,
                prepared: &prepared,
                items: None,
            };
            let values = function.eval(&args, &at)?;
            Ok(values.slice(window.start - wide.start, window.len()))
        })? {
            for values in piece? {
                kept.push(values)?;
            }
        }
        kept.finish()
    }

    /// A total merged from pieces.
    fn total(
        &self,
        make: Arc<dyn Fn() -> Result<Box<dyn super::Partial>> + Send + Sync>,
    ) -> Result<ArrayRef> {
        let each = make.clone();
        let mut total = make()?;
        for piece in self.over_windows(0, 0, move |args, window, _| {
            let mut part = each()?;
            part.add(&args, window.start)?;
            Ok(part)
        })? {
            for part in piece? {
                total.merge(part)?;
            }
        }
        if let Some(progress) = self.progress {
            total.set_progress(progress);
        }
        total.finish()
    }

    /// Running values, batch after batch.
    fn running(&self, mut carry: Box<dyn super::Carry>) -> Result<Values> {
        let mut kept = Kept::new(&self.to);
        for piece in self.over_windows(0, 0, |args, window, _| Ok((args, window)))? {
            for (args, window) in piece? {
                let batch = empty(window.len())?;
                kept.push(carry.next(&args, &self.at(&batch, window.start))?)?;
            }
        }
        kept.finish()
    }

    /// Each row's value from where its argument's value falls among all of
    /// them, sorted: in memory when they fit, else on disk.
    fn sorted(&self, place: Place) -> Result<Values> {
        let mut values: Option<Spool> = None;
        let mut n = 0;
        for piece in self.over_windows(0, 0, |args, window, _| {
            let x = args[0].clone();
            let rows = UInt64Array::from_iter_values(window.start as u64..window.end as u64);
            Ok(RecordBatch::try_new(
                sorted::schema(x.data_type()),
                vec![x, Arc::new(rows)],
            )?)
        })? {
            for batch in piece? {
                n += batch.num_rows() - batch.column(0).logical_null_count();
                let spool = values.get_or_insert_with(|| Spool::new(batch.schema()));
                spool.push(batch)?;
            }
        }
        let Some(values) = values else {
            return Kept::new(&self.to).finish();
        };
        if values.bytes() <= crate::memory::work_limit() {
            let all = values.read(0..values.num_rows())?;
            drop(values);
            let batch = empty(all.num_rows())?;
            let ranks = self
                .function
                .eval(&[all.column(0).clone()], &self.at(&batch, 0))?;
            return self.one_or_rows(ranks);
        }
        let places = sorted::places(&values, n, &place, &self.to, self.progress)?;
        Ok(Values::Rows(Arc::new(places)))
    }

    /// `values` kept: one value (a total, or a one-row input's value), or
    /// one per row.
    fn one_or_rows(&self, values: ArrayRef) -> Result<Values> {
        if values.len() == 1 {
            return Ok(Values::One(values));
        }
        let mut kept = Kept::new(&self.to);
        kept.push(values)?;
        kept.finish()
    }
}

/// Values per row kept as they come.
struct Kept {
    to: DataType,
    spool: Spool,
}

impl Kept {
    fn new(to: &DataType) -> Self {
        let schema = Arc::new(Schema::new(vec![Field::new("v", to.clone(), true)]));
        Self {
            to: to.clone(),
            spool: Spool::new(schema),
        }
    }

    fn push(&mut self, values: ArrayRef) -> Result<()> {
        let values = match values.data_type() == &self.to {
            true => values,
            false => cast(&values, &self.to)?,
        };
        self.spool.push(RecordBatch::try_new(
            self.spool.schema().clone(),
            vec![values],
        )?)
    }

    fn finish(mut self) -> Result<Values> {
        self.spool.store()?;
        Ok(Values::Rows(Arc::new(self.spool)))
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
