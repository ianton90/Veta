//! Running and ranking statistics: a value per row that depends on the
//! rows before it (`cum_sum`, `diff`, rolling windows) or on all of them
//! (`rank`), computed over every row of the step's input: running values
//! carry their state from batch to batch, differences and rolling windows
//! read the rows around each piece, ranks sort every value.

use std::sync::Arc;

use arrow::array::{Array, ArrayRef, Float64Array, Int64Array};
use arrow::datatypes::DataType;
use arrow::row::{RowConverter, SortField};

use super::super::math::numbers;
use super::super::types::{cant_compare, decimals, is_decimal, whole};
use super::super::{Carry, Eval, Function, Pass};
use super::across::Of;
use super::windows::{decimals_in_one_pass, whole_in_one_pass};
use crate::error::{Result, invalid};

/// Whether `t` computes as whole numbers.
fn is_whole_type(t: &DataType) -> bool {
    !is_decimal(t)
}

/// A running statistic: sum, product, min, max or count so far.
#[derive(Debug)]
pub(super) struct Cum {
    pub(super) of: Of,
}

impl Function for Cum {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(crate::expr::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        match self.of {
            Of::Sum => "cum_sum",
            Of::Product => "cum_prod",
            Of::Min => "cum_min",
            Of::Max => "cum_max",
            _ => "cum_count",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        if self.of == Of::Count {
            return Ok(DataType::Int64);
        }
        numbers(self.name(), args)?;
        Ok(self.of.data_type(is_whole_type(&args[0])))
    }

    fn whole_column(&self) -> bool {
        true
    }

    fn pass(&self, _args: &[DataType]) -> Result<Pass> {
        Ok(Pass::Running(Box::new(CumState {
            of: self.of,
            count: 0,
            whole: None,
            decimal: None,
        })))
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let mut state = CumState {
            of: self.of,
            count: 0,
            whole: None,
            decimal: None,
        };
        state.next(args, at)
    }
}

/// A running statistic so far, carried from batch to batch.
struct CumState {
    of: Of,
    count: i64,
    /// For whole numbers: `None` before the first value, `Some(None)`
    /// after an overflow (no running value from there).
    whole: Option<Option<i64>>,
    decimal: Option<f64>,
}

impl Carry for CumState {
    fn next(&mut self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let x = &args[0];
        let cum = Cum { of: self.of };
        let of = self.of;
        let result: ArrayRef = match cum.data_type(&[x.data_type().clone()])? {
            DataType::Int64 if of == Of::Count => {
                let count = &mut self.count;
                Arc::new(
                    (0..x.len())
                        .map(|i| {
                            *count += x.is_valid(i) as i64;
                            Some(*count)
                        })
                        .collect::<Int64Array>(),
                )
            }
            DataType::Int64 => {
                let so_far = &mut self.whole;
                Arc::new(
                    whole(x)?
                        .iter()
                        .map(|v| {
                            let v = v?;
                            let next = match *so_far {
                                None => Some(v),
                                Some(acc) => acc.and_then(|acc| of.of_whole(&[acc, v])),
                            };
                            *so_far = Some(next);
                            next
                        })
                        .collect::<Int64Array>(),
                )
            }
            _ => {
                let so_far = &mut self.decimal;
                Arc::new(
                    decimals(x)?
                        .iter()
                        .map(|v| {
                            let v = v?;
                            let next = match *so_far {
                                None => v,
                                Some(acc) => of.of_decimals(&[acc, v]).unwrap_or(f64::NAN),
                            };
                            *so_far = Some(next);
                            Some(next)
                        })
                        .collect::<Float64Array>(),
                )
            }
        };
        at.check(cum.name(), args, &result)?;
        Ok(result)
    }
}

/// The difference from, or change since, the value `n` rows before.
#[derive(Debug)]
pub(super) struct Diff {
    pub(super) n: i64,
    pub(super) pct: bool,
}

impl Function for Diff {
    fn formula(&self, args: &[String]) -> Option<String> {
        let n = crate::expr::formula::number(self.n);
        Some(crate::expr::formula::call(
            self.name(),
            &[args[0].clone(), n],
        ))
    }

    fn name(&self) -> &str {
        match self.pct {
            true => "pct_change",
            false => "diff",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        numbers(self.name(), args)?;
        Ok(match self.pct || is_decimal(&args[0]) {
            true => DataType::Float64,
            false => DataType::Int64,
        })
    }

    fn whole_column(&self) -> bool {
        true
    }

    /// Rows `n` above (or below, for a negative `n`) are enough.
    fn pass(&self, _args: &[DataType]) -> Result<Pass> {
        Ok(Pass::Window {
            before: self.n.max(0) as usize,
            after: self.n.min(0).unsigned_abs() as usize,
        })
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let x = &args[0];
        let len = x.len() as i64;
        // The row `n` before row `i`, if there is one.
        let before = |i: usize| {
            let j = i as i64 - self.n;
            (0..len).contains(&j).then_some(j as usize)
        };
        Ok(match self.data_type(&[x.data_type().clone()])? {
            DataType::Int64 => {
                let x = whole(x)?;
                let value = |i: usize| x.is_valid(i).then(|| x.value(i));
                Arc::new(
                    (0..x.len())
                        .map(|i| value(i)?.checked_sub(value(before(i)?)?))
                        .collect::<Int64Array>(),
                )
            }
            _ => {
                let x = decimals(x)?;
                let value = |i: usize| x.is_valid(i).then(|| x.value(i));
                Arc::new(
                    (0..x.len())
                        .map(|i| {
                            let (now, then) = (value(i)?, value(before(i)?)?);
                            Some(match self.pct {
                                true => now / then - 1.0,
                                false => now - then,
                            })
                        })
                        .collect::<Float64Array>(),
                )
            }
        })
    }
}

/// How [`Rank`] places equal values and what it gives.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Ranking {
    /// Equal values share the lowest place (1, 2, 2, 4).
    Min,
    /// Equal values share the average of their places (1, 2.5, 2.5, 4).
    Average,
    /// `(min rank − 1) / (values − 1)`.
    Percent,
}

impl Ranking {
    /// The rank of a value in places `first..=last` (from 1) of `n`.
    fn place(self, first: usize, last: usize, n: usize) -> f64 {
        match self {
            Ranking::Min => first as f64,
            Ranking::Average => (first + last) as f64 / 2.0,
            Ranking::Percent => match n > 1 {
                true => (first as f64 - 1.0) / (n as f64 - 1.0),
                false => 0.0,
            },
        }
    }
}

/// The place of each value, as [`Ranking`] says.
#[derive(Debug)]
pub(super) struct Rank(pub(super) Ranking);

impl Function for Rank {
    fn formula(&self, args: &[String]) -> Option<String> {
        match self.0 {
            Ranking::Average => None,
            _ => Some(crate::expr::formula::call(self.name(), args)),
        }
    }

    fn name(&self) -> &str {
        match self.0 {
            Ranking::Min => "rank",
            Ranking::Average => "average_rank",
            Ranking::Percent => "percent_rank",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        let t = &args[0];
        if !RowConverter::supports_fields(&[SortField::new(t.clone())]) {
            return Err(cant_compare(t, t));
        }
        Ok(match self.0 {
            Ranking::Min => DataType::Int64,
            Ranking::Average | Ranking::Percent => DataType::Float64,
        })
    }

    fn whole_column(&self) -> bool {
        true
    }

    fn pass(&self, _args: &[DataType]) -> Result<Pass> {
        let ranking = self.0;
        Ok(Pass::Sorted(Arc::new(move |first, last, n| {
            ranking.place(first, last, n)
        })))
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let x = &args[0];
        let t = x.data_type();
        let converter =
            RowConverter::new(vec![SortField::new(t.clone())]).map_err(|_| cant_compare(t, t))?;
        let rows = converter.convert_columns(std::slice::from_ref(x))?;
        let mut order: Vec<usize> = (0..x.len()).filter(|&i| x.is_valid(i)).collect();
        order.sort_by(|&a, &b| rows.row(a).cmp(&rows.row(b)));
        // Each run of equal values, as places `first..=last` from 1.
        let mut places: Vec<Option<(usize, usize)>> = vec![None; x.len()];
        let mut start = 0;
        while start < order.len() {
            let mut end = start + 1;
            while end < order.len() && rows.row(order[end]) == rows.row(order[start]) {
                end += 1;
            }
            for &i in &order[start..end] {
                places[i] = Some((start + 1, end));
            }
            start = end;
        }
        let (ranking, n) = (self.0, order.len());
        let ranks: ArrayRef = Arc::new(Float64Array::from_iter(
            places
                .into_iter()
                .map(|p| p.map(|(first, last)| ranking.place(first, last, n))),
        ));
        let to = self.data_type(std::slice::from_ref(t))?;
        Ok(arrow::compute::cast(&ranks, &to)?)
    }
}

/// A statistic of the last `window` rows.
#[derive(Debug)]
pub(super) struct Rolling {
    pub(super) window: usize,
    pub(super) of: Of,
}

impl Function for Rolling {
    fn formula(&self, args: &[String]) -> Option<String> {
        use crate::expr::formula::{boolean, call};
        let mut all = vec![args[0].clone(), self.window.to_string()];
        if let Of::Std(sample) = self.of {
            all.push(boolean(sample));
        }
        Some(call(self.name(), &all))
    }

    fn name(&self) -> &str {
        match self.of {
            Of::Mean => "rolling_mean",
            Of::Sum => "rolling_sum",
            Of::Min => "rolling_min",
            Of::Max => "rolling_max",
            Of::Std(_) => "rolling_std",
            _ => "rolling_median",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        numbers(self.name(), args)?;
        if self.window == 0 {
            return Err(invalid!(FormulaTooSmall, what = "window", min = 1));
        }
        Ok(self.of.data_type(is_whole_type(&args[0])))
    }

    fn whole_column(&self) -> bool {
        true
    }

    /// The `window - 1` rows above are enough.
    fn pass(&self, _args: &[DataType]) -> Result<Pass> {
        Ok(Pass::Window {
            before: self.window.saturating_sub(1),
            after: 0,
        })
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let x = &args[0];
        let w = self.window;
        // A window past the rows read only gives nulls.
        let size = w.min(x.len());
        let result: ArrayRef = match self.data_type(&[x.data_type().clone()])? {
            DataType::Int64 => {
                let x = whole(x)?;
                let mut values = Vec::with_capacity(size);
                let out = match whole_in_one_pass(self.of, &x, w) {
                    Some(out) => out,
                    None => (0..x.len())
                        .map(|i| {
                            (i + 1 >= w).then(|| {
                                values.clear();
                                values.extend(
                                    (i + 1 - w..=i)
                                        .filter(|&j| x.is_valid(j))
                                        .map(|j| x.value(j)),
                                );
                                self.of.of_whole(&values)
                            })?
                        })
                        .collect(),
                };
                Arc::new(Int64Array::from(out))
            }
            _ => {
                let x = decimals(x)?;
                let mut values = Vec::with_capacity(size);
                let out = match decimals_in_one_pass(self.of, &x, w) {
                    Some(out) => out,
                    None => (0..x.len())
                        .map(|i| {
                            (i + 1 >= w).then(|| {
                                values.clear();
                                values.extend(
                                    (i + 1 - w..=i)
                                        .filter(|&j| x.is_valid(j))
                                        .map(|j| x.value(j)),
                                );
                                self.of.of_decimals(&values)
                            })?
                        })
                        .collect(),
                };
                Arc::new(Float64Array::from(out))
            }
        };
        // The first rows have no full window: not a failure.
        let skip = (w - 1).min(result.len());
        let after = Eval {
            batch: at.batch,
            rows: at.rows - skip,
            first_row: at.first_row + skip,
            invalid: at.invalid,
            prepared: at.prepared,
            items: at.items.map(|items| &items[skip..]),
        };
        let rest = result.slice(skip, result.len() - skip);
        after.check(self.name(), &[x.slice(skip, x.len() - skip)], &rest)?;
        Ok(result)
    }
}
