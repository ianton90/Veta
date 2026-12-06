//! Comparisons and logic (decision 82): `equals`, `greater`, `greater_eq`,
//! `less`, `less_eq`, `between`, `is_in`; `& | ^ !` on true/false values;
//! `all` and `any`.
//!
//! A comparison with null is null. Logic is three-valued: `null & false`
//! is false, `null | true` is true, anything else with null is null. NaN
//! equals itself and is above every number (IEEE 754 total order, as
//! Arrow).

use std::collections::HashSet;
use std::ops::{self, Range};
use std::sync::Arc;

use arrow::array::{Array, ArrayRef, BooleanArray, new_null_array};
use arrow::buffer::NullBuffer;
use arrow::compute::kernels::cmp;
use arrow::compute::{and_kleene, not, or_kleene};
use arrow::datatypes::DataType;
use arrow::row::{RowConverter, SortField};

use super::prune::{self, Bound, Cond, Order};
use super::types::{booleans, cant_compare, common, compared, is_bool, is_number, needs_bool, to};
use super::{Eval, Expr, Function};
use crate::display::type_name;
use crate::error::{Result, invalid};
use crate::frame::IntoValue;

#[derive(Debug, Clone, Copy)]
enum Cmp {
    Equals,
    Greater,
    GreaterEq,
    Less,
    LessEq,
}

/// `a` compared with `b`.
#[derive(Debug)]
struct Compare(Cmp);

impl Function for Compare {
    fn formula(&self, args: &[String]) -> Option<String> {
        let op = match self.0 {
            Cmp::Equals => "=",
            Cmp::Greater => ">",
            Cmp::GreaterEq => ">=",
            Cmp::Less => "<",
            Cmp::LessEq => "<=",
        };
        Some(super::formula::infix(op, args))
    }

    fn name(&self) -> &str {
        match self.0 {
            Cmp::Equals => "equals",
            Cmp::Greater => "greater",
            Cmp::GreaterEq => "greater_eq",
            Cmp::Less => "less",
            Cmp::LessEq => "less_eq",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        let t = compared(&args[0], &args[1]).ok_or_else(|| cant_compare(&args[0], &args[1]))?;
        // Structs, lists and maps are only equal or not.
        if t.is_nested() && !matches!(self.0, Cmp::Equals) {
            return Err(cant_compare(&args[0], &args[1]));
        }
        Ok(DataType::Boolean)
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        Ok(Arc::new(compare(self.0, &args[0], &args[1])?))
    }

    fn bound(&self, args: &[Bound], rows: &[Range<usize>]) -> Option<Cond> {
        let order = match self.0 {
            Cmp::Equals => Order::Equals,
            Cmp::Greater => Order::Greater,
            Cmp::GreaterEq => Order::GreaterEq,
            Cmp::Less => Order::Less,
            Cmp::LessEq => Order::LessEq,
        };
        prune::compare(order, &args[0], &args[1], rows.len())
    }
}

/// `a` compared with `b`, as their common type.
fn compare(op: Cmp, a: &ArrayRef, b: &ArrayRef) -> Result<BooleanArray> {
    let t = compared(a.data_type(), b.data_type())
        .ok_or_else(|| cant_compare(a.data_type(), b.data_type()))?;
    if t == DataType::Null {
        return Ok(BooleanArray::new_null(a.len()));
    }
    let (a, b) = (to(a, &t)?, to(b, &t)?);
    if t.is_nested() {
        return match op {
            Cmp::Equals => nested_equals(&a, &b),
            _ => Err(cant_compare(a.data_type(), b.data_type())),
        };
    }
    Ok(match op {
        Cmp::Equals => cmp::eq(&a, &b)?,
        Cmp::Greater => cmp::gt(&a, &b)?,
        Cmp::GreaterEq => cmp::gt_eq(&a, &b)?,
        Cmp::Less => cmp::lt(&a, &b)?,
        Cmp::LessEq => cmp::lt_eq(&a, &b)?,
    })
}

/// Whether structs, lists or maps of one type are equal, row by row
/// (Arrow's row format: NaN equals itself, as in other comparisons).
fn nested_equals(a: &ArrayRef, b: &ArrayRef) -> Result<BooleanArray> {
    let converter = RowConverter::new(vec![SortField::new(a.data_type().clone())])?;
    let left = converter.convert_columns(std::slice::from_ref(a))?;
    let right = converter.convert_columns(std::slice::from_ref(b))?;
    Ok((0..a.len())
        .map(|i| (a.is_valid(i) && b.is_valid(i)).then(|| left.row(i) == right.row(i)))
        .collect())
}

/// `low <= a <= high`.
#[derive(Debug)]
struct Between;

impl Function for Between {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        "between"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        for bound in &args[1..] {
            let t = compared(&args[0], bound).ok_or_else(|| cant_compare(&args[0], bound))?;
            if t.is_nested() {
                return Err(cant_compare(&args[0], bound));
            }
        }
        Ok(DataType::Boolean)
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let low = compare(Cmp::GreaterEq, &args[0], &args[1])?;
        let high = compare(Cmp::LessEq, &args[0], &args[2])?;
        Ok(Arc::new(and_kleene(&low, &high)?))
    }

    fn bound(&self, args: &[Bound], rows: &[Range<usize>]) -> Option<Cond> {
        let n = rows.len();
        let low = prune::compare(Order::GreaterEq, &args[0], &args[1], n);
        let high = prune::compare(Order::LessEq, &args[0], &args[2], n);
        if low.is_none() && high.is_none() {
            return None;
        }
        let unknown = || Cond::unknown(n);
        Some(
            low.unwrap_or_else(unknown)
                .and(high.unwrap_or_else(unknown)),
        )
    }
}

/// Whether `a` is one of `values`.
#[derive(Debug)]
struct IsIn {
    values: ArrayRef,
}

impl Function for IsIn {
    fn formula(&self, args: &[String]) -> Option<String> {
        let mut all = args.to_vec();
        for i in 0..self.values.len() {
            all.push(super::Expr(super::Kind::Value(self.values.slice(i, 1))).to_formula()?);
        }
        Some(super::formula::call("is_in", &all))
    }

    fn name(&self) -> &str {
        "is_in"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        common(&args[0], self.values.data_type())
            .ok_or_else(|| cant_compare(&args[0], self.values.data_type()))?;
        Ok(DataType::Boolean)
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let a = &args[0];
        let t = common(a.data_type(), self.values.data_type())
            .ok_or_else(|| cant_compare(a.data_type(), self.values.data_type()))?;
        if t == DataType::Null {
            return Ok(new_null_array(&DataType::Boolean, a.len()));
        }
        let converter = RowConverter::new(vec![SortField::new(t.clone())])?;
        let values = converter.convert_columns(&[to(&self.values, &t)?])?;
        let set: HashSet<_> = values.iter().collect();
        let a = to(a, &t)?;
        let rows = converter.convert_columns(std::slice::from_ref(&a))?;
        Ok(Arc::new(
            (0..a.len())
                .map(|i| a.is_valid(i).then(|| set.contains(&rows.row(i))))
                .collect::<BooleanArray>(),
        ))
    }

    fn bound(&self, args: &[Bound], rows: &[Range<usize>]) -> Option<Cond> {
        prune::is_in(&args[0], &self.values, rows.len())
    }
}

#[derive(Debug, Clone, Copy)]
enum Op {
    And,
    Or,
    Xor,
    Not,
}

/// `a & b`, `a | b`, `a ^ b` or `!a`, on true/false values only: on
/// numbers `^` would read as a power and `!` as a bitwise not (decision
/// 82).
#[derive(Debug)]
struct Logic(Op);

impl Function for Logic {
    fn formula(&self, args: &[String]) -> Option<String> {
        match self.0 {
            Op::And => Some(super::formula::infix("AND", args)),
            Op::Or => Some(super::formula::infix("OR", args)),
            Op::Not => Some(format!("(NOT {})", args[0])),
            Op::Xor => None,
        }
    }

    fn name(&self) -> &str {
        match self.0 {
            Op::And => "&",
            Op::Or => "|",
            Op::Xor => "^",
            Op::Not => "!",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        for t in args {
            if is_number(t) && *t != DataType::Null {
                return Err(invalid!(
                    FormulaLogicOnNumbers,
                    what = self.name(),
                    data_type = type_name(t)
                ));
            }
            if !is_bool(t) {
                return Err(needs_bool(self.name(), t));
            }
        }
        Ok(DataType::Boolean)
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let a = booleans(&args[0])?;
        if let Op::Not = self.0 {
            return Ok(Arc::new(not(&a)?));
        }
        let b = booleans(&args[1])?;
        Ok(Arc::new(match self.0 {
            Op::And => and_kleene(&a, &b)?,
            Op::Or => or_kleene(&a, &b)?,
            _ => BooleanArray::new(
                a.values() ^ b.values(),
                NullBuffer::union(a.nulls(), b.nulls()),
            ),
        }))
    }

    fn bound(&self, args: &[Bound], rows: &[Range<usize>]) -> Option<Cond> {
        let n = rows.len();
        Some(match self.0 {
            Op::And => args[0].cond(n).and(args[1].cond(n)),
            Op::Or => args[0].cond(n).or(args[1].cond(n)),
            Op::Not => args[0].cond(n).not(),
            Op::Xor => return None,
        })
    }
}

/// Every condition true ([`super::all`]), or any ([`super::any`]).
#[derive(Debug)]
struct Fold {
    all: bool,
}

impl Function for Fold {
    fn formula(&self, args: &[String]) -> Option<String> {
        let name = match self.all {
            true => "and",
            false => "or",
        };
        Some(super::formula::call(name, args))
    }

    fn name(&self) -> &str {
        match self.all {
            true => "all",
            false => "any",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        match args.iter().find(|t| !is_bool(t)) {
            Some(t) => Err(needs_bool(self.name(), t)),
            None => Ok(DataType::Boolean),
        }
    }

    fn bound(&self, args: &[Bound], rows: &[Range<usize>]) -> Option<Cond> {
        let n = rows.len();
        let conds = args.iter().map(|a| a.cond(n)).collect();
        Some(Cond::fold(self.all, conds, n))
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let mut result = BooleanArray::from(vec![self.all; at.rows]);
        for arg in args {
            let arg = booleans(arg)?;
            result = match self.all {
                true => and_kleene(&result, &arg)?,
                false => or_kleene(&result, &arg)?,
            };
        }
        Ok(Arc::new(result))
    }
}

pub(super) fn all(conditions: Vec<Expr>) -> Expr {
    Expr::call(Fold { all: true }, conditions)
}

pub(super) fn any(conditions: Vec<Expr>) -> Expr {
    Expr::call(Fold { all: false }, conditions)
}

impl Expr {
    fn compare(self, op: Cmp, other: impl Into<Expr>) -> Expr {
        Expr::call(Compare(op), vec![self, other.into()])
    }

    /// True where it equals `other`. Not equal: `!a.equals(b)`.
    pub fn equals(self, other: impl Into<Expr>) -> Expr {
        self.compare(Cmp::Equals, other)
    }

    /// True where it is above `other`.
    pub fn greater(self, other: impl Into<Expr>) -> Expr {
        self.compare(Cmp::Greater, other)
    }

    /// True where it is `other` or above.
    pub fn greater_eq(self, other: impl Into<Expr>) -> Expr {
        self.compare(Cmp::GreaterEq, other)
    }

    /// True where it is below `other`.
    pub fn less(self, other: impl Into<Expr>) -> Expr {
        self.compare(Cmp::Less, other)
    }

    /// True where it is `other` or below.
    pub fn less_eq(self, other: impl Into<Expr>) -> Expr {
        self.compare(Cmp::LessEq, other)
    }

    /// True where it is from `low` to `high`, both included.
    pub fn between(self, low: impl Into<Expr>, high: impl Into<Expr>) -> Expr {
        Expr::call(Between, vec![self, low.into(), high.into()])
    }

    /// True where it is one of `values`: `col("country").is_in(["ES", "PT"])`.
    pub fn is_in<V: IntoValue>(self, values: impl IntoIterator<Item = V>) -> Expr {
        self.one_of_values(values.into_iter().map(IntoValue::into_value).collect())
    }

    /// [`Self::is_in`] with values of one row each.
    pub(crate) fn one_of_values(self, values: Vec<ArrayRef>) -> Expr {
        let values = match values.first() {
            None => new_null_array(&DataType::Null, 0),
            Some(_) => {
                let refs: Vec<&dyn Array> = values.iter().map(|v| v.as_ref()).collect();
                arrow::compute::concat(&refs).unwrap_or_else(|_| new_null_array(&DataType::Null, 0))
            }
        };
        Expr::call(IsIn { values }, vec![self])
    }
}

impl<T: Into<Expr>> ops::BitAnd<T> for Expr {
    type Output = Expr;

    fn bitand(self, rhs: T) -> Expr {
        Expr::call(Logic(Op::And), vec![self, rhs.into()])
    }
}

impl<T: Into<Expr>> ops::BitOr<T> for Expr {
    type Output = Expr;

    fn bitor(self, rhs: T) -> Expr {
        Expr::call(Logic(Op::Or), vec![self, rhs.into()])
    }
}

impl<T: Into<Expr>> ops::BitXor<T> for Expr {
    type Output = Expr;

    fn bitxor(self, rhs: T) -> Expr {
        Expr::call(Logic(Op::Xor), vec![self, rhs.into()])
    }
}

impl ops::Not for Expr {
    type Output = Expr;

    fn not(self) -> Expr {
        Expr::call(Logic(Op::Not), vec![self])
    }
}
