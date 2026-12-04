//! Probability distributions (decision 81: statrs): their density
//! (`pdf`), cumulative probability (`cdf`), its inverse (`inv_cdf`) and
//! random draws (`rand`).

use std::sync::Arc;

use arrow::array::{ArrayRef, Float64Array, Int64Array};
use arrow::datatypes::DataType;
// Decision 81: statrs for distributions and special functions.
use statrs::distribution::{
    Beta, Binomial, ChiSquared, Continuous, ContinuousCDF, Discrete, DiscreteCDF, Exp,
    FisherSnedecor, Gamma, Hypergeometric, LogNormal, NegativeBinomial, Normal, Poisson, StudentsT,
    Uniform, Weibull,
};

use super::super::math::numbers;
use super::super::types::decimals;
use super::super::{Eval, Expr, Function};
use crate::error::{Result, invalid};

/// A probability distribution, for [`pdf`], [`cdf`], [`inv_cdf`] and
/// [`rand`]. Its parameters are checked when the step is planned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dist(Params);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Params {
    Normal(f64, f64),
    LogNormal(f64, f64),
    Uniform(f64, f64),
    Exponential(f64),
    Gamma(f64, f64),
    Beta(f64, f64),
    StudentT(f64),
    ChiSquared(f64),
    FisherF(f64, f64),
    Weibull(f64, f64),
    Binomial(u64, f64),
    Poisson(f64),
    NegativeBinomial(f64, f64),
    Hypergeometric(u64, u64, u64),
}

/// The normal distribution of mean `mean` and standard deviation `sd`.
pub fn normal(mean: f64, sd: f64) -> Dist {
    Dist(Params::Normal(mean, sd))
}

/// The log-normal distribution: its logarithm is normal with mean `mu` and
/// standard deviation `sigma`.
pub fn lognormal(mu: f64, sigma: f64) -> Dist {
    Dist(Params::LogNormal(mu, sigma))
}

/// The uniform distribution from `low` to `high`.
pub fn uniform(low: f64, high: f64) -> Dist {
    Dist(Params::Uniform(low, high))
}

/// The exponential distribution of rate `rate` (mean 1 / rate).
pub fn exponential(rate: f64) -> Dist {
    Dist(Params::Exponential(rate))
}

/// The gamma distribution of shape `shape` and scale `scale` (as Excel's
/// `GAMMA.DIST` and SciPy).
pub fn gamma_dist(shape: f64, scale: f64) -> Dist {
    Dist(Params::Gamma(shape, scale))
}

/// The beta distribution of shapes `a` and `b`, on 0 to 1.
pub fn beta_dist(a: f64, b: f64) -> Dist {
    Dist(Params::Beta(a, b))
}

/// Student's t distribution with `freedom` degrees of freedom.
pub fn student_t(freedom: f64) -> Dist {
    Dist(Params::StudentT(freedom))
}

/// The chi-squared distribution with `freedom` degrees of freedom.
pub fn chi_squared(freedom: f64) -> Dist {
    Dist(Params::ChiSquared(freedom))
}

/// The F distribution with `freedom_1` and `freedom_2` degrees of freedom.
pub fn fisher_f(freedom_1: f64, freedom_2: f64) -> Dist {
    Dist(Params::FisherF(freedom_1, freedom_2))
}

/// The Weibull distribution of shape `shape` and scale `scale`.
pub fn weibull(shape: f64, scale: f64) -> Dist {
    Dist(Params::Weibull(shape, scale))
}

/// Successes in `trials` trials of probability `p`.
pub fn binomial(trials: u64, p: f64) -> Dist {
    Dist(Params::Binomial(trials, p))
}

/// Events in an interval with `rate` expected.
pub fn poisson(rate: f64) -> Dist {
    Dist(Params::Poisson(rate))
}

/// Failures before the `successes`th success, each trial of probability
/// `p` (as Excel's `NEGBINOM.DIST`).
pub fn negative_binomial(successes: f64, p: f64) -> Dist {
    Dist(Params::NegativeBinomial(successes, p))
}

/// Successes in `draws` draws, without putting back, from `population`
/// things of which `successes` are successes.
pub fn hypergeometric(population: u64, successes: u64, draws: u64) -> Dist {
    Dist(Params::Hypergeometric(population, successes, draws))
}

/// A continuous distribution.
trait Cont: Send + Sync {
    fn pdf(&self, x: f64) -> f64;
    fn cdf(&self, x: f64) -> f64;
    fn inv(&self, p: f64) -> f64;
}

impl<D: Continuous<f64, f64> + ContinuousCDF<f64, f64> + Send + Sync> Cont for D {
    fn pdf(&self, x: f64) -> f64 {
        Continuous::pdf(self, x)
    }

    fn cdf(&self, x: f64) -> f64 {
        ContinuousCDF::cdf(self, x)
    }

    fn inv(&self, p: f64) -> f64 {
        self.inverse_cdf(p)
    }
}

/// A distribution of counts.
trait Disc: Send + Sync {
    fn pmf(&self, k: u64) -> f64;
    fn cdf(&self, k: u64) -> f64;
    fn inv(&self, p: f64) -> u64;
}

impl<D: Discrete<u64, f64> + DiscreteCDF<u64, f64> + Send + Sync> Disc for D {
    fn pmf(&self, k: u64) -> f64 {
        Discrete::pmf(self, k)
    }

    fn cdf(&self, k: u64) -> f64 {
        DiscreteCDF::cdf(self, k)
    }

    fn inv(&self, p: f64) -> u64 {
        self.inverse_cdf(p)
    }
}

enum Built {
    Cont(Box<dyn Cont>),
    Disc(Box<dyn Disc>),
}

impl Dist {
    /// As a formula writes it: `normal(0, 1)`.
    pub(crate) fn formula(&self) -> String {
        use crate::expr::formula::number;
        let params: Vec<String> = match self.0 {
            Params::Normal(a, b)
            | Params::LogNormal(a, b)
            | Params::Uniform(a, b)
            | Params::Gamma(a, b)
            | Params::Beta(a, b)
            | Params::FisherF(a, b)
            | Params::Weibull(a, b)
            | Params::NegativeBinomial(a, b) => vec![number(a), number(b)],
            Params::Exponential(a)
            | Params::StudentT(a)
            | Params::ChiSquared(a)
            | Params::Poisson(a) => vec![number(a)],
            Params::Binomial(n, p) => vec![number(n), number(p)],
            Params::Hypergeometric(a, b, c) => vec![number(a), number(b), number(c)],
        };
        crate::expr::formula::call(self.name(), &params)
    }

    fn name(&self) -> &'static str {
        match self.0 {
            Params::Normal(..) => "normal",
            Params::LogNormal(..) => "lognormal",
            Params::Uniform(..) => "uniform",
            Params::Exponential(..) => "exponential",
            Params::Gamma(..) => "gamma_dist",
            Params::Beta(..) => "beta_dist",
            Params::StudentT(..) => "student_t",
            Params::ChiSquared(..) => "chi_squared",
            Params::FisherF(..) => "fisher_f",
            Params::Weibull(..) => "weibull",
            Params::Binomial(..) => "binomial",
            Params::Poisson(..) => "poisson",
            Params::NegativeBinomial(..) => "negative_binomial",
            Params::Hypergeometric(..) => "hypergeometric",
        }
    }

    fn is_discrete(&self) -> bool {
        matches!(
            self.0,
            Params::Binomial(..)
                | Params::Poisson(..)
                | Params::NegativeBinomial(..)
                | Params::Hypergeometric(..)
        )
    }

    /// The statrs distribution, or why its parameters don't fit.
    fn build(&self) -> Result<Built> {
        let bad = |cause: &dyn std::fmt::Display| {
            invalid!(
                FormulaBadDistribution,
                distribution = self.name(),
                cause = cause
            )
        };
        fn c<D: Cont + 'static, E>(d: std::result::Result<D, E>) -> std::result::Result<Built, E> {
            d.map(|d| Built::Cont(Box::new(d)))
        }
        fn d<D: Disc + 'static, E>(d: std::result::Result<D, E>) -> std::result::Result<Built, E> {
            d.map(|d| Built::Disc(Box::new(d)))
        }
        match self.0 {
            Params::Normal(m, s) => c(Normal::new(m, s)).map_err(|e| bad(&e)),
            Params::LogNormal(m, s) => c(LogNormal::new(m, s)).map_err(|e| bad(&e)),
            Params::Uniform(a, b) => c(Uniform::new(a, b)).map_err(|e| bad(&e)),
            Params::Exponential(r) => c(Exp::new(r)).map_err(|e| bad(&e)),
            Params::Gamma(k, s) => c(Gamma::new(k, 1.0 / s)).map_err(|e| bad(&e)),
            Params::Beta(a, b) => c(Beta::new(a, b)).map_err(|e| bad(&e)),
            Params::StudentT(f) => c(StudentsT::new(0.0, 1.0, f)).map_err(|e| bad(&e)),
            Params::ChiSquared(f) => c(ChiSquared::new(f)).map_err(|e| bad(&e)),
            Params::FisherF(a, b) => c(FisherSnedecor::new(a, b)).map_err(|e| bad(&e)),
            Params::Weibull(k, s) => c(Weibull::new(k, s)).map_err(|e| bad(&e)),
            Params::Binomial(n, p) => d(Binomial::new(p, n)).map_err(|e| bad(&e)),
            Params::Poisson(r) => d(Poisson::new(r)).map_err(|e| bad(&e)),
            Params::NegativeBinomial(r, p) => d(NegativeBinomial::new(r, p)).map_err(|e| bad(&e)),
            Params::Hypergeometric(n, k, m) => d(Hypergeometric::new(n, k, m)).map_err(|e| bad(&e)),
        }
    }
}

/// What is asked of a distribution.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Ask {
    Pdf,
    Cdf,
    InvCdf,
    /// Random draws from this seed.
    Rand(u64),
}

#[derive(Debug)]
struct Prob {
    ask: Ask,
    dist: Dist,
}

/// The density of `dist` at `x` (for counts, the probability of exactly
/// `x`).
pub fn pdf(x: impl Into<Expr>, dist: Dist) -> Expr {
    Expr::call(
        Prob {
            ask: Ask::Pdf,
            dist,
        },
        vec![x.into()],
    )
}

/// The probability that `dist` is at most `x`.
pub fn cdf(x: impl Into<Expr>, dist: Dist) -> Expr {
    Expr::call(
        Prob {
            ask: Ask::Cdf,
            dist,
        },
        vec![x.into()],
    )
}

/// The value `dist` is at most with probability `p` (its quantile): a
/// whole number for distributions of counts.
pub fn inv_cdf(p: impl Into<Expr>, dist: Dist) -> Expr {
    Expr::call(
        Prob {
            ask: Ask::InvCdf,
            dist,
        },
        vec![p.into()],
    )
}

/// A random draw from `dist` for each row; the same `seed` gives the same
/// draws for the same rows, however they are read.
pub fn rand(dist: Dist, seed: u64) -> Expr {
    Expr::call(
        Prob {
            ask: Ask::Rand(seed),
            dist,
        },
        vec![],
    )
}

impl Function for Prob {
    fn formula(&self, args: &[String]) -> Option<String> {
        use crate::expr::formula::{call, number};
        let dist = self.dist.formula();
        Some(match self.ask {
            Ask::Rand(seed) => call("rand", &[dist, number(seed)]),
            _ => call(self.name(), &[args[0].clone(), dist]),
        })
    }

    fn name(&self) -> &str {
        match self.ask {
            Ask::Pdf => "pdf",
            Ask::Cdf => "cdf",
            Ask::InvCdf => "inv_cdf",
            Ask::Rand(_) => "rand",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        numbers(self.name(), args)?;
        self.dist.build()?;
        Ok(match self.ask {
            Ask::InvCdf | Ask::Rand(_) if self.dist.is_discrete() => DataType::Int64,
            _ => DataType::Float64,
        })
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let built = self.dist.build()?;
        let result: ArrayRef = match self.ask {
            Ask::Rand(seed) => {
                let draws = (0..at.rows).map(|i| unit_random(seed, (at.first_row + i) as u64));
                match &built {
                    Built::Cont(d) => {
                        Arc::new(Float64Array::from_iter_values(draws.map(|u| d.inv(u))))
                    }
                    Built::Disc(d) => {
                        Arc::new(Int64Array::from_iter(draws.map(|u| count(d.inv(u)))))
                    }
                }
            }
            ask => {
                let x = decimals(&args[0])?;
                match (&built, ask) {
                    (Built::Disc(d), Ask::InvCdf) => Arc::new(
                        x.iter()
                            .map(|p| {
                                let p = p?;
                                (0.0..=1.0).contains(&p).then(|| d.inv(p)).and_then(count)
                            })
                            .collect::<Int64Array>(),
                    ),
                    (built, ask) => Arc::new(
                        x.unary::<_, arrow::datatypes::Float64Type>(|v| value(built, ask, v)),
                    ),
                }
            }
        };
        at.check(self.name(), args, &result)?;
        Ok(result)
    }
}

/// `pdf`, `cdf` or a continuous `inv_cdf` at `v`; NaN where there is none.
fn value(built: &Built, ask: Ask, v: f64) -> f64 {
    if v.is_nan() {
        return f64::NAN;
    }
    match (built, ask) {
        (Built::Cont(d), Ask::Pdf) => d.pdf(v),
        (Built::Cont(d), Ask::Cdf) => d.cdf(v),
        (Built::Cont(d), _) => match (0.0..=1.0).contains(&v) {
            true => d.inv(v),
            false => f64::NAN,
        },
        // Counts: only whole values have a probability.
        (Built::Disc(d), Ask::Pdf) => match v >= 0.0 && v.fract() == 0.0 && v < u64::MAX as f64 {
            true => d.pmf(v as u64),
            false => 0.0,
        },
        (Built::Disc(d), _) => match v {
            v if v < 0.0 => 0.0,
            v if v >= u64::MAX as f64 => 1.0,
            v => d.cdf(v.floor() as u64),
        },
    }
}

/// A count as a whole number, if it fits.
fn count(k: u64) -> Option<i64> {
    i64::try_from(k).ok()
}

/// A number in (0, 1) from `seed` and `row`, the same each time
/// (SplitMix64).
fn unit_random(seed: u64, row: u64) -> f64 {
    fn mix(mut z: u64) -> u64 {
        z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    let bits = mix(seed ^ mix(row)) >> 11;
    (bits as f64 + 0.5) / (1u64 << 53) as f64
}
