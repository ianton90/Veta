//! Normalisation (decision 80): rescaling a column by its own statistics
//! (`zscore`, `min_max`, `robust`…), a row of values to unit length
//! (`unit`), power transforms (`box_cox`, `yeo_johnson`), and ranks made
//! normal (`rank_normal`).
//!
//! ```no_run
//! # use veta_core::expr::{col, norm};
//! let z = norm::zscore(col("score"), true);
//! let scaled = norm::min_max(col("price"), 0.0, 1.0);
//! let direction = norm::unit([col("x"), col("y"), col("z")], norm::Length::L2);
//! ```
//!
//! The column statistics are of the whole column (nulls left out), so a
//! filter before changes them. A constant column has no spread: dividing
//! by zero gives NaN, or stops the step under
//! [`Invalid::Fail`](super::Invalid::Fail).

use std::sync::Arc;

use arrow::array::{Array, ArrayRef, Float64Array, Float64Builder, ListBuilder};
use arrow::datatypes::{DataType, Field};

use super::math::{abs, real2};
use super::stats::{self, Values, inv_cdf, normal};
use super::types::decimals;
use super::{Eval, Expr, Function};
use crate::error::Result;

/// `(x − mean) / std`.
pub fn zscore(x: impl Into<Expr>, sample: bool) -> Expr {
    let x = x.into();
    (x.clone() - x.clone().mean()) / x.std(sample)
}

/// `x` rescaled so its smallest value is `low` and its largest `high`.
pub fn min_max(x: impl Into<Expr>, low: f64, high: f64) -> Expr {
    let x = x.into();
    let (min, max) = (x.clone().min(), x.clone().max());
    low + (x - min.clone()) * (high - low) / (max - min)
}

/// `(x − mean) / (max − min)`: centred on 0, spanning at most 1.
pub fn mean(x: impl Into<Expr>) -> Expr {
    let x = x.into();
    (x.clone() - x.clone().mean()) / (x.clone().max() - x.min())
}

/// `x / max |x|`: from −1 to 1, keeping 0 and signs.
pub fn max_abs(x: impl Into<Expr>) -> Expr {
    let x = x.into();
    x.clone() / abs(x).max()
}

/// The spread [`robust`] divides by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spread {
    /// The interquartile range: the 0.75 quantile minus the 0.25 one.
    Iqr,
    /// The median absolute deviation: the median of |x − median|.
    Mad,
}

/// `(x − median) / spread`: robust scaling, little moved by outliers.
pub fn robust(x: impl Into<Expr>, spread: Spread) -> Expr {
    let x = x.into();
    let median = x.clone().median();
    let by = match spread {
        Spread::Iqr => x.clone().quantile(0.75) - x.clone().quantile(0.25),
        Spread::Mad => abs(x.clone() - median.clone()).median(),
    };
    (x - median) / by
}

/// How [`unit`] measures a row's length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Length {
    /// The sum of absolute values (the result's add up to 1 in size).
    L1,
    /// The square root of the sum of squares (Euclidean).
    L2,
    /// The largest absolute value.
    Max,
}

/// The values divided by their length, as a list of decimals: of several
/// expressions (`[col("x"), col("y")]`), or of a list column's items.
/// Nulls stay null and don't count.
pub fn unit(values: impl Values, length: Length) -> Expr {
    Expr::call(Unit { length }, values.exprs())
}

/// `(x^λ − 1) / λ` (ln x for λ = 0), for x > 0; NaN otherwise.
pub fn box_cox(x: impl Into<Expr>, lambda: impl Into<Expr>) -> Expr {
    real2("box_cox", box_cox_of, x, lambda)
}

/// The Yeo-Johnson transform: Box-Cox extended to zero and negative
/// values.
pub fn yeo_johnson(x: impl Into<Expr>, lambda: impl Into<Expr>) -> Expr {
    real2("yeo_johnson", yeo_johnson_of, x, lambda)
}

/// The rank-based inverse normal transform ("normal scores" in SPSS, SAS
/// and Minitab): each value replaced by where its rank falls on the
/// standard normal curve, Blom's `(rank − 3/8) / (n + 1/4)` quantile. Any
/// column comes out normal, in the same order; equal values share the
/// average of their ranks.
pub fn rank_normal(x: impl Into<Expr>) -> Expr {
    let x = x.into();
    let at = (stats::average_rank(x.clone()) - 0.375) / (x.count() + 0.25);
    inv_cdf(at, normal(0.0, 1.0))
}

fn box_cox_of(x: f64, lambda: f64) -> f64 {
    if x <= 0.0 {
        return f64::NAN;
    }
    match lambda == 0.0 {
        true => x.ln(),
        false => (x.powf(lambda) - 1.0) / lambda,
    }
}

fn yeo_johnson_of(x: f64, lambda: f64) -> f64 {
    match x >= 0.0 {
        true if lambda == 0.0 => x.ln_1p(),
        true => ((x + 1.0).powf(lambda) - 1.0) / lambda,
        false if lambda == 2.0 => -(-x).ln_1p(),
        false => -((1.0 - x).powf(2.0 - lambda) - 1.0) / (2.0 - lambda),
    }
}

/// A row of values divided by its length.
#[derive(Debug)]
struct Unit {
    length: Length,
}

impl Function for Unit {
    fn formula(&self, args: &[String]) -> Option<String> {
        let length = match self.length {
            Length::L1 => "\"l1\"",
            Length::L2 => "\"l2\"",
            Length::Max => "\"max\"",
        };
        let mut all = args.to_vec();
        all.push(length.into());
        Some(super::formula::call("unit", &all))
    }

    fn name(&self) -> &str {
        "unit"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        stats::all_whole("unit", args)?;
        Ok(list_of_decimals())
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let mut out = ListBuilder::new(Float64Builder::new()).with_field(Field::new(
            "item",
            DataType::Float64,
            true,
        ));
        let mut row: Vec<Option<f64>> = Vec::new();
        let list = match args {
            [one] => stats::list_parts(one).map(|(o, items)| (one, o, items)),
            _ => None,
        };
        let columns = match &list {
            Some((_, _, items)) => vec![decimals(items)?],
            None => args.iter().map(decimals).collect::<Result<Vec<_>>>()?,
        };
        for i in 0..at.rows {
            row.clear();
            match &list {
                Some((array, offsets, _)) => {
                    if array.is_null(i) {
                        out.append_null();
                        continue;
                    }
                    let items: &Float64Array = &columns[0];
                    row.extend(
                        (offsets[i]..offsets[i + 1])
                            .map(|j| items.is_valid(j).then(|| items.value(j))),
                    );
                }
                None => row.extend(columns.iter().map(|c| c.is_valid(i).then(|| c.value(i)))),
            }
            let values = row.iter().flatten();
            let length = match self.length {
                Length::L1 => values.map(|v| v.abs()).sum::<f64>(),
                Length::L2 => values.map(|v| v * v).sum::<f64>().sqrt(),
                Length::Max => values.map(|v| v.abs()).fold(0.0, f64::max),
            };
            out.values()
                .extend(row.iter().map(|v| v.map(|v| v / length)));
            out.append(true);
        }
        Ok(Arc::new(out.finish()))
    }
}

fn list_of_decimals() -> DataType {
    DataType::List(Arc::new(Field::new("item", DataType::Float64, true)))
}
