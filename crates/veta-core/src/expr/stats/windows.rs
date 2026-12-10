//! Rolling statistics in one pass over the rows (#282, #283): sums and
//! moments kept as the window moves, minimums and maximums in a monotonic
//! queue, medians in two heaps. Other statistics are worked out window by
//! window by [`super::running`].

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, VecDeque};

use arrow::array::{Array, Float64Array, Int64Array};

use super::across::Of;
use crate::stats::variance_of;

/// Rolling sums, minimums and maximums of whole numbers in one pass over
/// the rows (#282); `None` for other statistics, worked out window by
/// window. Sums are kept as the window moves (exactly, in 128 bits).
pub(super) fn whole_in_one_pass(of: Of, x: &Int64Array, w: usize) -> Option<Vec<Option<i64>>> {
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
pub(super) fn decimals_in_one_pass(of: Of, x: &Float64Array, w: usize) -> Option<Vec<Option<f64>>> {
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
        Of::Median => Some(medians(x.len(), w, value)),
        Of::Var(sample) => Some(spread(x.len(), w, value, sample, false)),
        Of::Std(sample) => Some(spread(x.len(), w, value, sample, true)),
        _ => None,
    }
}

/// The variance (or, with `root`, the standard deviation) of each window:
/// Welford's mean and squared deviations updated as rows come in and
/// leave, worked out again from the window every `w` rows (and when they
/// leave f64's range) so rounding doesn't build up. A window of equal
/// values gives 0 exactly; one with NaN or an infinity gives null.
fn spread(
    rows: usize,
    w: usize,
    value: impl Fn(usize) -> Option<f64>,
    sample: bool,
    root: bool,
) -> Vec<Option<f64>> {
    let mut moments = Moments::default();
    // How many of the last values are equal, and the last one.
    let (mut same, mut last) = (0usize, None);
    let mut out = Vec::with_capacity(rows);
    for i in 0..rows {
        if let Some(v) = value(i) {
            same = match last == Some(v) {
                true => same + 1,
                false => 1,
            };
            last = Some(v);
            moments.add(v);
        }
        if let Some(v) = i.checked_sub(w).and_then(&value) {
            moments.remove(v);
        }
        if (i + 1) % w == 0 || !moments.m2.is_finite() || !moments.mean.is_finite() {
            moments = Moments::of((i + 1).saturating_sub(w)..i + 1, &value);
        }
        let variance = (i + 1 >= w)
            .then(|| moments.variance(same, sample))
            .flatten();
        out.push(variance.map(|v| if root { v.sqrt() } else { v }));
    }
    out
}

/// A window's count of values, and the mean and summed squared deviations
/// of its finite ones.
#[derive(Debug, Default)]
struct Moments {
    values: usize,
    not_finite: usize,
    mean: f64,
    m2: f64,
}

impl Moments {
    /// Of the values of `rows`, exactly (as a whole column's).
    fn of(rows: std::ops::Range<usize>, value: impl Fn(usize) -> Option<f64>) -> Self {
        let all: Vec<f64> = rows.filter_map(value).collect();
        let finite: Vec<f64> = all.iter().copied().filter(|v| v.is_finite()).collect();
        let mean = match finite.is_empty() {
            true => 0.0,
            false => finite.iter().sum::<f64>() / finite.len() as f64,
        };
        Self {
            values: all.len(),
            not_finite: all.len() - finite.len(),
            mean,
            m2: finite.iter().map(|v| (v - mean).powi(2)).sum(),
        }
    }

    fn add(&mut self, v: f64) {
        self.values += 1;
        if !v.is_finite() {
            self.not_finite += 1;
            return;
        }
        let d = v - self.mean;
        self.mean += d / (self.values - self.not_finite) as f64;
        self.m2 += d * (v - self.mean);
    }

    fn remove(&mut self, v: f64) {
        self.values -= 1;
        if !v.is_finite() {
            self.not_finite -= 1;
            return;
        }
        let finite = self.values - self.not_finite;
        if finite == 0 {
            (self.mean, self.m2) = (0.0, 0.0);
            return;
        }
        let d = v - self.mean;
        self.mean -= d / finite as f64;
        self.m2 -= d * (v - self.mean);
    }

    /// The variance, given that the last `same` values are equal.
    fn variance(&self, same: usize, sample: bool) -> Option<f64> {
        if self.not_finite > 0 {
            return None;
        }
        let m2 = match same >= self.values {
            true => 0.0,
            false => self.m2.max(0.0),
        };
        variance_of(self.values as u64, m2, sample)
    }
}

/// A decimal ordered as [`f64::total_cmp`] orders them (NaN last).
#[derive(Debug, Clone, Copy)]
struct Total(f64);

impl PartialEq for Total {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Total {}

impl PartialOrd for Total {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Total {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// The median of each window, as `quantile_unsorted` gives it: the
/// window's values split in two heaps, the lower half (one more when odd)
/// and the upper. Rows that leave the window are only counted out, and
/// dropped when they come to the top of their heap.
fn medians(rows: usize, w: usize, value: impl Fn(usize) -> Option<f64>) -> Vec<Option<f64>> {
    let mut low: BinaryHeap<(Total, usize)> = BinaryHeap::new();
    let mut high: BinaryHeap<Reverse<(Total, usize)>> = BinaryHeap::new();
    // Where each row's value is, and how many in each heap are in the window.
    let mut in_low = vec![false; rows];
    let (mut low_n, mut high_n) = (0usize, 0usize);
    let mut out = Vec::with_capacity(rows);
    for i in 0..rows {
        let left = |row: usize| row + w <= i;
        if let Some(row) = i.checked_sub(w).filter(|&row| value(row).is_some()) {
            match in_low[row] {
                true => low_n -= 1,
                false => high_n -= 1,
            }
        }
        while low.peek().is_some_and(|(_, row)| left(*row)) {
            low.pop();
        }
        if let Some(v) = value(i) {
            let lower = low.peek().is_some_and(|(top, _)| Total(v) <= *top);
            match lower {
                true => {
                    low.push((Total(v), i));
                    low_n += 1;
                }
                false => {
                    high.push(Reverse((Total(v), i)));
                    high_n += 1;
                }
            }
            in_low[i] = lower;
        }
        loop {
            while low.peek().is_some_and(|(_, row)| left(*row)) {
                low.pop();
            }
            while high.peek().is_some_and(|Reverse((_, row))| left(*row)) {
                high.pop();
            }
            if low_n > high_n + 1 {
                let Some((v, row)) = low.pop() else { break };
                high.push(Reverse((v, row)));
                in_low[row] = false;
                (low_n, high_n) = (low_n - 1, high_n + 1);
            } else if high_n > low_n {
                let Some(Reverse((v, row))) = high.pop() else {
                    break;
                };
                low.push((v, row));
                in_low[row] = true;
                (low_n, high_n) = (low_n + 1, high_n - 1);
            } else {
                break;
            }
        }
        let median = match (low.peek(), high.peek()) {
            _ if i + 1 < w || low_n == 0 => None,
            (Some((below, _)), _) if low_n > high_n => Some(below.0),
            (Some((below, _)), Some(Reverse((above, _)))) => Some(below.0 * 0.5 + above.0 * 0.5),
            _ => None,
        };
        out.push(median);
    }
    out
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
    order: impl Fn(&T, &T) -> Ordering,
    highest: bool,
) -> Vec<Option<T>> {
    let mut queue: VecDeque<(usize, T)> = VecDeque::new();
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
            let decimals = [
                Of::Sum,
                Of::Mean,
                Of::Min,
                Of::Max,
                Of::Median,
                Of::Var(true),
                Of::Std(true),
                Of::Std(false),
            ];
            // With and without NaN and infinities, and nulls.
            let plain: Vec<Option<f64>> = ints.iter().map(|v| v.map(|v| v as f64 / 8.0)).collect();
            for rows in [&floats, &plain] {
                let y = Float64Array::from(rows.clone());
                for of in decimals {
                    let got = decimals_in_one_pass(of, &y, w).unwrap();
                    let expected = naive(rows, w, |v| of.of_decimals(v));
                    let near = |a: f64, b: f64| (a - b).abs() <= 1e-9 * b.abs().max(1.0);
                    let same = got.iter().zip(&expected).all(|(a, b)| match (a, b) {
                        (Some(a), Some(b)) => a == b || (a.is_nan() && b.is_nan()) || near(*a, *b),
                        (a, b) => a.is_none() && b.is_none(),
                    });
                    assert!(same, "{of:?} {w}: {got:?}\n{expected:?}");
                }
            }
        }
        assert_eq!(whole_in_one_pass(Of::Median, &x, 3), None);
        assert_eq!(decimals_in_one_pass(Of::Skew(true), &y, 3), None);
    }

    #[test]
    fn spread_without_rounding_build_up() {
        // Equal values: 0 exactly, not a rounding error.
        let same = Float64Array::from(vec![0.1; 50]);
        let std = decimals_in_one_pass(Of::Std(true), &same, 7).unwrap();
        assert!(std[6..].iter().all(|v| *v == Some(0.0)));
        // Large values varying little, over many windows.
        let rows: Vec<Option<f64>> = (0..5000)
            .map(|i| Some(1e9 + (i % 13) as f64 * 0.37))
            .collect();
        let y = Float64Array::from(rows.clone());
        let got = decimals_in_one_pass(Of::Std(true), &y, 100).unwrap();
        let expected = naive(&rows, 100, |v| Of::Std(true).of_decimals(v));
        for (a, b) in got.iter().zip(&expected).skip(99) {
            let (a, b) = (a.unwrap(), b.unwrap());
            assert!((a - b).abs() < 1e-6 * b, "{a} {b}");
        }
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
