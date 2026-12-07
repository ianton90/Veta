//! The functions a formula can call: each name (with its module, which a
//! formula may write in front: `norm.mean`), how to call it, and the
//! expression it builds. Names are the Rust ones (decision 95); a name
//! some modules share picks by its arguments: `mean([x])` is the column's
//! mean, `mean([a], [b])` the mean across them in each row, `mean([list])`
//! of each list's items.

use super::lower::{Args, Lowered};
use arrow::datatypes::DataType;

use crate::Order;
use crate::error::Result;
use crate::expr::date::{Unit, WeekStart};
use crate::expr::norm::{Length, Spread};
use crate::expr::stats::{self, Dist};
use crate::expr::{Expr, all, any, date, list, math, norm, structs, text, when};

/// A function a formula can call.
pub(super) struct Function {
    pub(super) module: &'static str,
    pub(super) name: &'static str,
    /// How to call it, for errors and help.
    pub(super) usage: &'static str,
    pub(super) build: fn(&mut Args) -> Result<Lowered>,
}

/// The function called `name` (any case), or `module.name`.
pub(super) fn find(name: &str) -> Option<&'static Function> {
    let name = name.to_ascii_lowercase();
    let (module, name) = match name.split_once('.') {
        Some((module, name)) => (Some(module.to_owned()), name.to_owned()),
        None => (None, name),
    };
    FUNCTIONS
        .iter()
        .find(|f| f.name == name && module.as_deref().is_none_or(|m| m == f.module))
}

/// Every function, for help and suggestions: module, name and usage.
pub fn functions() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    FUNCTIONS.iter().map(|f| (f.module, f.name, f.usage))
}

fn ok(e: Expr) -> Result<Lowered> {
    Ok(Lowered::Expr(e))
}

/// One argument, to `f`.
fn one(a: &mut Args, f: fn(Expr) -> Expr) -> Result<Lowered> {
    a.count(1, 1)?;
    ok(f(a.expr(0)?))
}

/// Two arguments, to `f`.
fn two(a: &mut Args, f: fn(Expr, Expr) -> Expr) -> Result<Lowered> {
    a.count(2, 2)?;
    ok(f(a.expr(0)?, a.expr(1)?))
}

/// Three arguments, to `f`.
fn three(a: &mut Args, f: fn(Expr, Expr, Expr) -> Expr) -> Result<Lowered> {
    a.count(3, 3)?;
    ok(f(a.expr(0)?, a.expr(1)?, a.expr(2)?))
}

/// The argument after the values, when written `TRUE`/`FALSE`: whether the
/// values are a sample (`TRUE` when left out, as Excel's `STDEV` and
/// pandas).
fn sample(a: &Args) -> (usize, bool) {
    match a.len() > 1 && a.is_bool(a.len() - 1) {
        true => (a.len() - 1, a.bool(a.len() - 1).unwrap_or(true)),
        false => (a.len(), true),
    }
}

/// A statistic: of the column (`mean([x])`), across values in each row
/// (`mean([a], [b])`) or of each list's items (`mean([list])`).
fn statistic(
    a: &mut Args,
    column: Option<fn(Expr, bool) -> Expr>,
    across: fn(Vec<Expr>, bool) -> Expr,
) -> Result<Lowered> {
    let (values, sample) = sample(a);
    if values == 0 {
        return Err(a.usage());
    }
    let exprs: Vec<Expr> = (0..values).map(|i| a.expr(i)).collect::<Result<_>>()?;
    match (values, column) {
        (1, Some(column)) if !a.is_list(0) => ok(column(a.expr(0)?, sample)),
        _ => ok(across(exprs, sample)),
    }
}

fn unit(a: &Args, i: usize) -> Result<Unit> {
    a.option(
        i,
        &[
            ("year", Unit::Year),
            ("quarter", Unit::Quarter),
            ("month", Unit::Month),
            ("week", Unit::Week),
            ("day", Unit::Day),
            ("hour", Unit::Hour),
            ("minute", Unit::Minute),
            ("second", Unit::Second),
        ],
    )
}

fn week_start(a: &Args, i: usize) -> Result<WeekStart> {
    match a.len() > i {
        true => a.option(
            i,
            &[("monday", WeekStart::Monday), ("sunday", WeekStart::Sunday)],
        ),
        false => Ok(WeekStart::Monday),
    }
}

/// A distribution of two numbers.
fn dist2(a: &mut Args, f: fn(f64, f64) -> Dist) -> Result<Lowered> {
    a.count(2, 2)?;
    Ok(Lowered::Dist(f(a.number(0)?, a.number(1)?)))
}

/// A distribution of one number.
fn dist1(a: &mut Args, f: fn(f64) -> Dist) -> Result<Lowered> {
    a.count(1, 1)?;
    Ok(Lowered::Dist(f(a.number(0)?)))
}

/// `x` and a distribution, to `f`.
fn prob(a: &mut Args, f: fn(Expr, Dist) -> Expr) -> Result<Lowered> {
    a.count(2, 2)?;
    ok(f(a.expr(0)?, a.dist(1)?))
}

/// A rolling statistic of `x` over `window` rows.
fn rolling(a: &mut Args, f: fn(Expr, usize) -> Expr) -> Result<Lowered> {
    a.count(2, 2)?;
    let window = usize::try_from(a.count_of(1)?).map_err(|_| a.usage())?;
    ok(f(a.expr(0)?, window))
}

/// A pattern (written as text) on `x`.
fn pattern(a: &Args, i: usize) -> Result<String> {
    a.text(i)
}

macro_rules! f {
    ($module:literal, $name:literal, $usage:literal, $build:expr) => {
        Function {
            module: $module,
            name: $name,
            usage: $usage,
            build: $build,
        }
    };
}

static FUNCTIONS: &[Function] = &[
    // Conditions and nulls.
    f!("", "if", "if(condition, value, otherwise)", |a| {
        a.count(2, 3)?;
        let chain = when(a.expr(0)?, a.expr(1)?);
        ok(match a.len() {
            3 => chain.otherwise(a.expr(2)?),
            _ => chain.into(),
        })
    }),
    f!(
        "",
        "ifs",
        "ifs(condition, value, condition, value, …)",
        |a| {
            if a.len() < 2 {
                return Err(a.usage());
            }
            let mut chain = when(a.expr(0)?, a.expr(1)?);
            let mut i = 2;
            while i + 1 < a.len() {
                chain = chain.when(a.expr(i)?, a.expr(i + 1)?);
                i += 2;
            }
            ok(match i < a.len() {
                true => chain.otherwise(a.expr(i)?),
                false => chain.into(),
            })
        }
    ),
    f!("", "and", "and(condition, …)", |a| ok(all(a.exprs(0)?))),
    f!("", "or", "or(condition, …)", |a| ok(any(a.exprs(0)?))),
    f!("", "not", "not(condition)", |a| one(a, |x| !x)),
    f!("", "is_null", "is_null(x)", |a| one(a, Expr::is_null)),
    f!("", "fill_null", "fill_null(x, value)", |a| two(
        a,
        Expr::fill_null
    )),
    f!("", "fill_nan", "fill_nan(x, value)", |a| two(
        a,
        Expr::fill_nan
    )),
    f!("", "between", "between(x, low, high)", |a| three(
        a,
        Expr::between
    )),
    f!("", "is_in", "is_in(x, value, …)", |a| {
        if a.len() < 2 {
            return Err(a.usage());
        }
        let values = (1..a.len())
            .map(|i| match a.args[i].value {
                Lowered::Expr(ref e) => e.value().ok_or_else(|| a.usage()),
                Lowered::Dist(_) => Err(a.usage()),
            })
            .collect::<Result<Vec<_>>>()?;
        ok(a.expr(0)?.one_of_values(values))
    }),
    f!("", "cast", "cast(x, \"int64\")", |a| {
        a.count(2, 2)?;
        let to = crate::display::parse_type_name(&a.text(1)?).ok_or_else(|| a.usage())?;
        ok(a.expr(0)?.cast(to))
    }),
    // Maths.
    f!("math", "pow", "pow(x, y)", |a| two(a, math::pow)),
    f!("math", "root", "root(x, n)", |a| two(a, math::root)),
    f!("math", "sqrt", "sqrt(x)", |a| one(a, math::sqrt)),
    f!("math", "cbrt", "cbrt(x)", |a| one(a, math::cbrt)),
    f!("math", "exp", "exp(x)", |a| one(a, math::exp)),
    f!("math", "ln", "ln(x)", |a| one(a, math::ln)),
    f!("math", "log", "log(x, base)", |a| {
        a.count(1, 2)?;
        ok(match a.len() {
            1 => math::log10(a.expr(0)?),
            _ => math::log(a.expr(0)?, a.expr(1)?),
        })
    }),
    f!("math", "log10", "log10(x)", |a| one(a, math::log10)),
    f!("math", "log2", "log2(x)", |a| one(a, math::log2)),
    f!("math", "log1p", "log1p(x)", |a| one(a, math::log1p)),
    f!("math", "expm1", "expm1(x)", |a| one(a, math::expm1)),
    f!("math", "sin", "sin(x)", |a| one(a, math::sin)),
    f!("math", "cos", "cos(x)", |a| one(a, math::cos)),
    f!("math", "tan", "tan(x)", |a| one(a, math::tan)),
    f!("math", "cot", "cot(x)", |a| one(a, math::cot)),
    f!("math", "sec", "sec(x)", |a| one(a, math::sec)),
    f!("math", "csc", "csc(x)", |a| one(a, math::csc)),
    f!("math", "asin", "asin(x)", |a| one(a, math::asin)),
    f!("math", "acos", "acos(x)", |a| one(a, math::acos)),
    f!("math", "atan", "atan(x)", |a| one(a, math::atan)),
    f!("math", "acot", "acot(x)", |a| one(a, math::acot)),
    f!("math", "asec", "asec(x)", |a| one(a, math::asec)),
    f!("math", "acsc", "acsc(x)", |a| one(a, math::acsc)),
    f!("math", "sinh", "sinh(x)", |a| one(a, math::sinh)),
    f!("math", "cosh", "cosh(x)", |a| one(a, math::cosh)),
    f!("math", "tanh", "tanh(x)", |a| one(a, math::tanh)),
    f!("math", "coth", "coth(x)", |a| one(a, math::coth)),
    f!("math", "sech", "sech(x)", |a| one(a, math::sech)),
    f!("math", "csch", "csch(x)", |a| one(a, math::csch)),
    f!("math", "asinh", "asinh(x)", |a| one(a, math::asinh)),
    f!("math", "acosh", "acosh(x)", |a| one(a, math::acosh)),
    f!("math", "atanh", "atanh(x)", |a| one(a, math::atanh)),
    f!("math", "acoth", "acoth(x)", |a| one(a, math::acoth)),
    f!("math", "asech", "asech(x)", |a| one(a, math::asech)),
    f!("math", "acsch", "acsch(x)", |a| one(a, math::acsch)),
    f!("math", "atan2", "atan2(y, x)", |a| two(a, math::atan2)),
    f!("", "row", "row()", |a| {
        a.count(0, 0)?;
        ok(math::row())
    }),
    f!("math", "pi", "pi()", |a| {
        a.count(0, 0)?;
        ok(math::pi())
    }),
    f!("math", "degrees", "degrees(x)", |a| one(a, math::degrees)),
    f!("math", "radians", "radians(x)", |a| one(a, math::radians)),
    f!("math", "hypot", "hypot(a, b)", |a| two(a, math::hypot)),
    f!("math", "round", "round(x, digits)", |a| {
        a.count(1, 2)?;
        let digits = if a.len() == 2 { a.expr(1)? } else { 0.into() };
        ok(math::round(a.expr(0)?, digits))
    }),
    f!("math", "round_up", "round_up(x, digits)", |a| two(
        a,
        math::round_up
    )),
    f!("math", "round_down", "round_down(x, digits)", |a| {
        two(a, math::round_down)
    }),
    f!("math", "round_to", "round_to(x, multiple)", |a| two(
        a,
        math::round_to
    )),
    f!("math", "round_sig", "round_sig(x, figures)", |a| two(
        a,
        math::round_sig
    )),
    f!("math", "floor", "floor(x)", |a| one(a, math::floor)),
    f!("math", "ceil", "ceil(x)", |a| one(a, math::ceil)),
    f!("math", "trunc", "trunc(x)", |a| one(a, math::trunc)),
    f!("math", "abs", "abs(x)", |a| one(a, math::abs)),
    f!("math", "sign", "sign(x)", |a| one(a, math::sign)),
    f!("math", "clip", "clip(x, low, high)", |a| three(
        a,
        math::clip
    )),
    f!("math", "floor_div", "floor_div(a, b)", |a| two(
        a,
        math::floor_div
    )),
    f!("math", "is_nan", "is_nan(x)", |a| one(a, math::is_nan)),
    f!("math", "is_finite", "is_finite(x)", |a| one(
        a,
        math::is_finite
    )),
    f!("math", "is_infinite", "is_infinite(x)", |a| one(
        a,
        math::is_infinite
    )),
    f!("math", "gcd", "gcd(a, b)", |a| two(a, math::gcd)),
    f!("math", "lcm", "lcm(a, b)", |a| two(a, math::lcm)),
    f!("math", "bit_and", "bit_and(a, b)", |a| two(
        a,
        math::bit_and
    )),
    f!("math", "bit_or", "bit_or(a, b)", |a| two(a, math::bit_or)),
    f!("math", "bit_xor", "bit_xor(a, b)", |a| two(
        a,
        math::bit_xor
    )),
    f!("math", "bit_not", "bit_not(x)", |a| one(a, math::bit_not)),
    f!("math", "shift_left", "shift_left(x, n)", |a| two(
        a,
        math::shift_left
    )),
    f!("math", "shift_right", "shift_right(x, n)", |a| {
        two(a, math::shift_right)
    }),
    // Statistics.
    f!("stats", "min", "min(x) or min(a, b, …)", |a| {
        statistic(a, Some(|x, _| x.min()), |v, _| stats::min(v))
    }),
    f!("stats", "max", "max(x) or max(a, b, …)", |a| {
        statistic(a, Some(|x, _| x.max()), |v, _| stats::max(v))
    }),
    f!("stats", "sum", "sum(x) or sum(a, b, …)", |a| {
        statistic(a, Some(|x, _| x.sum()), |v, _| stats::sum(v))
    }),
    f!("stats", "product", "product(a, b, …)", |a| {
        statistic(a, None, |v, _| stats::product(v))
    }),
    f!("stats", "mean", "mean(x) or mean(a, b, …)", |a| {
        statistic(a, Some(|x, _| x.mean()), |v, _| stats::mean(v))
    }),
    f!("stats", "median", "median(x) or median(a, b, …)", |a| {
        statistic(a, Some(|x, _| x.median()), |v, _| stats::median(v))
    }),
    f!(
        "stats",
        "std",
        "std(x, sample) or std(a, b, …, sample)",
        |a| { statistic(a, Some(Expr::std), stats::std) }
    ),
    f!(
        "stats",
        "var",
        "var(x, sample) or var(a, b, …, sample)",
        |a| { statistic(a, Some(Expr::var), stats::var) }
    ),
    f!(
        "stats",
        "skew",
        "skew(x, sample) or skew(a, b, …, sample)",
        |a| { statistic(a, Some(Expr::skew), stats::skew) }
    ),
    f!(
        "stats",
        "kurtosis",
        "kurtosis(x, sample) or kurtosis(a, b, …, sample)",
        |a| statistic(a, Some(Expr::kurtosis), stats::kurtosis)
    ),
    f!("stats", "count", "count(x) or count(a, b, …)", |a| {
        statistic(a, Some(|x, _| x.count()), |v, _| stats::count(v))
    }),
    f!("stats", "n_unique", "n_unique(x)", |a| one(
        a,
        Expr::n_unique
    )),
    f!("stats", "quantile", "quantile(x, q)", |a| {
        a.count(2, 2)?;
        ok(a.expr(0)?.quantile(a.number(1)?))
    }),
    f!("stats", "corr", "corr(a, b)", |a| two(a, stats::corr)),
    f!("stats", "cov", "cov(a, b, sample)", |a| {
        a.count(2, 3)?;
        let sample = if a.len() == 3 { a.bool(2)? } else { true };
        ok(stats::cov(a.expr(0)?, a.expr(1)?, sample))
    }),
    f!("stats", "cum_sum", "cum_sum(x)", |a| one(a, stats::cum_sum)),
    f!("stats", "cum_prod", "cum_prod(x)", |a| one(
        a,
        stats::cum_prod
    )),
    f!("stats", "cum_min", "cum_min(x)", |a| one(a, stats::cum_min)),
    f!("stats", "cum_max", "cum_max(x)", |a| one(a, stats::cum_max)),
    f!("stats", "cum_count", "cum_count(x)", |a| one(
        a,
        stats::cum_count
    )),
    f!(
        "stats",
        "diff",
        "diff(x, n) or diff(start, end, \"day\")",
        |a| {
            a.count(1, 3)?;
            if a.len() == 3 || (a.len() == 2 && a.is_date(0)) {
                let unit = if a.len() == 3 { unit(a, 2)? } else { Unit::Day };
                return ok(date::diff(a.expr(0)?, a.expr(1)?, unit));
            }
            let n = if a.len() == 2 { a.whole(1)? } else { 1 };
            ok(stats::diff(a.expr(0)?, n))
        }
    ),
    f!("stats", "pct_change", "pct_change(x, n)", |a| {
        a.count(1, 2)?;
        let n = if a.len() == 2 { a.whole(1)? } else { 1 };
        ok(stats::pct_change(a.expr(0)?, n))
    }),
    f!("stats", "rank", "rank(x)", |a| one(a, stats::rank)),
    f!("stats", "percent_rank", "percent_rank(x)", |a| {
        one(a, stats::percent_rank)
    }),
    f!("stats", "rolling_mean", "rolling_mean(x, window)", |a| {
        rolling(a, stats::rolling_mean)
    }),
    f!("stats", "rolling_sum", "rolling_sum(x, window)", |a| {
        rolling(a, stats::rolling_sum)
    }),
    f!("stats", "rolling_min", "rolling_min(x, window)", |a| {
        rolling(a, stats::rolling_min)
    }),
    f!("stats", "rolling_max", "rolling_max(x, window)", |a| {
        rolling(a, stats::rolling_max)
    }),
    f!(
        "stats",
        "rolling_median",
        "rolling_median(x, window)",
        |a| { rolling(a, stats::rolling_median) }
    ),
    f!(
        "stats",
        "rolling_std",
        "rolling_std(x, window, sample)",
        |a| {
            a.count(2, 3)?;
            let window = usize::try_from(a.count_of(1)?).map_err(|_| a.usage())?;
            let sample = if a.len() == 3 { a.bool(2)? } else { true };
            ok(stats::rolling_std(a.expr(0)?, window, sample))
        }
    ),
    f!("stats", "gamma", "gamma(x)", |a| one(a, stats::gamma)),
    f!("stats", "ln_gamma", "ln_gamma(x)", |a| one(
        a,
        stats::ln_gamma
    )),
    f!("stats", "beta", "beta(a, b)", |a| two(a, stats::beta)),
    f!("stats", "ln_beta", "ln_beta(a, b)", |a| two(
        a,
        stats::ln_beta
    )),
    f!("stats", "erf", "erf(x)", |a| one(a, stats::erf)),
    f!("stats", "erfc", "erfc(x)", |a| one(a, stats::erfc)),
    f!("stats", "factorial", "factorial(n)", |a| one(
        a,
        stats::factorial
    )),
    f!("stats", "combinations", "combinations(n, k)", |a| {
        two(a, stats::combinations)
    }),
    f!("stats", "permutations", "permutations(n, k)", |a| {
        two(a, stats::permutations)
    }),
    f!("stats", "pdf", "pdf(x, normal(0, 1))", |a| prob(
        a,
        stats::pdf
    )),
    f!("stats", "cdf", "cdf(x, normal(0, 1))", |a| prob(
        a,
        stats::cdf
    )),
    f!("stats", "inv_cdf", "inv_cdf(p, normal(0, 1))", |a| {
        prob(a, stats::inv_cdf)
    }),
    f!("stats", "rand", "rand(normal(0, 1), seed)", |a| {
        a.count(1, 2)?;
        let seed = if a.len() == 2 { a.count_of(1)? } else { 0 };
        ok(stats::rand(a.dist(0)?, seed))
    }),
    // Distributions, for pdf, cdf, inv_cdf and rand.
    f!("stats", "normal", "normal(mean, sd)", |a| dist2(
        a,
        stats::normal
    )),
    f!("stats", "lognormal", "lognormal(mu, sigma)", |a| {
        dist2(a, stats::lognormal)
    }),
    f!("stats", "uniform", "uniform(low, high)", |a| dist2(
        a,
        stats::uniform
    )),
    f!("stats", "exponential", "exponential(rate)", |a| {
        dist1(a, stats::exponential)
    }),
    f!("stats", "gamma_dist", "gamma_dist(shape, scale)", |a| {
        dist2(a, stats::gamma_dist)
    }),
    f!("stats", "beta_dist", "beta_dist(a, b)", |a| dist2(
        a,
        stats::beta_dist
    )),
    f!("stats", "student_t", "student_t(freedom)", |a| {
        dist1(a, stats::student_t)
    }),
    f!("stats", "chi_squared", "chi_squared(freedom)", |a| {
        dist1(a, stats::chi_squared)
    }),
    f!("stats", "fisher_f", "fisher_f(freedom_1, freedom_2)", |a| {
        dist2(a, stats::fisher_f)
    }),
    f!("stats", "weibull", "weibull(shape, scale)", |a| {
        dist2(a, stats::weibull)
    }),
    f!("stats", "binomial", "binomial(trials, p)", |a| {
        a.count(2, 2)?;
        Ok(Lowered::Dist(stats::binomial(a.count_of(0)?, a.number(1)?)))
    }),
    f!("stats", "poisson", "poisson(rate)", |a| dist1(
        a,
        stats::poisson
    )),
    f!(
        "stats",
        "negative_binomial",
        "negative_binomial(successes, p)",
        |a| { dist2(a, stats::negative_binomial) }
    ),
    f!(
        "stats",
        "hypergeometric",
        "hypergeometric(population, successes, draws)",
        |a| {
            a.count(3, 3)?;
            let (n, k, d) = (a.count_of(0)?, a.count_of(1)?, a.count_of(2)?);
            Ok(Lowered::Dist(stats::hypergeometric(n, k, d)))
        }
    ),
    // Normalisation.
    f!("norm", "zscore", "zscore(x, sample)", |a| {
        a.count(1, 2)?;
        let sample = if a.len() == 2 { a.bool(1)? } else { true };
        ok(norm::zscore(a.expr(0)?, sample))
    }),
    f!("norm", "min_max", "min_max(x, low, high)", |a| {
        a.count(1, 3)?;
        let (low, high) = match a.len() {
            3 => (a.number(1)?, a.number(2)?),
            1 => (0.0, 1.0),
            _ => return Err(a.usage()),
        };
        ok(norm::min_max(a.expr(0)?, low, high))
    }),
    f!("norm", "mean", "norm.mean(x)", |a| one(a, norm::mean)),
    f!("norm", "max_abs", "max_abs(x)", |a| one(a, norm::max_abs)),
    f!("norm", "robust", "robust(x, \"iqr\" or \"mad\")", |a| {
        a.count(1, 2)?;
        let spread = match a.len() {
            2 => a.option(1, &[("iqr", Spread::Iqr), ("mad", Spread::Mad)])?,
            _ => Spread::Iqr,
        };
        ok(norm::robust(a.expr(0)?, spread))
    }),
    f!(
        "norm",
        "unit",
        "unit(a, b, …, \"l1\", \"l2\" or \"max\")",
        |a| {
            let (values, length) = match a.len() > 1 && a.is_text(a.len() - 1) {
                true => {
                    let options = [("l1", Length::L1), ("l2", Length::L2), ("max", Length::Max)];
                    (a.len() - 1, a.option(a.len() - 1, &options)?)
                }
                false => (a.len(), Length::L2),
            };
            if values == 0 {
                return Err(a.usage());
            }
            let exprs = (0..values).map(|i| a.expr(i)).collect::<Result<Vec<_>>>()?;
            ok(norm::unit(exprs, length))
        }
    ),
    f!("norm", "box_cox", "box_cox(x, lambda)", |a| two(
        a,
        norm::box_cox
    )),
    f!("norm", "yeo_johnson", "yeo_johnson(x, lambda)", |a| {
        two(a, norm::yeo_johnson)
    }),
    f!("norm", "rank_normal", "rank_normal(x)", |a| one(
        a,
        norm::rank_normal
    )),
    // Text, and lists where a name is shared (by the first argument).
    f!("text", "len", "len(x)", |a| {
        a.count(1, 1)?;
        ok(match a.is_list(0) {
            true => list::len(a.expr(0)?),
            false => text::len(a.expr(0)?),
        })
    }),
    f!("text", "upper", "upper(x)", |a| one(a, text::upper)),
    f!("text", "lower", "lower(x)", |a| one(a, text::lower)),
    f!("text", "title", "title(x)", |a| one(a, text::title)),
    f!("text", "trim", "trim(x)", |a| one(a, text::trim)),
    f!("text", "trim_start", "trim_start(x)", |a| one(
        a,
        text::trim_start
    )),
    f!("text", "trim_end", "trim_end(x)", |a| one(
        a,
        text::trim_end
    )),
    f!("text", "squish", "squish(x)", |a| one(a, text::squish)),
    f!("text", "left", "left(x, n)", |a| two(a, text::left)),
    f!("text", "right", "right(x, n)", |a| two(a, text::right)),
    f!("text", "slice", "slice(x, start, n)", |a| {
        a.count(3, 3)?;
        ok(match a.is_list(0) {
            true => list::slice(a.expr(0)?, a.expr(1)?, a.expr(2)?),
            false => text::slice(a.expr(0)?, a.expr(1)?, a.expr(2)?),
        })
    }),
    f!("text", "contains", "contains(x, find)", |a| {
        a.count(2, 2)?;
        ok(match a.is_list(0) {
            true => list::contains(a.expr(0)?, a.expr(1)?),
            false => text::contains(a.expr(0)?, a.expr(1)?),
        })
    }),
    f!("text", "starts_with", "starts_with(x, find)", |a| {
        two(a, text::starts_with)
    }),
    f!("text", "ends_with", "ends_with(x, find)", |a| two(
        a,
        text::ends_with
    )),
    f!("text", "find", "find(x, find)", |a| {
        a.count(2, 2)?;
        ok(match a.is_list(0) {
            true => list::find(a.expr(0)?, a.expr(1)?),
            false => text::find(a.expr(0)?, a.expr(1)?),
        })
    }),
    f!("text", "replace", "replace(x, find, with)", |a| three(
        a,
        text::replace
    )),
    f!("text", "repeat", "repeat(x, n)", |a| two(a, text::repeat)),
    f!("text", "pad_start", "pad_start(x, width, fill)", |a| {
        three(a, text::pad_start)
    }),
    f!("text", "pad_end", "pad_end(x, width, fill)", |a| three(
        a,
        text::pad_end
    )),
    f!("text", "concat", "concat(a, b, …)", |a| {
        if a.len() == 2 && a.is_list(0) {
            return ok(list::concat(a.expr(0)?, a.expr(1)?));
        }
        if a.len() == 0 {
            return Err(a.usage());
        }
        ok(text::concat(a.exprs(0)?, ""))
    }),
    f!(
        "text",
        "concat_with",
        "concat_with(separator, a, b, …)",
        |a| {
            if a.len() < 2 {
                return Err(a.usage());
            }
            ok(text::concat(a.exprs(1)?, a.expr(0)?))
        }
    ),
    f!(
        "text",
        "split",
        "split(x, separator) or split(x, separator, n)",
        |a| {
            a.count(2, 3)?;
            ok(match a.len() {
                3 => text::split(a.expr(0)?, a.expr(1)?, a.expr(2)?),
                _ => list::split(a.expr(0)?, a.expr(1)?),
            })
        }
    ),
    f!("text", "matches", "matches(x, \"pattern\")", |a| {
        a.count(2, 2)?;
        ok(text::matches(a.expr(0)?, &pattern(a, 1)?))
    }),
    f!("text", "extract", "extract(x, \"pattern\", group)", |a| {
        a.count(2, 3)?;
        let group = match a.len() {
            3 => usize::try_from(a.count_of(2)?).map_err(|_| a.usage())?,
            _ => 0,
        };
        ok(text::extract(a.expr(0)?, &pattern(a, 1)?, group))
    }),
    f!(
        "text",
        "replace_pattern",
        "replace_pattern(x, \"pattern\", with)",
        |a| {
            a.count(3, 3)?;
            ok(text::replace_pattern(
                a.expr(0)?,
                &pattern(a, 1)?,
                a.expr(2)?,
            ))
        }
    ),
    f!("text", "to_date", "to_date(x, \"%Y-%m-%d\")", |a| {
        a.count(2, 2)?;
        ok(text::to_date(a.expr(0)?, &a.text(1)?))
    }),
    f!(
        "text",
        "to_datetime",
        "to_datetime(x, \"%Y-%m-%d %H:%M\")",
        |a| {
            a.count(2, 2)?;
            ok(text::to_datetime(a.expr(0)?, &a.text(1)?))
        }
    ),
    f!("text", "to_json", "to_json(x)", |a| one(a, text::to_json)),
    f!(
        "text",
        "from_json",
        "from_json(x, \"struct<name: string, age: int64>\")",
        |a| {
            a.count(2, 2)?;
            let to = crate::display::parse_type_name(&a.text(1)?)
                .filter(DataType::is_nested)
                .ok_or_else(|| a.usage())?;
            ok(text::from_json(a.expr(0)?, to))
        }
    ),
    // Dates.
    f!("date", "year", "year(x)", |a| one(a, date::year)),
    f!("date", "quarter", "quarter(x)", |a| one(a, date::quarter)),
    f!("date", "month", "month(x)", |a| one(a, date::month)),
    f!("date", "week", "week(x, \"monday\" or \"sunday\")", |a| {
        a.count(1, 2)?;
        ok(date::week(a.expr(0)?, week_start(a, 1)?))
    }),
    f!("date", "day", "day(x)", |a| one(a, date::day)),
    f!(
        "date",
        "weekday",
        "weekday(x, \"monday\" or \"sunday\")",
        |a| {
            a.count(1, 2)?;
            ok(date::weekday(a.expr(0)?, week_start(a, 1)?))
        }
    ),
    f!("date", "day_of_year", "day_of_year(x)", |a| one(
        a,
        date::day_of_year
    )),
    f!("date", "hour", "hour(x)", |a| one(a, date::hour)),
    f!("date", "minute", "minute(x)", |a| one(a, date::minute)),
    f!("date", "second", "second(x)", |a| one(a, date::second)),
    f!("date", "days_in_month", "days_in_month(x)", |a| {
        one(a, date::days_in_month)
    }),
    f!("date", "is_leap_year", "is_leap_year(x)", |a| {
        one(a, date::is_leap_year)
    }),
    f!("date", "date", "date(year, month, day)", |a| three(
        a,
        date::date
    )),
    f!(
        "date",
        "datetime",
        "datetime(year, month, day, hour, minute, second)",
        |a| {
            a.count(6, 6)?;
            let e = |i| a.expr(i);
            ok(date::datetime(e(0)?, e(1)?, e(2)?, e(3)?, e(4)?, e(5)?))
        }
    ),
    f!("date", "today", "today()", |a| {
        a.count(0, 0)?;
        ok(date::today())
    }),
    f!("date", "now", "now()", |a| {
        a.count(0, 0)?;
        ok(date::now())
    }),
    f!("date", "years", "years(n)", |a| one(a, date::years)),
    f!("date", "months", "months(n)", |a| one(a, date::months)),
    f!("date", "weeks", "weeks(n)", |a| one(a, date::weeks)),
    f!("date", "days", "days(n)", |a| one(a, date::days)),
    f!("date", "hours", "hours(n)", |a| one(a, date::hours)),
    f!("date", "minutes", "minutes(n)", |a| one(a, date::minutes)),
    f!("date", "seconds", "seconds(n)", |a| one(a, date::seconds)),
    f!("date", "start_of", "start_of(x, \"month\")", |a| {
        a.count(2, 2)?;
        ok(date::start_of(a.expr(0)?, unit(a, 1)?))
    }),
    f!("date", "end_of", "end_of(x, \"month\")", |a| {
        a.count(2, 2)?;
        ok(date::end_of(a.expr(0)?, unit(a, 1)?))
    }),
    f!("date", "format", "format(x, \"%Y-%m-%d\")", |a| {
        a.count(2, 2)?;
        ok(date::format(a.expr(0)?, &a.text(1)?))
    }),
    f!(
        "date",
        "to_timezone",
        "to_timezone(x, \"Europe/Madrid\")",
        |a| {
            a.count(2, 2)?;
            ok(date::to_timezone(a.expr(0)?, &a.text(1)?))
        }
    ),
    f!(
        "date",
        "set_timezone",
        "set_timezone(x, \"Europe/Madrid\")",
        |a| {
            a.count(2, 2)?;
            ok(date::set_timezone(a.expr(0)?, &a.text(1)?))
        }
    ),
    // Lists (names shared with text are above).
    f!("list", "list", "list(a, b, …)", |a| ok(list::of(
        a.exprs(0)?
    ))),
    f!("list", "get", "get(x, i)", |a| two(a, list::get)),
    f!("list", "first", "first(x)", |a| one(a, list::first)),
    f!("list", "last", "last(x)", |a| one(a, list::last)),
    f!("list", "sort", "sort(x, \"asc\" or \"desc\")", |a| {
        a.count(1, 2)?;
        let order = match a.len() {
            2 => a.option(1, &[("asc", Order::Asc), ("desc", Order::Desc)])?,
            _ => Order::Asc,
        };
        ok(list::sort(a.expr(0)?, order))
    }),
    f!("list", "reverse", "reverse(x)", |a| one(a, list::reverse)),
    f!("list", "unique", "unique(x)", |a| one(a, list::unique)),
    f!("list", "join", "join(x, separator)", |a| two(a, list::join)),
    f!("list", "element", "element()", |a| {
        a.count(0, 0)?;
        ok(list::element())
    }),
    f!("list", "map", "map(x, element() * 2)", |a| two(
        a,
        list::map
    )),
    f!("list", "filter", "filter(x, element() > 0)", |a| {
        two(a, list::filter)
    }),
    f!("list", "union", "union(a, b)", |a| two(a, list::union)),
    f!("list", "intersection", "intersection(a, b)", |a| {
        two(a, list::intersection)
    }),
    f!("list", "difference", "difference(a, b)", |a| {
        two(a, list::difference)
    }),
    // Structs.
    f!("structs", "field", "field(x, \"name\")", |a| {
        a.count(2, 2)?;
        ok(a.expr(0)?.field(&a.text(1)?))
    }),
    f!("structs", "struct", "struct(\"name\", value, …)", |a| {
        if a.len() == 0 || a.len() % 2 != 0 {
            return Err(a.usage());
        }
        let fields = (0..a.len())
            .step_by(2)
            .map(|i| Ok((a.text(i)?, a.expr(i + 1)?)))
            .collect::<Result<Vec<_>>>()?;
        ok(structs::of(fields))
    }),
    f!(
        "structs",
        "with_field",
        "with_field(x, \"name\", value)",
        |a| {
            a.count(3, 3)?;
            ok(structs::with_field(a.expr(0)?, &a.text(1)?, a.expr(2)?))
        }
    ),
];
