//! Statistics of a whole column (`col("x").mean()`), computed once over
//! every row of the step's input with the statistics of the frame
//! ([`Aggregate`]; IEEE 754 with NaN or infinity), and the correlation and
//! covariance of two columns: each merged from pieces of the column.

use std::sync::Arc;

use arrow::array::{Array, ArrayRef, Float64Array, Int64Array, new_null_array};
use arrow::compute::sum_checked;
use arrow::datatypes::DataType;

use super::super::math::numbers;
use super::super::types::{decimals, is_decimal, is_number, is_whole, needs_number, whole};
use super::super::{Eval, Function, Partial, Pass, downcast};
use crate::error::{Result, invalid};
use crate::stats::{
    Aggregate, Interpolation, Needs, Stat, StatValue, kurtosis_of, skew_of, variance_of,
};

/// A statistic of a whole column: one value.
#[derive(Debug)]
pub(super) struct Total {
    pub(super) stat: Stat,
}

impl Function for Total {
    fn formula(&self, args: &[String]) -> Option<String> {
        use crate::expr::formula::{boolean, call, number};
        let x = args[0].clone();
        Some(match self.stat {
            Stat::Std(s) | Stat::Var(s) | Stat::Skew(s) | Stat::Kurtosis(s) => {
                call(self.name(), &[x, boolean(s)])
            }
            Stat::Quantile(q) => call("quantile", &[x, number(q)]),
            Stat::Len | Stat::CountNulls | Stat::Mode => return None,
            _ => call(self.name(), &[x]),
        })
    }

    fn name(&self) -> &str {
        match self.stat {
            Stat::Sum => "sum",
            Stat::Mean => "mean",
            Stat::Median => "median",
            Stat::Min => "min",
            Stat::Max => "max",
            Stat::Std(_) => "std",
            Stat::Var(_) => "var",
            Stat::Skew(_) => "skew",
            Stat::Kurtosis(_) => "kurtosis",
            Stat::Quantile(_) => "quantile",
            Stat::CountValues => "count",
            Stat::NUnique => "n_unique",
            Stat::Len | Stat::CountNulls | Stat::Mode => "total",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        let t = &args[0];
        match self.stat {
            Stat::CountValues | Stat::NUnique => return Ok(DataType::Int64),
            Stat::Min | Stat::Max => return Ok(t.clone()),
            _ => {}
        }
        if !is_number(t) && *t != DataType::Null {
            return Err(needs_number(self.name(), t));
        }
        if let Stat::Quantile(q) = self.stat
            && !(0.0..=1.0).contains(&q)
        {
            return Err(invalid!(
                FormulaOutOfRange,
                what = "quantile",
                low = 0,
                high = 1,
                value = q
            ));
        }
        Ok(match self.stat {
            Stat::Sum if is_whole(t) || *t == DataType::Null => DataType::Int64,
            _ => DataType::Float64,
        })
    }

    fn whole_column(&self) -> bool {
        true
    }

    /// Merged from pieces of the column.
    fn pass(&self, args: &[DataType]) -> Result<Pass> {
        let (stat, x) = (self.stat, args[0].clone());
        let name = self.name().to_owned();
        self.data_type(args)?;
        Ok(Pass::Total(Arc::new(move || {
            Ok(Box::new(TotalPart::new(stat, &x, &name)?) as Box<dyn Partial>)
        })))
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let mut part = TotalPart::new(self.stat, args[0].data_type(), self.name())?;
        part.add(args, 0)?;
        Box::new(part).finish()
    }
}

/// A statistic of some rows of a column.
#[derive(Debug)]
struct TotalPart {
    stat: Stat,
    /// The result's type.
    to: DataType,
    /// Whole numbers summed exactly: `None` after an overflow.
    whole_sum: Option<i64>,
    aggregate: Aggregate,
    /// Decimals that are NaN or infinite, which the statistics of the
    /// frame leave out but IEEE 754 doesn't.
    not_finite: Vec<f64>,
}

impl TotalPart {
    fn new(stat: Stat, x: &DataType, name: &str) -> Result<Self> {
        let to = Total { stat }.data_type(std::slice::from_ref(x))?;
        // A column of nulls has no type to aggregate.
        let aggregate_type = match x {
            DataType::Null => &to,
            x => x,
        };
        let needs = match aggregate_type {
            DataType::Null => Needs::of(&[]),
            _ => Needs::of(&[stat]),
        };
        Ok(Self {
            stat,
            to: to.clone(),
            whole_sum: Some(0),
            aggregate: Aggregate::new(needs, aggregate_type, name)?,
            not_finite: Vec::new(),
        })
    }

    /// Whether NaN and infinity follow IEEE 754 for it.
    fn ieee(&self) -> bool {
        !matches!(
            self.stat,
            Stat::Min | Stat::Max | Stat::CountValues | Stat::NUnique | Stat::Mode | Stat::Len
        ) && self.to == DataType::Float64
    }
}

impl Partial for TotalPart {
    fn add(&mut self, args: &[ArrayRef], first_row: usize) -> Result<()> {
        let x = &args[0];
        if x.data_type() == &DataType::Null {
            return Ok(());
        }
        if self.stat == Stat::Sum && self.to == DataType::Int64 {
            // Exact, null on overflow.
            let sum = sum_checked(&whole(x)?).ok().map(|s| s.unwrap_or(0));
            self.whole_sum = self.whole_sum.zip(sum).and_then(|(a, b)| a.checked_add(b));
            return Ok(());
        }
        if self.ieee() && is_decimal(x.data_type()) {
            let values = decimals(x)?;
            self.not_finite
                .extend(values.iter().flatten().filter(|v| !v.is_finite()));
        }
        self.aggregate.add(x, first_row as u64)
    }

    fn merge(&mut self, later: Box<dyn Partial>) -> Result<()> {
        let later = downcast::<TotalPart>(later)?;
        self.whole_sum = self
            .whole_sum
            .zip(later.whole_sum)
            .and_then(|(a, b)| a.checked_add(b));
        self.not_finite.extend(later.not_finite);
        self.aggregate.merge(later.aggregate)
    }

    fn set_progress(&mut self, progress: &crate::plan::Progress) {
        self.aggregate.set_progress(progress);
    }

    fn finish(mut self: Box<Self>) -> Result<ArrayRef> {
        if self.to == DataType::Null {
            return Ok(new_null_array(&DataType::Null, 1));
        }
        if self.stat == Stat::Sum && self.to == DataType::Int64 {
            return Ok(Arc::new(Int64Array::from(vec![self.whole_sum])));
        }
        if !self.not_finite.is_empty() {
            return Ok(Arc::new(Float64Array::from(vec![self.ieee_value()?])));
        }
        Ok(match self.aggregate.finish(self.stat)? {
            StatValue::Count(n) => Arc::new(Int64Array::from(vec![n as i64])),
            StatValue::Number(v) => Arc::new(Float64Array::from(vec![v])),
            StatValue::Value(v) => v,
        })
    }

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}

impl TotalPart {
    /// Its value with NaN or infinity among the values, as IEEE 754 gives
    /// it: NaN in, NaN out; infinities add up; any spread is NaN (the
    /// deviations from an infinite mean are NaN); NaN sorts last for the
    /// median and quantiles.
    fn ieee_value(self) -> Result<Option<f64>> {
        let mut aggregate = self.aggregate;
        let finite = match aggregate.finish(Stat::CountValues)? {
            StatValue::Count(n) => n,
            _ => 0,
        } - self.not_finite.len() as u64;
        let n = finite + self.not_finite.len() as u64;
        let infinite: f64 = self.not_finite.iter().sum();
        Ok(match self.stat {
            Stat::Sum => Some(infinite),
            Stat::Mean => Some(infinite / n as f64),
            Stat::Var(sample) => variance_of(n, f64::NAN, sample),
            Stat::Std(sample) => variance_of(n, f64::NAN, sample).map(f64::sqrt),
            Stat::Skew(sample) => skew_of(n, f64::NAN, f64::NAN, sample),
            Stat::Kurtosis(sample) => kurtosis_of(n, f64::NAN, f64::NAN, sample),
            Stat::Median | Stat::Quantile(_) => {
                let q = match self.stat {
                    Stat::Quantile(q) => q,
                    _ => 0.5,
                };
                let mut numbers = aggregate.into_numbers();
                numbers.extend_from_slice(&self.not_finite)?;
                numbers.quantile(q, Interpolation::Linear)?
            }
            _ => None,
        })
    }
}

/// The correlation or covariance of two columns.
#[derive(Debug)]
pub(super) struct Pair {
    pub(super) corr: bool,
    pub(super) sample: bool,
}

impl Function for Pair {
    fn formula(&self, args: &[String]) -> Option<String> {
        use crate::expr::formula::{boolean, call};
        Some(match self.corr {
            true => call("corr", args),
            false => call(
                "cov",
                &[args[0].clone(), args[1].clone(), boolean(self.sample)],
            ),
        })
    }

    fn name(&self) -> &str {
        match self.corr {
            true => "corr",
            false => "cov",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        numbers(self.name(), args)?;
        Ok(DataType::Float64)
    }

    fn whole_column(&self) -> bool {
        true
    }

    /// Merged from pieces of the columns.
    fn pass(&self, args: &[DataType]) -> Result<Pass> {
        self.data_type(args)?;
        let (corr, sample) = (self.corr, self.sample);
        Ok(Pass::Total(Arc::new(move || {
            Ok(Box::new(PairPart {
                corr,
                sample,
                ..PairPart::default()
            }) as Box<dyn Partial>)
        })))
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let mut part = PairPart {
            corr: self.corr,
            sample: self.sample,
            ..PairPart::default()
        };
        part.add(args, 0)?;
        Box::new(part).finish()
    }
}

/// The co-moments of the pairs of values (both not null) in some rows:
/// their count, means, and sums of products of deviations.
#[derive(Debug, Default)]
struct PairPart {
    corr: bool,
    sample: bool,
    n: f64,
    mean_a: f64,
    mean_b: f64,
    ab: f64,
    aa: f64,
    bb: f64,
}

impl PairPart {
    /// Adds pairs of `n` values with these means and sums (Chan et al.).
    fn combine(&mut self, n: f64, mean_a: f64, mean_b: f64, ab: f64, aa: f64, bb: f64) {
        if n == 0.0 {
            return;
        }
        let total = self.n + n;
        let (da, db) = (mean_a - self.mean_a, mean_b - self.mean_b);
        let weight = self.n * n / total;
        self.ab += ab + da * db * weight;
        self.aa += aa + da * da * weight;
        self.bb += bb + db * db * weight;
        self.mean_a += da * n / total;
        self.mean_b += db * n / total;
        self.n = total;
    }
}

impl Partial for PairPart {
    fn add(&mut self, args: &[ArrayRef], _first_row: usize) -> Result<()> {
        let (a, b) = (decimals(&args[0])?, decimals(&args[1])?);
        let pairs: Vec<(f64, f64)> = a
            .iter()
            .zip(b.iter())
            .filter_map(|(a, b)| Some((a?, b?)))
            .collect();
        if pairs.is_empty() {
            return Ok(());
        }
        let n = pairs.len() as f64;
        let mean_a = pairs.iter().map(|p| p.0).sum::<f64>() / n;
        let mean_b = pairs.iter().map(|p| p.1).sum::<f64>() / n;
        let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
        for &(a, b) in &pairs {
            let (da, db) = (a - mean_a, b - mean_b);
            ab += da * db;
            aa += da * da;
            bb += db * db;
        }
        self.combine(n, mean_a, mean_b, ab, aa, bb);
        Ok(())
    }

    fn merge(&mut self, later: Box<dyn Partial>) -> Result<()> {
        let l = downcast::<PairPart>(later)?;
        self.combine(l.n, l.mean_a, l.mean_b, l.ab, l.aa, l.bb);
        Ok(())
    }

    fn finish(self: Box<Self>) -> Result<ArrayRef> {
        let value = match self.corr {
            true => {
                let spread = (self.aa * self.bb).sqrt();
                (spread > 0.0).then(|| self.ab / spread)
            }
            false => {
                let divisor = self.n - if self.sample { 1.0 } else { 0.0 };
                (divisor > 0.0).then(|| self.ab / divisor)
            }
        };
        Ok(Arc::new(Float64Array::from(vec![value])))
    }

    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }
}
