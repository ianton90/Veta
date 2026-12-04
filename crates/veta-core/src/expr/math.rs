//! Mathematical functions (decisions 77, 78, 80): powers and roots,
//! logarithms, the 24 trigonometric functions, angles, rounding, sign and
//! size, NaN tests, `hypot`, `log1p`, `expm1`, `gcd`, `lcm`, bitwise.
//!
//! ```no_run
//! # use veta_core::expr::{col, math};
//! let distance = math::sqrt(col("a") * col("a") + col("b") * col("b"));
//! let rounded = math::round(col("price") * 1.21, 2);
//! let angle = math::degrees(math::atan2(col("y"), col("x")));
//! ```
//!
//! Functions of decimals give decimals (`Float64`); with no real result
//! (`sqrt(-1)`, `ln(0)`) they give NaN or infinity, or stop the step under
//! [`Invalid::Fail`](super::Invalid::Fail). Rounding, `abs`, `sign`,
//! `clip`, `floor_div` keep whole numbers whole; `gcd`, `lcm` and the
//! bitwise functions take whole numbers only.

use std::f64::consts::{FRAC_PI_2, PI};
use std::sync::Arc;

use arrow::array::{Array, ArrayRef, BooleanArray, Float64Array, Int64Array};
use arrow::compute::binary;
use arrow::datatypes::DataType;

use super::types::{decimals, is_decimal, is_number, is_whole, needs_number, number_type, whole};
use super::{Eval, Expr, Function};
use crate::display::type_name;
use crate::error::{Result, invalid};

/// Checks that every argument is a number.
pub(super) fn numbers(name: &str, args: &[DataType]) -> Result<()> {
    match args.iter().find(|t| !is_number(t)) {
        Some(t) => Err(needs_number(name, t)),
        None => Ok(()),
    }
}

/// The type of numbers `args` compute as together.
fn numbers_type(args: &[DataType]) -> DataType {
    match args.iter().any(is_decimal) {
        true => DataType::Float64,
        false => DataType::Int64,
    }
}

/// A function of one decimal.
#[derive(Debug)]
struct Real1 {
    name: &'static str,
    f: fn(f64) -> f64,
}

impl Function for Real1 {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        self.name
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        numbers(self.name, args)?;
        Ok(DataType::Float64)
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let x = decimals(&args[0])?;
        let result: ArrayRef = Arc::new(x.unary::<_, arrow::datatypes::Float64Type>(self.f));
        at.check(self.name, args, &result)?;
        Ok(result)
    }
}

/// A function of two decimals.
#[derive(Debug)]
struct Real2 {
    name: &'static str,
    f: fn(f64, f64) -> f64,
}

impl Function for Real2 {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        self.name
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        numbers(self.name, args)?;
        Ok(DataType::Float64)
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let (a, b) = (decimals(&args[0])?, decimals(&args[1])?);
        let result: Float64Array = binary(&a, &b, self.f)?;
        let result: ArrayRef = Arc::new(result);
        at.check(self.name, args, &result)?;
        Ok(result)
    }
}

/// A function of whole numbers only, giving a whole number (null when it
/// has none).
#[derive(Debug)]
struct Whole {
    name: &'static str,
    f: fn(i64, i64) -> Option<i64>,
}

impl Function for Whole {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        self.name
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        match args.iter().find(|t| !is_whole(t) && **t != DataType::Null) {
            Some(t) => Err(invalid!(
                FormulaNeedsWholeNumber,
                what = self.name,
                data_type = type_name(t)
            )),
            None => Ok(DataType::Int64),
        }
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let a = whole(&args[0])?;
        let b = match args.get(1) {
            Some(b) => whole(b)?,
            None => a.clone(),
        };
        let f = self.f;
        let result: ArrayRef = Arc::new(
            a.iter()
                .zip(b.iter())
                .map(|(a, b)| f(a?, b?))
                .collect::<Int64Array>(),
        );
        at.check(self.name, args, &result)?;
        Ok(result)
    }
}

/// A function that keeps whole numbers whole: `whole` for them, `decimal`
/// for decimals. Arguments after the first are its parameters (digits,
/// bounds), of any number type.
#[derive(Debug)]
struct Keeps {
    name: &'static str,
    whole: fn(i64, &[f64]) -> Option<i64>,
    decimal: fn(f64, &[f64]) -> f64,
}

impl Function for Keeps {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        self.name
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        numbers(self.name, args)?;
        Ok(number_type(&args[0], &args[0]))
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let params = args[1..].iter().map(decimals).collect::<Result<Vec<_>>>()?;
        let mut p = vec![0.0; params.len()];
        // Row `i`'s parameters into `p`; false if one is null.
        let fill = |i: usize, p: &mut [f64]| {
            for (v, param) in p.iter_mut().zip(&params) {
                if param.is_null(i) {
                    return false;
                }
                *v = param.value(i);
            }
            true
        };
        let result: ArrayRef = match is_decimal(args[0].data_type()) {
            true => {
                let x = decimals(&args[0])?;
                let mut out = Vec::with_capacity(x.len());
                for (i, v) in x.iter().enumerate() {
                    out.push(match v {
                        Some(v) if fill(i, &mut p) => Some((self.decimal)(v, &p)),
                        _ => None,
                    });
                }
                Arc::new(Float64Array::from(out))
            }
            false => {
                let x = whole(&args[0])?;
                let mut out = Vec::with_capacity(x.len());
                for (i, v) in x.iter().enumerate() {
                    out.push(match v {
                        Some(v) if fill(i, &mut p) => (self.whole)(v, &p),
                        _ => None,
                    });
                }
                Arc::new(Int64Array::from(out))
            }
        };
        at.check(self.name, args, &result)?;
        Ok(result)
    }
}

/// `floor(a / b)`: whole for whole numbers (null when dividing by zero).
#[derive(Debug)]
struct FloorDiv;

impl Function for FloorDiv {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        "floor_div"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        numbers("floor_div", args)?;
        Ok(numbers_type(args))
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let result: ArrayRef =
            match numbers_type(&[args[0].data_type().clone(), args[1].data_type().clone()]) {
                DataType::Float64 => {
                    let r: Float64Array =
                        binary(&decimals(&args[0])?, &decimals(&args[1])?, |a, b| {
                            (a / b).floor()
                        })?;
                    Arc::new(r)
                }
                _ => {
                    let (a, b) = (whole(&args[0])?, whole(&args[1])?);
                    Arc::new(
                        a.iter()
                            .zip(b.iter())
                            .map(|(a, b)| floor_div_whole(a?, b?))
                            .collect::<Int64Array>(),
                    )
                }
            };
        at.check("floor_div", args, &result)?;
        Ok(result)
    }
}

fn floor_div_whole(a: i64, b: i64) -> Option<i64> {
    let q = a.checked_div(b)?;
    Some(match a % b != 0 && (a < 0) != (b < 0) {
        true => q - 1,
        false => q,
    })
}

/// Whether a value is NaN, finite or infinite.
#[derive(Debug)]
struct Test {
    name: &'static str,
    decimal: fn(f64) -> bool,
    whole: bool,
}

impl Function for Test {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        self.name
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        numbers(self.name, args)?;
        Ok(DataType::Boolean)
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        Ok(Arc::new(match is_decimal(args[0].data_type()) {
            true => decimals(&args[0])?
                .iter()
                .map(|v| v.map(self.decimal))
                .collect::<BooleanArray>(),
            false => (0..args[0].len())
                .map(|i| args[0].is_valid(i).then_some(self.whole))
                .collect::<BooleanArray>(),
        }))
    }
}

/// `x` with no change (the whole-number side of floor, ceil, trunc).
fn same(x: i64, _: &[f64]) -> Option<i64> {
    Some(x)
}

fn call(f: impl Function + 'static, args: Vec<Expr>) -> Expr {
    Expr::call(f, args)
}

pub(super) fn real1(name: &'static str, f: fn(f64) -> f64, x: impl Into<Expr>) -> Expr {
    call(Real1 { name, f }, vec![x.into()])
}

pub(super) fn real2(
    name: &'static str,
    f: fn(f64, f64) -> f64,
    a: impl Into<Expr>,
    b: impl Into<Expr>,
) -> Expr {
    call(Real2 { name, f }, vec![a.into(), b.into()])
}

pub(super) fn whole2(
    name: &'static str,
    f: fn(i64, i64) -> Option<i64>,
    a: impl Into<Expr>,
    b: impl Into<Expr>,
) -> Expr {
    call(Whole { name, f }, vec![a.into(), b.into()])
}

fn keeps(
    name: &'static str,
    whole: fn(i64, &[f64]) -> Option<i64>,
    decimal: fn(f64, &[f64]) -> f64,
    args: Vec<Expr>,
) -> Expr {
    call(
        Keeps {
            name,
            whole,
            decimal,
        },
        args,
    )
}

// Arithmetic.

/// `a` divided by `b`, rounded down (−7 // 2 = −4): whole for whole
/// numbers, null when dividing them by zero (decision 77).
pub fn floor_div(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    call(FloorDiv, vec![a.into(), b.into()])
}

// Powers and roots.

/// `x` to the power `y`.
pub fn pow(x: impl Into<Expr>, y: impl Into<Expr>) -> Expr {
    real2("pow", f64::powf, x, y)
}

/// The `n`th root of `x`: `root(8, 3)` = 2. A negative `x` has one only
/// for odd whole `n` (`root(-8, 3)` = −2); otherwise NaN (decision 78).
pub fn root(x: impl Into<Expr>, n: impl Into<Expr>) -> Expr {
    real2("root", nth_root, x, n)
}

/// The square root: `root(x, 2)`.
pub fn sqrt(x: impl Into<Expr>) -> Expr {
    root(x, 2)
}

/// The cube root: `root(x, 3)`.
pub fn cbrt(x: impl Into<Expr>) -> Expr {
    root(x, 3)
}

/// The `n`th root of `x`: exact `sqrt` and `cbrt` for 2 and 3; otherwise
/// `x^(1/n)`, with one Newton step for whole `n` (1/n can't be stored
/// exactly, so `x^(1/3)` of 1000 is 9.999999999999998).
pub(crate) fn nth_root(x: f64, n: f64) -> f64 {
    if n < 0.0 {
        return 1.0 / nth_root(x, -n);
    }
    let whole = n.fract() == 0.0 && n <= i32::MAX as f64;
    if n == 0.0 || (x < 0.0 && !(whole && n % 2.0 == 1.0)) {
        return f64::NAN;
    }
    if n == 2.0 {
        return x.sqrt();
    }
    if n == 3.0 {
        return x.cbrt();
    }
    if x < 0.0 {
        return -nth_root(-x, n);
    }
    let y = x.powf(1.0 / n);
    if !whole || y == 0.0 || !y.is_finite() {
        return y;
    }
    let k = n as i32;
    let better = y - (y.powi(k) - x) / (n * y.powi(k - 1));
    match better.is_finite() {
        true => better,
        false => y,
    }
}

/// e to the power `x`.
pub fn exp(x: impl Into<Expr>) -> Expr {
    real1("exp", f64::exp, x)
}

// Logarithms.

/// The natural logarithm.
pub fn ln(x: impl Into<Expr>) -> Expr {
    real1("ln", f64::ln, x)
}

/// The logarithm of `x` in `base`.
pub fn log(x: impl Into<Expr>, base: impl Into<Expr>) -> Expr {
    real2("log", f64::log, x, base)
}

/// The base-10 logarithm.
pub fn log10(x: impl Into<Expr>) -> Expr {
    real1("log10", f64::log10, x)
}

/// The base-2 logarithm.
pub fn log2(x: impl Into<Expr>) -> Expr {
    real1("log2", f64::log2, x)
}

/// ln(1 + x), exact for tiny `x`.
pub fn log1p(x: impl Into<Expr>) -> Expr {
    real1("log1p", f64::ln_1p, x)
}

/// eˣ − 1, exact for tiny `x`.
pub fn expm1(x: impl Into<Expr>) -> Expr {
    real1("expm1", f64::exp_m1, x)
}

// Trigonometry, angles in radians.

macro_rules! trig {
    ($($(#[$doc:meta])* $name:ident => $f:expr;)*) => {
        $(
            $(#[$doc])*
            pub fn $name(x: impl Into<Expr>) -> Expr {
                real1(stringify!($name), $f, x)
            }
        )*
    };
}

trig! {
    /// The sine.
    sin => f64::sin;
    /// The cosine.
    cos => f64::cos;
    /// The tangent.
    tan => f64::tan;
    /// The cotangent, 1 / tan.
    cot => |x| 1.0 / x.tan();
    /// The secant, 1 / cos.
    sec => |x| 1.0 / x.cos();
    /// The cosecant, 1 / sin.
    csc => |x| 1.0 / x.sin();
    /// The arcsine, −π/2 to π/2.
    asin => f64::asin;
    /// The arccosine, 0 to π.
    acos => f64::acos;
    /// The arctangent, −π/2 to π/2.
    atan => f64::atan;
    /// The arccotangent, 0 to π (as Excel's `ACOT`).
    acot => |x| FRAC_PI_2 - x.atan();
    /// The arcsecant, acos(1 / x).
    asec => |x| (1.0 / x).acos();
    /// The arccosecant, asin(1 / x).
    acsc => |x| (1.0 / x).asin();
    /// The hyperbolic sine.
    sinh => f64::sinh;
    /// The hyperbolic cosine.
    cosh => f64::cosh;
    /// The hyperbolic tangent.
    tanh => f64::tanh;
    /// The hyperbolic cotangent, 1 / tanh.
    coth => |x| 1.0 / x.tanh();
    /// The hyperbolic secant, 1 / cosh.
    sech => |x| 1.0 / x.cosh();
    /// The hyperbolic cosecant, 1 / sinh.
    csch => |x| 1.0 / x.sinh();
    /// The inverse hyperbolic sine.
    asinh => f64::asinh;
    /// The inverse hyperbolic cosine.
    acosh => f64::acosh;
    /// The inverse hyperbolic tangent.
    atanh => f64::atanh;
    /// The inverse hyperbolic cotangent, atanh(1 / x).
    acoth => |x| (1.0 / x).atanh();
    /// The inverse hyperbolic secant, acosh(1 / x).
    asech => |x| (1.0 / x).acosh();
    /// The inverse hyperbolic cosecant, asinh(1 / x).
    acsch => |x| (1.0 / x).asinh();
    /// Radians to degrees: `degrees(pi())` = 180.
    degrees => f64::to_degrees;
    /// Degrees to radians: `sin(radians(30))` = 0.5.
    radians => f64::to_radians;
}

/// The angle of the point (`x`, `y`) from the x axis, −π to π.
pub fn atan2(y: impl Into<Expr>, x: impl Into<Expr>) -> Expr {
    real2("atan2", f64::atan2, y, x)
}

/// π, the closest 64-bit number to it (16 significant digits).
pub fn pi() -> Expr {
    Expr::from(PI)
}

/// The row's number, counted from 1.
pub fn row() -> Expr {
    call(Row, vec![])
}

#[derive(Debug)]
struct Row;

impl Function for Row {
    fn formula(&self, _args: &[String]) -> Option<String> {
        Some("row()".into())
    }

    fn name(&self) -> &str {
        "row"
    }

    fn data_type(&self, _args: &[DataType]) -> Result<DataType> {
        Ok(DataType::Int64)
    }

    fn eval(&self, _args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let first = at.first_row as i64 + 1;
        Ok(Arc::new(Int64Array::from_iter_values(
            first..first + at.rows as i64,
        )))
    }
}

/// √(a² + b²), without overflow for large values.
pub fn hypot(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    real2("hypot", f64::hypot, a, b)
}

// Rounding. Halves go away from zero (2.5 → 3, −2.5 → −3), after rounding
// to 15 significant digits as Excel does, so 2.675 (stored as
// 2.67499999…) rounds to 2.68.

/// `x` rounded to `digits` decimals (negative: tens, hundreds…).
pub fn round(x: impl Into<Expr>, digits: impl Into<Expr>) -> Expr {
    keeps(
        "round",
        |x, p| round_whole(x, p[0], f64::round),
        |x, p| round_decimal(x, p[0], f64::round),
        vec![x.into(), digits.into()],
    )
}

/// `x` rounded away from zero to `digits` decimals.
pub fn round_up(x: impl Into<Expr>, digits: impl Into<Expr>) -> Expr {
    keeps(
        "round_up",
        |x, p| round_whole(x, p[0], away),
        |x, p| round_decimal(x, p[0], away),
        vec![x.into(), digits.into()],
    )
}

/// `x` rounded towards zero to `digits` decimals.
pub fn round_down(x: impl Into<Expr>, digits: impl Into<Expr>) -> Expr {
    keeps(
        "round_down",
        |x, p| round_whole(x, p[0], f64::trunc),
        |x, p| round_decimal(x, p[0], f64::trunc),
        vec![x.into(), digits.into()],
    )
}

/// `x` rounded to the nearest multiple of `multiple`.
pub fn round_to(x: impl Into<Expr>, multiple: impl Into<Expr>) -> Expr {
    keeps(
        "round_to",
        |x, p| {
            let m = p[0];
            let r = sig15(x as f64 / m).round() * m;
            (m != 0.0 && r.abs() < 9.2e18).then_some(r as i64)
        },
        |x, p| sig15(x / p[0]).round() * p[0],
        vec![x.into(), multiple.into()],
    )
}

/// `x` rounded to `figures` significant figures.
pub fn round_sig(x: impl Into<Expr>, figures: impl Into<Expr>) -> Expr {
    keeps(
        "round_sig",
        |x, p| {
            let digits = p[0] - (x.unsigned_abs() as f64).log10().floor() - 1.0;
            match x {
                0 => Some(0),
                _ => round_whole(x, digits, f64::round),
            }
        },
        |x, p| match x == 0.0 || !x.is_finite() {
            true => x,
            false => round_decimal(x, p[0] - x.abs().log10().floor() - 1.0, f64::round),
        },
        vec![x.into(), figures.into()],
    )
}

/// The largest whole value not above `x`.
pub fn floor(x: impl Into<Expr>) -> Expr {
    keeps("floor", same, |x, _| x.floor(), vec![x.into()])
}

/// The smallest whole value not below `x`.
pub fn ceil(x: impl Into<Expr>) -> Expr {
    keeps("ceil", same, |x, _| x.ceil(), vec![x.into()])
}

/// `x` without its decimals (towards zero).
pub fn trunc(x: impl Into<Expr>) -> Expr {
    keeps("trunc", same, |x, _| x.trunc(), vec![x.into()])
}

fn away(x: f64) -> f64 {
    match x.fract() == 0.0 {
        true => x,
        false => x.trunc() + x.signum(),
    }
}

/// `x` to 15 significant digits: drops the error of storing a decimal in
/// binary (267.49999999999997 → 267.5).
fn sig15(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let e = 14 - x.abs().log10().floor() as i32;
    if !(-300..=300).contains(&e) {
        return x;
    }
    let p = 10f64.powi(e);
    (x * p).round() / p
}

/// `x` rounded with `how` at `digits` decimals.
fn round_decimal(x: f64, digits: f64, how: fn(f64) -> f64) -> f64 {
    if !x.is_finite() || !digits.is_finite() {
        return x;
    }
    let digits = digits.trunc().clamp(-308.0, 308.0) as i32;
    let p = 10f64.powi(digits);
    let scaled = x * p;
    if scaled.abs() >= 4.5e15 {
        // Already whole at that precision.
        return x;
    }
    how(sig15(scaled)) / p
}

/// A whole `x` rounded with `how` at `digits` decimals: unchanged unless
/// `digits` is negative (tens, hundreds…).
fn round_whole(x: i64, digits: f64, how: fn(f64) -> f64) -> Option<i64> {
    if digits >= 0.0 || digits.is_nan() {
        return Some(x);
    }
    let step = 10i128.checked_pow((-digits).min(38.0) as u32)?;
    let (q, r) = (x as i128 / step, x as i128 % step);
    let fraction = r as f64 / step as f64;
    let q = q + how(fraction) as i128;
    i64::try_from(q * step).ok()
}

// Sign and size.

/// The absolute value.
pub fn abs(x: impl Into<Expr>) -> Expr {
    keeps(
        "abs",
        |x, _| x.checked_abs(),
        |x, _| x.abs(),
        vec![x.into()],
    )
}

/// −1, 0 or 1 by the sign of `x` (NaN for NaN).
pub fn sign(x: impl Into<Expr>) -> Expr {
    keeps(
        "sign",
        |x, _| Some(x.signum()),
        |x, _| match x {
            x if x.is_nan() || x == 0.0 => x,
            x => x.signum(),
        },
        vec![x.into()],
    )
}

/// `x` kept between `low` and `high`.
pub fn clip(x: impl Into<Expr>, low: impl Into<Expr>, high: impl Into<Expr>) -> Expr {
    keeps(
        "clip",
        |x, p| {
            let v = (x as f64).clamp(p[0].min(p[1]), p[1].max(p[0]));
            Some(match v == x as f64 {
                true => x,
                false => v as i64,
            })
        },
        |x, p| x.max(p[0]).min(p[1]),
        vec![x.into(), low.into(), high.into()],
    )
}

// Special values.

/// True where `x` is NaN.
pub fn is_nan(x: impl Into<Expr>) -> Expr {
    call(
        Test {
            name: "is_nan",
            decimal: f64::is_nan,
            whole: false,
        },
        vec![x.into()],
    )
}

/// True where `x` is a number, not NaN or infinite.
pub fn is_finite(x: impl Into<Expr>) -> Expr {
    call(
        Test {
            name: "is_finite",
            decimal: f64::is_finite,
            whole: true,
        },
        vec![x.into()],
    )
}

/// True where `x` is infinite.
pub fn is_infinite(x: impl Into<Expr>) -> Expr {
    call(
        Test {
            name: "is_infinite",
            decimal: f64::is_infinite,
            whole: false,
        },
        vec![x.into()],
    )
}

// Whole numbers.

/// The greatest common divisor (0 for two zeros).
pub fn gcd(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    whole2("gcd", gcd_whole, a, b)
}

/// The least common multiple (null if too large).
pub fn lcm(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    whole2(
        "lcm",
        |a, b| match gcd_whole(a, b)? {
            0 => Some(0),
            g => (a / g).checked_mul(b)?.checked_abs(),
        },
        a,
        b,
    )
}

fn gcd_whole(a: i64, b: i64) -> Option<i64> {
    let (mut a, mut b) = (a.unsigned_abs(), b.unsigned_abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    i64::try_from(a).ok()
}

/// Bits set in both.
pub fn bit_and(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    whole2("bit_and", |a, b| Some(a & b), a, b)
}

/// Bits set in either.
pub fn bit_or(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    whole2("bit_or", |a, b| Some(a | b), a, b)
}

/// Bits set in one only.
pub fn bit_xor(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    whole2("bit_xor", |a, b| Some(a ^ b), a, b)
}

/// Every bit flipped (`bit_not(5)` = −6).
pub fn bit_not(x: impl Into<Expr>) -> Expr {
    call(
        Whole {
            name: "bit_not",
            f: |a, _| Some(!a),
        },
        vec![x.into()],
    )
}

/// The bits of `x` moved `n` places left (null past 63).
pub fn shift_left(x: impl Into<Expr>, n: impl Into<Expr>) -> Expr {
    whole2(
        "shift_left",
        |x, n| x.checked_shl(u32::try_from(n).ok()?),
        x,
        n,
    )
}

/// The bits of `x` moved `n` places right, keeping the sign.
pub fn shift_right(x: impl Into<Expr>, n: impl Into<Expr>) -> Expr {
    whole2(
        "shift_right",
        |x, n| x.checked_shr(u32::try_from(n).ok()?),
        x,
        n,
    )
}
