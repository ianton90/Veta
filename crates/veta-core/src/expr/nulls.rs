//! Nulls, conditions and types (decision 83): `is_null`, `fill_null`,
//! `fill_nan`, `when … otherwise`, `cast`.

use std::ops::Range;
use std::sync::Arc;

use arrow::array::{Array, ArrayRef, BooleanArray, new_null_array};
use arrow::compute::kernels::zip::zip;
use arrow::compute::{can_cast_types, is_not_null, is_null};
use arrow::datatypes::DataType;

use super::prune::{self, Bound, Cond};
use super::types::{
    booleans, common, computed, decimals, is_bool, is_decimal, is_number, needs_bool, nulls_false,
    text_of, to,
};
use super::{Eval, Expr, Function, Invalid};
use crate::display::type_name;
use crate::error::{Result, invalid};

/// True where the value is null.
#[derive(Debug)]
struct IsNull;

impl Function for IsNull {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        "is_null"
    }

    fn data_type(&self, _args: &[DataType]) -> Result<DataType> {
        Ok(DataType::Boolean)
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        Ok(Arc::new(is_null(&args[0])?))
    }

    fn bound(&self, args: &[Bound], rows: &[Range<usize>]) -> Option<Cond> {
        prune::is_null(&args[0], rows)
    }
}

/// `a`, or `b` where `a` is null.
#[derive(Debug)]
struct FillNull;

impl Function for FillNull {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        "fill_null"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        common(&args[0], &args[1]).ok_or_else(|| {
            invalid!(
                FormulaCantFill,
                a = type_name(&args[0]),
                b = type_name(&args[1])
            )
        })
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let t = self.data_type(&[args[0].data_type().clone(), args[1].data_type().clone()])?;
        let (a, b) = (to(&args[0], &t)?, to(&args[1], &t)?);
        Ok(zip(&is_not_null(&a)?, &a, &b)?)
    }
}

/// `a`, or `b` where `a` is NaN.
#[derive(Debug)]
struct FillNan;

impl Function for FillNan {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        "fill_nan"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        for t in args {
            if !is_number(t) {
                return Err(invalid!(
                    FormulaNeedsNumber,
                    what = "fill_nan",
                    data_type = type_name(t)
                ));
            }
        }
        Ok(match is_decimal(&args[0]) {
            true => DataType::Float64,
            false => computed(&args[0]),
        })
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        if !is_decimal(args[0].data_type()) {
            // Whole numbers have no NaN.
            return to(&args[0], &computed(args[0].data_type()));
        }
        let (a, b) = (decimals(&args[0])?, decimals(&args[1])?);
        let nan: BooleanArray = a.iter().map(|v| Some(v.is_some_and(f64::is_nan))).collect();
        Ok(zip(&nan, &b, &a)?)
    }
}

/// The chain of conditions and values built by [`super::when`].
///
/// ```no_run
/// # use veta_core::expr::{col, when};
/// let band = when(col("total").greater_eq(1000), "high")
///     .when(col("total").greater_eq(100), "mid")
///     .otherwise("low");
/// ```
#[derive(Debug, Clone)]
pub struct When {
    /// Condition, value, condition, value…
    args: Vec<Expr>,
}

impl When {
    pub(super) fn new(condition: Expr, value: Expr) -> Self {
        When {
            args: vec![condition, value],
        }
    }

    /// `value` where `condition` holds and no earlier condition did.
    pub fn when(mut self, condition: impl Into<Expr>, value: impl Into<Expr>) -> Self {
        self.args.push(condition.into());
        self.args.push(value.into());
        self
    }

    /// `value` where no condition holds.
    pub fn otherwise(mut self, value: impl Into<Expr>) -> Expr {
        self.args.push(value.into());
        Expr::call(Choose, self.args)
    }
}

/// Without `otherwise`, rows that match no condition are null.
impl From<When> for Expr {
    fn from(when: When) -> Expr {
        Expr::call(Choose, when.args)
    }
}

/// The value of the first condition that holds: arguments condition,
/// value, condition, value…, then the value for none if there is one.
#[derive(Debug)]
struct Choose;

impl Function for Choose {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call("ifs", args))
    }

    fn name(&self) -> &str {
        "when"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        let mut t = DataType::Null;
        for (i, arg) in args.iter().enumerate() {
            let condition = i % 2 == 0 && i + 1 < args.len();
            if condition {
                if !is_bool(arg) {
                    return Err(needs_bool("when", arg));
                }
                continue;
            }
            t = common(&t, arg).ok_or_else(|| {
                invalid!(FormulaCantChoose, a = type_name(&t), b = type_name(arg))
            })?;
        }
        Ok(t)
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let types: Vec<DataType> = args.iter().map(|a| a.data_type().clone()).collect();
        let t = self.data_type(&types)?;
        let pairs = args.len() / 2;
        let mut result = match args.len() % 2 {
            1 => to(&args[args.len() - 1], &t)?,
            _ => new_null_array(&t, at.rows),
        };
        for i in (0..pairs).rev() {
            let condition = nulls_false(booleans(&args[2 * i])?);
            result = zip(&condition, &to(&args[2 * i + 1], &t)?, &result)?;
        }
        Ok(result)
    }
}

/// `a` converted to `to`; values that don't convert are null, or stop the
/// step with [`Invalid::Fail`].
#[derive(Debug)]
struct Cast {
    to: DataType,
}

impl Function for Cast {
    fn formula(&self, args: &[String]) -> Option<String> {
        let to = super::formula::quoted(&type_name(&self.to));
        Some(super::formula::call("cast", &[args[0].clone(), to]))
    }

    fn name(&self) -> &str {
        "cast"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        // Text becomes a struct, list or map read as JSON.
        let json = self.to.is_nested() && crate::values::is_text(&args[0]);
        match json || can_cast_types(&args[0], &self.to) {
            true => Ok(self.to.clone()),
            false => Err(invalid!(
                FormulaCantCast,
                from = type_name(&args[0]),
                to = type_name(&self.to)
            )),
        }
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let result = to(&args[0], &self.to)?;
        if at.invalid == Invalid::Fail
            && let Some(i) = (0..result.len()).find(|&i| result.is_null(i) && args[0].is_valid(i))
        {
            return Err(invalid!(
                FormulaCastFailed,
                row = at.first_row + i,
                value = text_of(args[0].as_ref(), i),
                data_type = type_name(&self.to)
            ));
        }
        Ok(result)
    }
}

impl Expr {
    /// True where the value is null; not null: `!a.is_null()`.
    pub fn is_null(self) -> Expr {
        Expr::call(IsNull, vec![self])
    }

    /// The value, or `value` where it is null. Chain it to try several:
    /// `col("price").fill_null(col("list_price")).fill_null(0)`.
    pub fn fill_null(self, value: impl Into<Expr>) -> Expr {
        Expr::call(FillNull, vec![self, value.into()])
    }

    /// The value, or `value` where it is NaN.
    pub fn fill_nan(self, value: impl Into<Expr>) -> Expr {
        Expr::call(FillNan, vec![self, value.into()])
    }

    /// The value converted to `to`; text becomes a struct, list or map
    /// read as JSON. Values that don't convert are null, or stop the step
    /// with [`Invalid::Fail`].
    pub fn cast(self, to: DataType) -> Expr {
        Expr::call(Cast { to }, vec![self])
    }
}
