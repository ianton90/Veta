//! Formulas as text (decision 95): what the GUI's formula box and recipes
//! hold, turned into an [`Expr`] over the columns of the step's input, and
//! back.
//!
//! ```text
//! [unit price] * [quantity]           columns in brackets
//! price * 1.21                         or bare, for simple names
//! IF([score] >= 5, "pass", "fail")     functions, any case
//! upper(left([name], 1)) & "."         & joins text
//! year([date]) = 2024 AND NOT [flag]   comparisons and logic
//! zscore([x]) > 2                      the Rust names, without module
//! norm.mean([x])                       a module in front when names clash
//! ```
//!
//! Operators as Excel: `+ - * / % ^`, `&` joins text, `= <> < <= > >=`,
//! `AND OR NOT` (also `&& || !`). Function names and keywords are
//! case-insensitive; column names are not. A name some modules share
//! picks by its arguments: `mean([x])` is the column's mean, `mean([a],
//! [b])` the mean across them in each row, `mean([list])` of each list's
//! items; `len`, `contains`, `find`, `slice` and `concat` work on text or
//! lists; `diff` on numbers (`diff([x], 1)`) or dates (`diff([start],
//! [end], "day")`). Statistics that take `sample` default to `TRUE`.
//!
//! ```no_run
//! # fn main() -> veta_core::Result<()> {
//! let df = veta_core::read_parquet("sales.parquet", false)?;
//! let net = veta_core::expr::parse("[amount] * (1 - [discount])", &df.schema())?;
//! let df = df.apply_formula("net", net, veta_core::Invalid::Nan)?;
//! # Ok(())
//! # }
//! ```

mod functions;
mod lower;
mod print;
mod syntax;

use std::sync::Arc;

use arrow::datatypes::Schema;

use super::{Expr, Kind};
use crate::error::{Error, Result, invalid};

pub use functions::functions;
pub(super) use print::{boolean, call, infix, number, quoted};
pub use syntax::{Ast, Node};

/// `text` as an expression over the columns of `schema`. The expression
/// keeps the text, as [`Expr::to_formula`] gives it back.
pub fn parse(text: &str, schema: &Schema) -> Result<Expr> {
    let node = syntax::parse(text)?;
    let expr = lower::lower(&node, schema)?;
    Ok(Expr(Kind::Formula(Arc::from(text.trim()), Arc::new(expr))))
}

/// The syntax tree of formula `text`, its names not yet looked up (no
/// schema needed); errors as [`parse`] gives them for the syntax.
pub fn syntax_tree(text: &str) -> Result<Node> {
    syntax::parse(text)
}

/// A column as a formula refers to it: its name in brackets, with each `]`
/// in it written twice (`[price [EUR]]]`).
pub fn column_ref(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

/// `error`, at character `at` (from 0) of the formula.
fn at(error: Error, at: usize) -> Error {
    match &error {
        // The innermost place is the most precise.
        Error::Invalid(e) if e.code == crate::error::ErrorCode::FormulaAt => error,
        _ => invalid!(FormulaAt, at = at + 1; cause = error),
    }
}

impl Expr {
    /// The expression as formula text: the text it was parsed from, or
    /// written from its operations. `None` when an operation has no formula
    /// (one built in Rust with settings a formula can't write yet).
    pub fn to_formula(&self) -> Option<String> {
        print::print(self, true)
    }

    /// The expression a formula's text was parsed into, or itself.
    #[cfg(test)]
    pub(crate) fn inner(&self) -> &Expr {
        match &self.0 {
            Kind::Formula(_, expr) => expr,
            _ => self,
        }
    }
}
