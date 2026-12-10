//! Expressions: formulas as trees of operations, built in Rust and applied
//! with [`DataFrame::apply_formula`](crate::DataFrame::apply_formula) or
//! [`DataFrame::filter`](crate::DataFrame::filter).
//!
//! ```no_run
//! # fn main() -> veta_core::Result<()> {
//! use veta_core::expr::{col, when};
//! use veta_core::Invalid;
//!
//! let df = veta_core::read_parquet("sales.parquet", false)?;
//! let df = df
//!     .filter(col("amount").greater(100) & !col("status").equals("void"))?
//!     .apply_formula("net", col("amount") * (1 - col("discount")), Invalid::Nan)?
//!     .apply_formula(
//!         "band",
//!         when(col("net").greater_eq(1000), "high")
//!             .when(col("net").greater_eq(100), "mid")
//!             .otherwise("low"),
//!         Invalid::Nan,
//!     )?;
//! # Ok(())
//! # }
//! ```
//!
//! Each operation is a [`Function`]: it checks the types it is given when
//! the step is planned, and computes whole batches when it runs. A new
//! function is a new type implementing it, plus the function or method that
//! builds it. Decisions 77–90 list the names; the modules are `math`,
//! `stats`, `norm`, `text`, `date`, `list` and `structs`.

mod arith;
pub mod date;
mod formula;
mod function;
mod items;
pub mod list;
mod logic;
pub mod math;
pub mod norm;
mod nulls;
mod prune;
mod sorted;
pub mod stats;
pub mod structs;
pub mod text;
mod types;
mod whole;

use std::fmt;
use std::sync::Arc;

use arrow::array::{Array, ArrayRef, UInt32Array, new_null_array};
use arrow::compute::take;
use arrow::datatypes::{DataType, Schema};
use arrow::record_batch::RecordBatch;

use crate::error::{Result, invalid};
use crate::frame::IntoValue;

pub use formula::{Ast, Node as SyntaxNode, column_ref, functions, parse, syntax_tree};
pub(crate) use function::{Carry, Eval, Function, Partial, Pass, Place, downcast};
pub use nulls::When;
pub(crate) use prune::{ColumnStats, Groups};
pub(crate) use types::{booleans, nulls_false};
pub(crate) use whole::Prepared;

/// What a formula does with a value it can't compute: a root of a negative
/// number, a logarithm of zero, a division by zero, a value that doesn't
/// convert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Invalid {
    /// Decimals become NaN or infinity (IEEE 754), other values null.
    #[default]
    Nan,
    /// The step stops at the first one, naming its row and the operation.
    Fail,
}

/// A formula: a column, a value, or an operation on other expressions.
///
/// Expressions don't implement `==` or `<`: comparisons build expressions
/// ([`Expr::equals`], [`Expr::greater`], …), so `col("a") == lit(5)`
/// doesn't compile instead of silently being `false`.
#[derive(Clone)]
pub struct Expr(Kind);

#[derive(Clone)]
enum Kind {
    Column(String),
    /// One value (an array of length 1).
    Value(ArrayRef),
    Call(Arc<dyn Function>, Vec<Expr>),
    /// An expression parsed from this formula text.
    Formula(Arc<str>, Arc<Expr>),
}

impl fmt::Debug for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Kind::Column(name) => write!(f, "col({name:?})"),
            Kind::Value(value) => match value.is_null(0) {
                true => write!(f, "null"),
                false => write!(f, "{}", types::text_of(value, 0)),
            },
            Kind::Formula(text, _) => write!(f, "{text}"),
            Kind::Call(function, args) => {
                write!(f, "{}(", function.name())?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{arg:?}")?;
                }
                write!(f, ")")
            }
        }
    }
}

/// The column named `name`.
pub fn col(name: impl Into<String>) -> Expr {
    Expr(Kind::Column(name.into()))
}

/// One value: a number, text, a boolean, [`Null`](crate::Null) or `None`.
/// Plain values are also accepted wherever an expression is expected.
pub fn lit(value: impl IntoValue) -> Expr {
    Expr(Kind::Value(value.into_value()))
}

/// True where every condition is (true for none).
pub fn all(conditions: impl IntoIterator<Item = impl Into<Expr>>) -> Expr {
    logic::all(conditions.into_iter().map(Into::into).collect())
}

/// True where any condition is (false for none).
pub fn any(conditions: impl IntoIterator<Item = impl Into<Expr>>) -> Expr {
    logic::any(conditions.into_iter().map(Into::into).collect())
}

/// `value` where `condition` holds; chain more with [`When::when`] and end
/// with [`When::otherwise`]. The first condition that holds wins; rows that
/// match none are null unless `otherwise` gives a value.
pub fn when(condition: impl Into<Expr>, value: impl Into<Expr>) -> When {
    When::new(condition.into(), value.into())
}

impl<T: IntoValue> From<T> for Expr {
    fn from(value: T) -> Self {
        lit(value)
    }
}

impl Expr {
    /// `function` applied to `args`.
    pub(crate) fn call(function: impl Function + 'static, args: Vec<Expr>) -> Self {
        Expr(Kind::Call(Arc::new(function), args))
    }

    /// The value, when it is one value.
    pub(crate) fn value(&self) -> Option<ArrayRef> {
        match &self.0 {
            Kind::Value(value) => Some(value.clone()),
            Kind::Formula(_, expr) => expr.value(),
            _ => None,
        }
    }

    /// The columns it reads, each once, in the order they appear.
    pub fn columns(&self) -> Vec<String> {
        let mut names = Vec::new();
        self.collect_columns(&mut names);
        names
    }

    fn collect_columns(&self, names: &mut Vec<String>) {
        match &self.0 {
            Kind::Column(name) if !names.contains(name) => names.push(name.clone()),
            Kind::Column(_) | Kind::Value(_) => {}
            Kind::Call(_, args) => args.iter().for_each(|a| a.collect_columns(names)),
            Kind::Formula(_, expr) => expr.collect_columns(names),
        }
    }

    /// The type of its values over `schema`, checking that every operation
    /// gets the types it needs.
    pub fn data_type(&self, schema: &Schema) -> Result<DataType> {
        match &self.0 {
            Kind::Column(name) if name == items::ELEMENT && schema.index_of(name).is_err() => {
                Err(invalid!(FormulaElementOutside))
            }
            Kind::Column(name) => Ok(schema
                .field_with_name(name)
                .map_err(|_| invalid!(ColumnNotFound, column = name))?
                .data_type()
                .clone()),
            Kind::Value(value) => Ok(value.data_type().clone()),
            Kind::Formula(_, expr) => expr.data_type(schema),
            Kind::Call(function, args) => {
                let types = args
                    .iter()
                    .map(|a| a.data_type(schema))
                    .collect::<Result<Vec<_>>>()?;
                function.data_type(&types)
            }
        }
    }

    /// Its values for the rows of `batch`, whose first row is row
    /// `first_row` of the step's input. Each operation computes its inputs,
    /// then itself; an input is freed as soon as it has been used.
    #[cfg(test)]
    pub(crate) fn eval(
        &self,
        batch: &RecordBatch,
        first_row: usize,
        invalid: Invalid,
    ) -> Result<ArrayRef> {
        self.eval_prepared(batch, first_row, invalid, &Prepared::default())
    }

    /// [`Self::eval`] with its whole-column operations already computed
    /// over the step's input ([`Self::prepare`]).
    pub(crate) fn eval_prepared(
        &self,
        batch: &RecordBatch,
        first_row: usize,
        invalid: Invalid,
        prepared: &Prepared,
    ) -> Result<ArrayRef> {
        self.eval_at(&Eval {
            rows: batch.num_rows(),
            batch,
            first_row,
            invalid,
            prepared,
            items: None,
        })
    }

    fn eval_at(&self, at: &Eval) -> Result<ArrayRef> {
        match &self.0 {
            Kind::Column(name) => Ok(at
                .batch
                .column_by_name(name)
                .ok_or_else(|| invalid!(ColumnNotFound, column = name))?
                .clone()),
            Kind::Value(value) => Ok(repeat(value, at.rows)?),
            Kind::Formula(_, expr) => expr.eval_at(at),
            Kind::Call(function, _) if function.whole_column() => {
                at.prepared.get(function, at.first_row, at.rows)
            }
            Kind::Call(function, args) => {
                let args = args
                    .iter()
                    .map(|a| a.eval_at(at))
                    .collect::<Result<Vec<_>>>()?;
                function.eval(&args, at)
            }
        }
    }
}

/// `value` (one value) repeated `rows` times.
fn repeat(value: &ArrayRef, rows: usize) -> Result<ArrayRef> {
    if value.is_null(0) {
        return Ok(new_null_array(value.data_type(), rows));
    }
    Ok(take(value, &UInt32Array::from(vec![0; rows]), None)?)
}

#[cfg(test)]
mod tests;
