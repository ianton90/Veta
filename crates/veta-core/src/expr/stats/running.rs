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

/// Rolling sums, minimums and maximums of whole numbers in one pass over
/// the rows (#282); `None` for other statistics, worked out window by
/// window. Sums are kept as the window moves (exactly, in 128 bits).
fn whole_in_one_pass(of: Of, x: &Int64Array, w: usize) -> Option<Vec<Option<i64>>> {
    let value = |i: usize| x.is_valid(i).then(|| x.value(i));
    match of {
        Of::Sum => {
            let (mut sum, mut count) = (0i128, 0usize);
            let mut out = Vec::with_capacity(x.len());
            for i in 0..x.len() {
                if let Some(v) = value(i) {
                    sum += i128::from(v);
                    count += 1;
                }
                if let Some(v) = i.checked_sub(w).and_then(value) {
                    sum -= i128::from(v);
                    count -= 1;
                }
                let full = i + 1 >= w && count > 0;
                out.push(full.then(|| i64::try_from(sum).ok()).flatten());
            }
            Some(out)
        }
        Of::Min | Of::Max => Some(extremes(x.len(), w, value, i64::cmp, of == Of::Max)),
        _ => None,
    }
}

/// Rolling sums, means, minimums and maximums of decimals in one pass over
/// the rows (#282); `None` for other statistics. Sums are kept as the
/// window moves (compensated, as pandas does), NaN and infinities counted
/// apart so they leave with their row.
fn decimals_in_one_pass(of: Of, x: &Float64Array, w: usize) -> Option<Vec<Option<f64>>> {
    let value = |i: usize| x.is_valid(i).then(|| x.value(i));
    match of {
        Of::Sum | Of::Mean => {
            let mut sum = WindowSum::default();
            let mut out = Vec::with_capacity(x.len());
            for i in 0..x.len() {
                if let Some(v) = value(i) {
                    sum.add(v, 1);
                }
                if let Some(v) = i.checked_sub(w).and_then(value) {
                    sum.add(v, -1);
                }
                if !sum.total.is_finite() {
                    // Past f64's range: worked out again from the window.
                    sum = WindowSum::default();
                    for j in i.saturating_sub(w - 1)..=i {
                        if let Some(v) = value(j) {
                            sum.add(v, 1);
                        }
                    }
                }
                out.push((i + 1 >= w).then(|| sum.get(of == Of::Mean)).flatten());
            }
            Some(out)
        }
        Of::Min | Of::Max => Some(extremes(x.len(), w, value, f64::total_cmp, of == Of::Max)),
        _ => None,
    }
}

/// The sum of a window's decimals: the finite ones compensated
/// (Neumaier), the others counted.
#[derive(Debug, Default)]
struct WindowSum {
    total: f64,
    compensation: f64,
    values: i64,
    nans: i64,
    infinite: i64,
    minus_infinite: i64,
}

impl WindowSum {
    /// Adds `v` (`sign` 1) or takes it away (`sign` -1).
    fn add(&mut self, v: f64, sign: i64) {
        self.values += sign;
        if v.is_nan() {
            self.nans += sign;
        } else if v == f64::INFINITY {
            self.infinite += sign;
        } else if v == f64::NEG_INFINITY {
            self.minus_infinite += sign;
        } else {
            let v = v * sign as f64;
            let t = self.total + v;
            // Past f64's range the caller sums the window again.
            if t.is_finite() {
                self.compensation += match self.total.abs() >= v.abs() {
                    true => (self.total - t) + v,
                    false => (v - t) + self.total,
                };
            }
            self.total = t;
        }
    }

    /// The sum, or the mean; `None` with no values.
    fn get(&self, mean: bool) -> Option<f64> {
        let sum = match (self.nans, self.infinite, self.minus_infinite) {
            _ if self.values == 0 => return None,
            (0, 0, 0) => self.total + self.compensation,
            (0, 0, _) => f64::NEG_INFINITY,
            (0, _, 0) => f64::INFINITY,
            _ => f64::NAN,
        };
        Some(match mean {
            true => sum / self.values as f64,
            false => sum,
        })
    }
}

/// The lowest (or, with `highest`, the highest) value in each window of `w`
/// rows; `None` before the first full window and where a window has no
/// value. A queue keeps the values that can still be a window's: each one
/// a later value beats is dropped, so every row is added and removed once.
fn extremes<T: Copy>(
    rows: usize,
    w: usize,
    value: impl Fn(usize) -> Option<T>,
    order: impl Fn(&T, &T) -> std::cmp::Ordering,
    highest: bool,
) -> Vec<Option<T>> {
    let mut queue: std::collections::VecDeque<(usize, T)> = std::collections::VecDeque::new();
    let mut out = Vec::with_capacity(rows);
    for i in 0..rows {
        if let Some(v) = value(i) {
            while let Some((_, last)) = queue.back() {
                let beaten = match highest {
                    true => order(last, &v).is_le(),
                    false => order(last, &v).is_ge(),
                };
                if !beaten {
                    break;
                }
                queue.pop_back();
            }
            queue.push_back((i, v));
        }
        while queue.front().is_some_and(|(first, _)| i - first >= w) {
            queue.pop_front();
        }
        out.push(
            (i + 1 >= w)
                .then(|| queue.front().map(|(_, v)| *v))
                .flatten(),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Window by window, as for the other statistics.
    fn naive<T: Copy>(
        rows: &[Option<T>],
        w: usize,
        of: impl Fn(&[T]) -> Option<T>,
    ) -> Vec<Option<T>> {
        (0..rows.len())
            .map(|i| {
                let window: Vec<T> = rows[(i + 1).saturating_sub(w)..=i]
                    .iter()
                    .flatten()
                    .copied()
                    .collect();
                (i + 1 >= w).then(|| of(&window)).flatten()
            })
            .collect()
    }

    /// Rows with nulls, repeats and, for decimals, NaN and infinities.
    fn rows(n: usize) -> Vec<Option<i64>> {
        let mut seed = 7u64;
        (0..n)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let r = (seed >> 33) as i64;
                (r % 7 != 0).then_some(r % 1000 - 500)
            })
            .collect()
    }

    #[test]
    fn one_pass_matches_window_by_window() {
        let ints = rows(400);
        let x = Int64Array::from(ints.clone());
        let specials = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        let floats: Vec<Option<f64>> = ints
            .iter()
            .enumerate()
            .map(|(i, v)| match i % 97 {
                10 | 50 | 60 => Some(specials[i % 3]),
                _ => v.map(|v| v as f64 / 8.0),
            })
            .collect();
        let y = Float64Array::from(floats.clone());
        for w in [1, 2, 3, 10, 64, 399, 400, 500] {
            for of in [Of::Sum, Of::Min, Of::Max] {
                let got = whole_in_one_pass(of, &x, w).unwrap();
                assert_eq!(got, naive(&ints, w, |v| of.of_whole(v)), "{of:?} {w}");
            }
            for of in [Of::Sum, Of::Mean, Of::Min, Of::Max] {
                let got = decimals_in_one_pass(of, &y, w).unwrap();
                let expected = naive(&floats, w, |v| of.of_decimals(v));
                let same = got.iter().zip(&expected).all(|(a, b)| match (a, b) {
                    (Some(a), Some(b)) => {
                        a == b || (a.is_nan() && b.is_nan()) || (a - b).abs() < 1e-9
                    }
                    (a, b) => a.is_none() && b.is_none(),
                });
                assert!(same, "{of:?} {w}: {got:?}");
            }
        }
        assert_eq!(whole_in_one_pass(Of::Median, &x, 3), None);
    }

    #[test]
    fn sums_past_the_range() {
        let big = Float64Array::from(vec![1e308, 1e308, -1e308, 1.0, 2.0]);
        let sums = decimals_in_one_pass(Of::Sum, &big, 2).unwrap();
        assert_eq!(
            sums,
            [
                None,
                Some(f64::INFINITY),
                Some(0.0),
                Some(-1e308 + 1.0),
                Some(3.0)
            ]
        );
        let whole = Int64Array::from(vec![i64::MAX, 1, -1]);
        assert_eq!(
            whole_in_one_pass(Of::Sum, &whole, 2).unwrap(),
            [None, None, Some(0)]
        );
    }
}
