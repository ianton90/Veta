//! Statistical functions (decisions 80, 81, 90): across the values of a
//! row, over a whole column, running and ranking, distributions, special
//! functions and counting.
//!
//! ```no_run
//! # use veta_core::expr::{col, stats};
//! // Across values: of several columns, or of a list column's items.
//! let average = stats::mean([col("q1"), col("q2"), col("q3")]);
//! let spread = stats::std(col("scores"), true);
//! // Over the whole column: methods.
//! let share = col("sales") / col("sales").sum();
//! // Running and ranking.
//! let to_date = stats::cum_sum(col("sales"));
//! let place = stats::rank(col("time"));
//! // Distributions.
//! let p = stats::cdf(col("x"), stats::normal(0.0, 1.0));
//! ```
//!
//! Nulls are left out (a row or window with no values gives null); NaN
//! takes part as IEEE 754 says. `sample: bool` chooses the sample (n − 1)
//! or population (n) formula (decision 75). Whole numbers stay whole in
//! `min`, `max`, `sum`, `product` and the running and rolling versions
//! (null on overflow); other results are decimals.

mod across;
mod dist;
mod running;
mod total;
mod windows;

use super::Expr;
use super::math::{real1, real2, whole2};
use crate::stats::Stat;

use across::{Across, Of};
pub(in crate::expr) use across::{all_whole, list_parts};
use running::{Cum, Diff, Rank, Ranking, Rolling};
use total::{Pair, Total};

pub use dist::{
    Dist, beta_dist, binomial, cdf, chi_squared, exponential, fisher_f, gamma_dist, hypergeometric,
    inv_cdf, lognormal, negative_binomial, normal, pdf, poisson, rand, student_t, uniform, weibull,
};

/// Values a statistic is taken across in each row: several expressions
/// (`[col("a"), col("b")]`), or one expression, whose list items are used
/// when it is a list column.
pub trait Values {
    /// The expressions.
    fn exprs(self) -> Vec<Expr>;
}

impl Values for Expr {
    fn exprs(self) -> Vec<Expr> {
        vec![self]
    }
}

impl<T: Into<Expr>, const N: usize> Values for [T; N] {
    fn exprs(self) -> Vec<Expr> {
        self.into_iter().map(Into::into).collect()
    }
}

impl<T: Into<Expr>> Values for Vec<T> {
    fn exprs(self) -> Vec<Expr> {
        self.into_iter().map(Into::into).collect()
    }
}

fn across(of: Of, values: impl Values) -> Expr {
    Expr::call(Across { of }, values.exprs())
}

// Across values, in each row.

/// The smallest of the values.
pub fn min(values: impl Values) -> Expr {
    across(Of::Min, values)
}

/// The largest of the values.
pub fn max(values: impl Values) -> Expr {
    across(Of::Max, values)
}

/// The sum of the values.
pub fn sum(values: impl Values) -> Expr {
    across(Of::Sum, values)
}

/// The product of the values.
pub fn product(values: impl Values) -> Expr {
    across(Of::Product, values)
}

/// The mean of the values.
pub fn mean(values: impl Values) -> Expr {
    across(Of::Mean, values)
}

/// The median of the values.
pub fn median(values: impl Values) -> Expr {
    across(Of::Median, values)
}

/// The standard deviation of the values.
pub fn std(values: impl Values, sample: bool) -> Expr {
    across(Of::Std(sample), values)
}

/// The variance of the values.
pub fn var(values: impl Values, sample: bool) -> Expr {
    across(Of::Var(sample), values)
}

/// The skewness of the values (bias-corrected for a sample, as pandas).
pub fn skew(values: impl Values, sample: bool) -> Expr {
    across(Of::Skew(sample), values)
}

/// The excess kurtosis of the values (bias-corrected for a sample).
pub fn kurtosis(values: impl Values, sample: bool) -> Expr {
    across(Of::Kurtosis(sample), values)
}

/// How many of the values aren't null.
pub fn count(values: impl Values) -> Expr {
    across(Of::Count, values)
}

// Over a whole column.

impl Expr {
    fn total(self, stat: Stat) -> Expr {
        Expr::call(Total { stat }, vec![self])
    }

    /// The sum of the whole column (0 when it has no values).
    pub fn sum(self) -> Expr {
        self.total(Stat::Sum)
    }

    /// The mean of the whole column.
    pub fn mean(self) -> Expr {
        self.total(Stat::Mean)
    }

    /// The median of the whole column.
    pub fn median(self) -> Expr {
        self.total(Stat::Median)
    }

    /// The smallest value of the whole column, of its type.
    pub fn min(self) -> Expr {
        self.total(Stat::Min)
    }

    /// The largest value of the whole column, of its type.
    pub fn max(self) -> Expr {
        self.total(Stat::Max)
    }

    /// The standard deviation of the whole column.
    pub fn std(self, sample: bool) -> Expr {
        self.total(Stat::Std(sample))
    }

    /// The variance of the whole column.
    pub fn var(self, sample: bool) -> Expr {
        self.total(Stat::Var(sample))
    }

    /// The skewness of the whole column.
    pub fn skew(self, sample: bool) -> Expr {
        self.total(Stat::Skew(sample))
    }

    /// The excess kurtosis of the whole column.
    pub fn kurtosis(self, sample: bool) -> Expr {
        self.total(Stat::Kurtosis(sample))
    }

    /// The `q` quantile (0 to 1) of the whole column, interpolating
    /// linearly.
    pub fn quantile(self, q: f64) -> Expr {
        self.total(Stat::Quantile(q))
    }

    /// How many values of the whole column aren't null.
    pub fn count(self) -> Expr {
        self.total(Stat::CountValues)
    }

    /// How many distinct values the whole column has, null left out.
    pub fn n_unique(self) -> Expr {
        self.total(Stat::NUnique)
    }
}

/// The correlation (Pearson) of `a` and `b` over the rows where both have
/// a value.
pub fn corr(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    Expr::call(
        Pair {
            corr: true,
            sample: false,
        },
        vec![a.into(), b.into()],
    )
}

/// The covariance of `a` and `b` over the rows where both have a value.
pub fn cov(a: impl Into<Expr>, b: impl Into<Expr>, sample: bool) -> Expr {
    Expr::call(
        Pair {
            corr: false,
            sample,
        },
        vec![a.into(), b.into()],
    )
}

// Running and ranking.

/// The sum of the values so far (nulls stay null).
pub fn cum_sum(x: impl Into<Expr>) -> Expr {
    Expr::call(Cum { of: Of::Sum }, vec![x.into()])
}

/// The product of the values so far.
pub fn cum_prod(x: impl Into<Expr>) -> Expr {
    Expr::call(Cum { of: Of::Product }, vec![x.into()])
}

/// The smallest value so far.
pub fn cum_min(x: impl Into<Expr>) -> Expr {
    Expr::call(Cum { of: Of::Min }, vec![x.into()])
}

/// The largest value so far.
pub fn cum_max(x: impl Into<Expr>) -> Expr {
    Expr::call(Cum { of: Of::Max }, vec![x.into()])
}

/// How many values so far aren't null.
pub fn cum_count(x: impl Into<Expr>) -> Expr {
    Expr::call(Cum { of: Of::Count }, vec![x.into()])
}

/// The value minus the one `n` rows before (after, when negative); null
/// for the first `n` rows.
pub fn diff(x: impl Into<Expr>, n: i64) -> Expr {
    Expr::call(Diff { n, pct: false }, vec![x.into()])
}

/// The change from the value `n` rows before, as a fraction (0.1 is 10%).
pub fn pct_change(x: impl Into<Expr>, n: i64) -> Expr {
    Expr::call(Diff { n, pct: true }, vec![x.into()])
}

/// The place of the value, smallest first, from 1; equal values share the
/// lowest place (1, 2, 2, 4), as Excel's `RANK.EQ` ascending and SQL's
/// `RANK`. Nulls get none.
pub fn rank(x: impl Into<Expr>) -> Expr {
    Expr::call(Rank(Ranking::Min), vec![x.into()])
}

/// `(rank − 1) / (values − 1)`: 0 for the smallest, 1 for the largest, as
/// SQL's `PERCENT_RANK`.
pub fn percent_rank(x: impl Into<Expr>) -> Expr {
    Expr::call(Rank(Ranking::Percent), vec![x.into()])
}

/// The place of the value, smallest first, from 1; equal values share the
/// average of their places (1, 2.5, 2.5, 4), as Excel's `RANK.AVG`
/// ascending. Nulls get none.
pub(in crate::expr) fn average_rank(x: impl Into<Expr>) -> Expr {
    Expr::call(Rank(Ranking::Average), vec![x.into()])
}

fn rolling(of: Of, x: impl Into<Expr>, window: usize) -> Expr {
    Expr::call(Rolling { window, of }, vec![x.into()])
}

/// The mean of the last `window` rows (this one included); null until
/// there are `window` rows.
pub fn rolling_mean(x: impl Into<Expr>, window: usize) -> Expr {
    rolling(Of::Mean, x, window)
}

/// The sum of the last `window` rows.
pub fn rolling_sum(x: impl Into<Expr>, window: usize) -> Expr {
    rolling(Of::Sum, x, window)
}

/// The smallest of the last `window` rows.
pub fn rolling_min(x: impl Into<Expr>, window: usize) -> Expr {
    rolling(Of::Min, x, window)
}

/// The largest of the last `window` rows.
pub fn rolling_max(x: impl Into<Expr>, window: usize) -> Expr {
    rolling(Of::Max, x, window)
}

/// The standard deviation of the last `window` rows.
pub fn rolling_std(x: impl Into<Expr>, window: usize, sample: bool) -> Expr {
    rolling(Of::Std(sample), x, window)
}

/// The median of the last `window` rows.
pub fn rolling_median(x: impl Into<Expr>, window: usize) -> Expr {
    rolling(Of::Median, x, window)
}

// Special functions.

/// The gamma function, Γ(x) ((x − 1)! for whole x).
pub fn gamma(x: impl Into<Expr>) -> Expr {
    real1("gamma", statrs::function::gamma::gamma, x)
}

/// ln Γ(x).
pub fn ln_gamma(x: impl Into<Expr>) -> Expr {
    real1("ln_gamma", statrs::function::gamma::ln_gamma, x)
}

/// The beta function, B(a, b), for a, b > 0.
pub fn beta(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    real2(
        "beta",
        |a, b| statrs::function::beta::checked_beta(a, b).unwrap_or(f64::NAN),
        a,
        b,
    )
}

/// ln B(a, b).
pub fn ln_beta(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    real2(
        "ln_beta",
        |a, b| statrs::function::beta::checked_ln_beta(a, b).unwrap_or(f64::NAN),
        a,
        b,
    )
}

/// The error function.
pub fn erf(x: impl Into<Expr>) -> Expr {
    real1("erf", statrs::function::erf::erf, x)
}

/// The complementary error function, 1 − erf(x).
pub fn erfc(x: impl Into<Expr>) -> Expr {
    real1("erfc", statrs::function::erf::erfc, x)
}

// Counting: whole numbers, null when negative or too large.

/// n! (null above 20!, the largest whole number).
pub fn factorial(n: impl Into<Expr>) -> Expr {
    let n = n.into();
    whole2("factorial", |n, _| permutations_of(n, n), n.clone(), n)
}

/// Ways to choose `k` of `n` things, order aside (0 when k > n).
pub fn combinations(n: impl Into<Expr>, k: impl Into<Expr>) -> Expr {
    whole2("combinations", combinations_of, n, k)
}

/// Ways to choose `k` of `n` things in order (0 when k > n).
pub fn permutations(n: impl Into<Expr>, k: impl Into<Expr>) -> Expr {
    whole2("permutations", permutations_of, n, k)
}

fn combinations_of(n: i64, k: i64) -> Option<i64> {
    if n < 0 || k < 0 {
        return None;
    }
    if k > n {
        return Some(0);
    }
    let k = k.min(n - k) as u128;
    let n = n as u128;
    let mut ways: u128 = 1;
    for i in 0..k {
        // Exact at every step: ways is C(n, i + 1) afterwards.
        ways = ways * (n - i) / (i + 1);
        if ways > i64::MAX as u128 {
            return None;
        }
    }
    Some(ways as i64)
}

fn permutations_of(n: i64, k: i64) -> Option<i64> {
    if n < 0 || k < 0 {
        return None;
    }
    if k > n {
        return Some(0);
    }
    (n - k + 1..=n).try_fold(1i64, |ways, f| ways.checked_mul(f))
}
