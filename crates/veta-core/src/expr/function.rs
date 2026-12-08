//! The trait every operation of an expression implements, and what it is
//! evaluated with.

use std::any::Any;
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use arrow::array::{Array, ArrayRef, Float64Array};
use arrow::datatypes::DataType;
use arrow::record_batch::RecordBatch;

use super::Invalid;
use super::prune::{Bound, Cond};
use crate::error::{Result, invalid};

/// One operation: `+`, `greater`, `fill_null`, `sqrt`…
pub(crate) trait Function: fmt::Debug + Send + Sync {
    /// Its name as written, for errors: `"+"`, `"greater"`.
    fn name(&self) -> &str;

    /// The type of its result for arguments of `args` types, or why they
    /// don't fit. Called when the step is planned.
    fn data_type(&self, args: &[DataType]) -> Result<DataType>;

    /// Its result for `args`, each an array of `at.rows` values of the
    /// types [`Self::data_type`] was given.
    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef>;

    /// Whether it needs every row of the step's input (a total, a running
    /// value, a rank): then `args` hold every row, and the result is one
    /// value or a value per row (see [`super::Prepared`]).
    fn whole_column(&self) -> bool {
        false
    }

    /// How a whole-column operation goes over the step's input, for
    /// arguments of `args` types (see [`Pass`]).
    fn pass(&self, _args: &[DataType]) -> Result<Pass> {
        Ok(Pass::All)
    }

    /// For a condition, over row groups (`rows`) whose arguments are
    /// `args`: where it may hold, and where it surely does (see
    /// [`super::prune`]). `None` when it can't tell.
    fn bound(&self, _args: &[Bound], _rows: &[Range<usize>]) -> Option<Cond> {
        None
    }

    /// Its formula text for arguments written `args` (see
    /// [`super::formula`]); `None` when a formula can't write it.
    fn formula(&self, _args: &[String]) -> Option<String> {
        None
    }
}

/// How a whole-column operation is computed over every row without
/// holding all of its arguments (#217).
pub(crate) enum Pass {
    /// [`Function::eval`] over every row at once.
    All,
    /// [`Function::eval`] piece by piece: each row's value depends only on
    /// the rows up to `before` above it and `after` below (differences,
    /// rolling windows).
    Window { before: usize, after: usize },
    /// One value: a [`Partial`] per piece, merged in order.
    Total(Arc<dyn Fn() -> Result<Box<dyn Partial>> + Send + Sync>),
    /// A value per row, carrying a state from each batch to the next
    /// (running totals).
    Running(Box<dyn Carry>),
    /// Each row's value from where its argument's value falls among all of
    /// them, sorted (ranks): [`Function::eval`] when they fit memory, else
    /// a sort on disk and `Place` for each run of equal values.
    Sorted(Place),
}

/// The value for a value in places `first..=last` (from 1) of the `n`
/// sorted values that aren't null.
pub(crate) type Place = Arc<dyn Fn(usize, usize, usize) -> f64 + Send + Sync>;

/// A total over some rows, merged with the totals of the rows after.
pub(crate) trait Partial: Send + Any {
    /// Adds the arguments' values for the next rows, from row
    /// `first_row`.
    fn add(&mut self, args: &[ArrayRef], first_row: usize) -> Result<()>;

    /// Adds what `later` (made by the same function, over the rows after)
    /// counted.
    fn merge(&mut self, later: Box<dyn Partial>) -> Result<()>;

    /// Reports the work of [`Self::finish`] to `progress`, which can
    /// cancel it (sorting quantiles' numbers on disk).
    fn set_progress(&mut self, _progress: &crate::plan::Progress) {}

    /// The total: an array of one value.
    fn finish(self: Box<Self>) -> Result<ArrayRef>;

    fn into_any(self: Box<Self>) -> Box<dyn Any>;
}

/// `later` as the partial type `T`.
pub(crate) fn downcast<T: 'static>(later: Box<dyn Partial>) -> Result<Box<T>> {
    later
        .into_any()
        .downcast::<T>()
        .map_err(|_| invalid!(ComputeFirst))
}

/// A running value, batch after batch in row order.
pub(crate) trait Carry: Send {
    /// The values for the batch's rows (`at` says which).
    fn next(&mut self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef>;
}

/// What an expression is evaluated over.
pub(crate) struct Eval<'a> {
    pub(crate) batch: &'a RecordBatch,
    /// Rows of the batch (also when it has no columns).
    pub(crate) rows: usize,
    /// The batch's first row in the step's input, for errors.
    pub(crate) first_row: usize,
    pub(crate) invalid: Invalid,
    /// The results of whole-column operations.
    pub(crate) prepared: &'a super::Prepared,
    /// Inside `list::map`/`filter`, each value's owner: the row of the
    /// step's input its list is in, and a key for the item, apart from
    /// the other items of that row. `None`: value `i` is row
    /// `first_row + i`.
    pub(crate) items: Option<&'a [(usize, u64)]>,
}

impl Eval<'_> {
    /// The row of the step's input value `i` belongs to.
    pub(crate) fn row(&self, i: usize) -> usize {
        match self.items {
            Some(items) => items[i].0,
            None => self.first_row + i,
        }
    }

    /// A key for value `i`, apart from every other value's: its row, or
    /// for an item a key of its row and place.
    pub(crate) fn key(&self, i: usize) -> u64 {
        match self.items {
            Some(items) => items[i].1,
            None => (self.first_row + i) as u64,
        }
    }

    /// With [`Invalid::Fail`], an error at the first row where `result`
    /// has no value (null, NaN or infinity) although `function` got one in
    /// every argument: a division by zero, an overflow, a root of a
    /// negative number.
    pub(crate) fn check(&self, function: &str, args: &[ArrayRef], result: &ArrayRef) -> Result<()> {
        if self.invalid == Invalid::Nan {
            return Ok(());
        }
        let floats = result.as_any().downcast_ref::<Float64Array>();
        let missing = |i: usize| match floats {
            _ if result.is_null(i) => true,
            Some(f) => !f.value(i).is_finite(),
            None => false,
        };
        let given = |i: usize| args.iter().all(|a| has_value(a.as_ref(), i));
        match (0..result.len()).find(|&i| missing(i) && given(i)) {
            Some(i) => Err(invalid!(
                FormulaNoResult,
                row = self.row(i),
                function = function
            )),
            None => Ok(()),
        }
    }
}

/// Whether row `i` of `array` is a value: not null, and finite if a
/// decimal.
fn has_value(array: &dyn Array, i: usize) -> bool {
    if array.is_null(i) {
        return false;
    }
    match array.data_type() {
        DataType::Float64 => array
            .as_any()
            .downcast_ref::<Float64Array>()
            .is_some_and(|f| f.value(i).is_finite()),
        DataType::Float32 => array
            .as_any()
            .downcast_ref::<arrow::array::Float32Array>()
            .is_some_and(|f| f.value(i).is_finite()),
        _ => true,
    }
}
