//! Statistics of a whole column (`col("x").mean()`), computed once over
//! every row of the step's input with the statistics of the frame
//! ([`Aggregate`]; IEEE 754 with NaN or infinity), and the correlation and covariance of two columns.

use std::sync::Arc;

use arrow::array::{Array, ArrayRef, Float64Array, Int64Array, new_null_array};
use arrow::compute::sum_checked;
use arrow::datatypes::DataType;

use super::super::math::numbers;
use super::super::types::{decimals, is_decimal, is_number, is_whole, needs_number, whole};
use super::super::{Eval, Function};
use super::across::Of;
use crate::error::{Result, invalid};
use crate::stats::{Aggregate, Needs, Stat, StatValue, quantile_unsorted};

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

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let x = &args[0];
        let t = self.data_type(&[x.data_type().clone()])?;
        if x.data_type() == &DataType::Null && t == DataType::Null {
            return Ok(new_null_array(&t, 1));
        }
        if self.stat == Stat::Sum && t == DataType::Int64 {
            // Exact, null on overflow; 0 with no values.
            let sum = sum_checked(&whole(x)?).ok().map(|s| s.unwrap_or(0));
            return Ok(Arc::new(Int64Array::from(vec![sum])));
        }
        if let Some(value) = self.ieee(x)? {
            return Ok(Arc::new(Float64Array::from(vec![value])));
        }
        let mut aggregate = Aggregate::new(Needs::of(&[self.stat]), x.data_type(), self.name())?;
        aggregate.add(x, 0)?;
        Ok(match aggregate.finish(self.stat) {
            StatValue::Count(n) => Arc::new(Int64Array::from(vec![n as i64])),
            StatValue::Number(v) => Arc::new(Float64Array::from(vec![v])),
            StatValue::Value(v) => v,
        })
    }
}

impl Total {
    /// With NaN or infinity among the values, its value as IEEE 754 gives
    /// it (NaN in, NaN out), where the frame's statistics leave them out.
    fn ieee(&self, x: &ArrayRef) -> Result<Option<Option<f64>>> {
        let of = match self.stat {
            Stat::Sum => Of::Sum,
            Stat::Mean => Of::Mean,
            Stat::Median => Of::Median,
            Stat::Std(sample) => Of::Std(sample),
            Stat::Var(sample) => Of::Var(sample),
            Stat::Skew(sample) => Of::Skew(sample),
            Stat::Kurtosis(sample) => Of::Kurtosis(sample),
            Stat::Quantile(_) => Of::Median,
            _ => return Ok(None),
        };
        if !is_decimal(x.data_type()) {
            return Ok(None);
        }
        let mut values: Vec<f64> = decimals(x)?.iter().flatten().collect();
        if values.iter().all(|v| v.is_finite()) {
            return Ok(None);
        }
        Ok(Some(match self.stat {
            Stat::Quantile(q) => quantile_unsorted(&mut values, q),
            _ => of.of_decimals(&values),
        }))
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

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let (a, b) = (decimals(&args[0])?, decimals(&args[1])?);
        let pairs: Vec<(f64, f64)> = a
            .iter()
            .zip(b.iter())
            .filter_map(|(a, b)| Some((a?, b?)))
            .collect();
        let n = pairs.len() as f64;
        let (mean_a, mean_b) = (
            pairs.iter().map(|p| p.0).sum::<f64>() / n,
            pairs.iter().map(|p| p.1).sum::<f64>() / n,
        );
        let sum = |f: &dyn Fn(f64, f64) -> f64| {
            pairs
                .iter()
                .map(|&(a, b)| f(a - mean_a, b - mean_b))
                .sum::<f64>()
        };
        let ab = sum(&|a, b| a * b);
        let value = match self.corr {
            true => {
                let spread = (sum(&|a, _| a * a) * sum(&|_, b| b * b)).sqrt();
                (spread > 0.0).then(|| ab / spread)
            }
            false => {
                let divisor = n - if self.sample { 1.0 } else { 0.0 };
                (divisor > 0.0).then(|| ab / divisor)
            }
        };
        Ok(Arc::new(Float64Array::from(vec![value])))
    }
}
