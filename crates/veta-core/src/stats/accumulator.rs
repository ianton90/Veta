//! Running statistics of one column, added up piece by piece.

use std::sync::Arc;

use arrow::array::{
    Array, ArrayRef, AsArray, Float64Array, Int32Array, Int64Array, make_comparator,
};
use arrow::compute::{SortOptions, cast};
use arrow::datatypes::{DataType, TimeUnit};
use arrow::row::{RowConverter, SortField};

use super::Interpolation;
use super::distinct::{Distinct, insert_hashes};
use super::distribution::{Values, distribution, shape};
use super::full::Full;
use super::sample::{Sample, quantile, quantile_unsorted};
use super::{ColumnStats, Quartiles, StatsOptions, TOP_VALUES, TextLengths};
use crate::display::type_name;
use crate::error::{Error, Result, invalid};

/// Running statistics for one column.
pub(super) struct Accumulator {
    pub(super) column: String,
    data_type: DataType,
    count: u64,
    nulls: u64,
    pub(super) distinct: Option<Distinct>,
    converter: Option<RowConverter>,
    /// One-element arrays.
    min: Option<ArrayRef>,
    max: Option<ArrayRef>,
    /// Whether min and max are kept: a type with a meaningful order whose
    /// values could be compared so far.
    pub(super) orderable: bool,
    /// What mean and spread are kept for, and the running mean and sum of
    /// squared deviations (of the underlying numbers, for times).
    moments: Moments,
    n: u64,
    mean: f64,
    m2: f64,
    /// Text lengths in characters, when the column is text.
    lengths: Option<Lengths>,
    /// Sampled values, for quantiles (numbers and times).
    sample: Option<Sample>,
    options: StatsOptions,
}

/// Whose mean and standard deviation a column gets.
#[derive(Clone, Copy, PartialEq)]
enum Moments {
    None,
    Numbers,
    /// Dates, times, timestamps and durations: from their underlying
    /// numbers, shown in the column's type (the spread as a duration).
    Temporal,
}

/// Running text length statistics.
#[derive(Clone, Copy)]
struct Lengths {
    n: u64,
    min: u64,
    max: u64,
    sum: u64,
}

impl Lengths {
    fn add(&mut self, length: u64) {
        self.min = if self.n == 0 {
            length
        } else {
            self.min.min(length)
        };
        self.max = self.max.max(length);
        self.sum += length;
        self.n += 1;
    }

    fn merge(&mut self, other: Lengths) {
        if other.n == 0 {
            return;
        }
        self.min = if self.n == 0 {
            other.min
        } else {
            self.min.min(other.min)
        };
        self.max = self.max.max(other.max);
        self.sum += other.sum;
        self.n += other.n;
    }
}

impl Accumulator {
    /// Statistics of a column of `data_type`. In exact mode distinct values
    /// and quartiles are left to a full pass over the column
    /// ([`super::full::full_column`]).
    pub(super) fn new(column: String, data_type: DataType, options: StatsOptions) -> Self {
        let converter = RowConverter::new(vec![SortField::new(data_type.clone())]).ok();
        let moments = moments_of(&data_type);
        let text = matches!(
            data_type,
            DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View
        );
        let lengths = (text && options.text_lengths).then_some(Lengths {
            n: 0,
            min: 0,
            max: 0,
            sum: 0,
        });
        let estimating = !options.exact;
        let sample = (estimating && moments != Moments::None).then(Sample::default);
        let distinct = converter
            .as_ref()
            .filter(|_| estimating)
            .map(|_| Distinct::new(options.top_values));
        Self {
            sample,
            options,
            column,
            distinct,
            converter,
            orderable: has_range(&data_type),
            min: None,
            max: None,
            moments,
            lengths,
            data_type,
            count: 0,
            nulls: 0,
            n: 0,
            mean: 0.0,
            m2: 0.0,
        }
    }

    /// Adds what `other` (the same column, later rows) counted.
    pub(super) fn merge(&mut self, other: Accumulator) {
        self.count += other.count;
        self.nulls += other.nulls;
        if let (Some(mine), Some(theirs)) = (&mut self.distinct, other.distinct) {
            mine.merge(theirs);
        }
        if !other.orderable {
            self.orderable = false;
        }
        if self.orderable {
            for extreme in [other.min, other.max].into_iter().flatten() {
                if self.update_extremes(&extreme).is_err() {
                    self.orderable = false;
                    break;
                }
            }
        }
        if !self.orderable {
            self.min = None;
            self.max = None;
        }
        if other.n > 0 {
            self.combine(other.n, other.mean, other.m2);
        }
        if let (Some(mine), Some(theirs)) = (&mut self.lengths, other.lengths) {
            mine.merge(theirs);
        }
        if let (Some(mine), Some(theirs)) = (&mut self.sample, other.sample) {
            mine.merge(theirs);
        }
    }

    /// Adds `n` values with mean `mean` and squared deviations `m2` to the
    /// running ones (Chan et al.'s formula).
    fn combine(&mut self, n: u64, mean: f64, m2: f64) {
        let total = self.n + n;
        let delta = mean - self.mean;
        // Weighted, so means near the largest float don't overflow.
        let (mine, theirs) = (self.n as f64 / total as f64, n as f64 / total as f64);
        self.mean = self.mean * mine + mean * theirs;
        self.m2 += m2 + delta * delta * (self.n as f64 * n as f64) / total as f64;
        self.n = total;
    }

    /// Adds `array`, the column's values from row `first_row` on.
    pub(super) fn add(&mut self, array: &ArrayRef, first_row: u64) -> Result<()> {
        self.count += array.len() as u64;
        self.nulls += array.logical_null_count() as u64;
        if let (Some(converter), Some(distinct)) = (&self.converter, &mut self.distinct) {
            insert_hashes(array, first_row, converter, distinct)?;
        }
        if self.orderable && self.update_extremes(array).is_err() {
            self.orderable = false;
            self.min = None;
            self.max = None;
        }
        if let Some(lengths) = &mut self.lengths {
            add_lengths(array, lengths)?;
        }
        if let Some(values) = as_numbers(array)? {
            self.add_numbers(&values, first_row)?;
        }
        Ok(())
    }

    /// Whether a full pass can count this column's distinct values (its
    /// values can be hashed).
    pub(super) fn hashable(&self) -> bool {
        self.converter.is_some()
    }

    /// Whether the column has numbers (or times) for quartiles.
    pub(super) fn numeric(&self) -> bool {
        self.moments != Moments::None
    }

    pub(super) fn data_type(&self) -> &DataType {
        &self.data_type
    }

    /// Adds `values` (Float64, from row `first_row` on) to the running
    /// mean and spread, and the sample.
    fn add_numbers(&mut self, values: &ArrayRef, first_row: u64) -> Result<()> {
        let values = values
            .as_any()
            .downcast_ref::<Float64Array>()
            .ok_or_else(|| invalid!(ExpectedNumbers))?;
        if let Some(sample) = &mut self.sample {
            for (i, x) in values.iter().enumerate() {
                if let Some(x) = x.filter(|x| x.is_finite()) {
                    sample.add(first_row + i as u64, x);
                }
            }
        }
        // The batch's mean and squared deviations in two passes, then
        // combined with the running ones.
        let finite = || values.iter().flatten().filter(|x| x.is_finite());
        let (n, sum) = finite().fold((0u64, 0.0), |(n, sum), x| (n + 1, sum + x));
        if n == 0 {
            return Ok(());
        }
        let mean = if sum.is_finite() {
            sum / n as f64
        } else {
            // Values near the largest float overflow the sum: average them
            // one at a time instead.
            finite().enumerate().fold(0.0, |mean, (i, x)| {
                let k = (i + 1) as f64;
                mean * (i as f64 / k) + x / k
            })
        };
        let m2 = finite().map(|x| (x - mean) * (x - mean)).sum();
        self.combine(n, mean, m2);
        Ok(())
    }

    pub(super) fn update_extremes(&mut self, array: &ArrayRef) -> Result<()> {
        extremes(array, &mut self.min, &mut self.max)
    }

    /// The statistics, and the most frequent values (when asked for) as
    /// (a row holding it, count), for the caller to read (none when no
    /// value is there twice). In exact mode `full` is the column's full
    /// pass.
    /// `progress` gets the fraction of the numbers sorted on disk, when
    /// they are, and returns `false` to cancel.
    pub(super) fn finish(
        mut self,
        full: Option<Full>,
        progress: &mut dyn FnMut(f32) -> bool,
    ) -> Result<(ColumnStats, Vec<(u64, u64)>)> {
        let top = if self.options.top_values {
            TOP_VALUES
        } else {
            0
        };
        let (distinct, distinct_estimated) = match (&full, &self.distinct) {
            (Some(full), _) if self.hashable() => (Some(full.distinct), false),
            (_, Some(d)) => (Some(d.count_distinct()), d.estimated()),
            _ => (None, false),
        };
        let sampled_counts = self.distinct.as_ref().is_some_and(Distinct::sampled_counts);
        let frequent = match (&full, self.distinct.take()) {
            (Some(full), _) => full.most_frequent.clone(),
            (None, Some(d)) if top > 0 => d.most_frequent(top),
            _ => Vec::new(),
        };
        let most_frequent = match frequent {
            rows if rows.first().is_some_and(|(_, count)| *count > 1) => rows,
            _ => Vec::new(),
        };
        let std_dev = (self.n > 1).then(|| (self.m2 / (self.n - 1) as f64).sqrt());
        let (mean, std_dev) = match self.moments {
            _ if self.n == 0 => (None, None),
            Moments::None => (None, None),
            Moments::Numbers => (Some(float_value(self.mean)), std_dev.map(float_value)),
            Moments::Temporal => (
                temporal_value(self.mean, &self.data_type).ok(),
                std_dev.and_then(|s| duration_value(s, &self.data_type).ok()),
            ),
        };
        let number = |v: &Option<ArrayRef>| -> Option<f64> {
            let v = v.as_ref()?;
            let v = match self.moments {
                Moments::Temporal => underlying(v).ok()?,
                _ => v.clone(),
            };
            let v = cast(&v, &DataType::Float64).ok()?;
            Some(v.as_primitive::<arrow::datatypes::Float64Type>().value(0))
        };
        let range = number(&self.min).zip(number(&self.max));
        let want_distribution = self.options.distribution && self.moments != Moments::None;
        // Quartiles (and the distribution) from every value in exact mode
        // (sorted on disk when they don't fit memory), else from the sample.
        let mut numbers = full.map(|full| full.values);
        if let Some(numbers) = &mut numbers {
            numbers.sort(progress)?;
        }
        let ([low, median, high], distribution, sampled) = match numbers {
            Some(mut numbers) if numbers.on_disk() => {
                let mut at = |q| numbers.quantile(q, Interpolation::Linear);
                let quartiles = [at(0.25)?, at(0.5)?, at(0.75)?];
                let extremes = at(0.0)?.zip(at(1.0)?);
                let distribution = match (want_distribution, extremes, quartiles) {
                    (true, Some(extremes), [Some(a), Some(b), Some(c)]) => {
                        let len = numbers.len();
                        let mut each = |f: &mut dyn FnMut(&[f64])| numbers.for_each(f);
                        let values = Values {
                            each: &mut each,
                            len,
                            extremes,
                            quartiles: [a, b, c],
                        };
                        shape(values, len as u64, false, range)?
                    }
                    _ => None,
                };
                (quartiles, distribution, false)
            }
            numbers => {
                let (mut values, seen, sorted) = match numbers {
                    Some(numbers) => {
                        let values = numbers.into_memory().unwrap_or_default();
                        let seen = values.len() as u64;
                        (values, seen, false)
                    }
                    None => {
                        let (values, seen) =
                            self.sample.take().map(Sample::finish).unwrap_or_default();
                        (values, seen, true)
                    }
                };
                let sampled = seen > values.len() as u64;
                let sorted = sorted || {
                    if want_distribution {
                        values.sort_unstable_by(f64::total_cmp);
                    }
                    want_distribution
                };
                let distribution = want_distribution
                    .then(|| distribution(&values, seen, sampled, range))
                    .flatten();
                let mut at = |p: f64| match sorted {
                    true => quantile(&values, p),
                    false => quantile_unsorted(&mut values, p),
                };
                ([at(0.25), at(0.5), at(0.75)], distribution, sampled)
            }
        };
        let value = |x: f64| match self.moments {
            Moments::Temporal => temporal_value(x, &self.data_type).ok(),
            _ => Some(float_value(x)),
        };
        let quartiles = (|| {
            Some(Quartiles {
                low: value(low?)?,
                median: value(median?)?,
                high: value(high?)?,
                estimated: sampled,
            })
        })();
        let text_lengths = self.lengths.filter(|l| l.n > 0).map(|l| TextLengths {
            min: l.min,
            max: l.max,
            mean: l.sum as f64 / l.n as f64,
        });
        let stats = ColumnStats {
            type_name: type_name(&self.data_type),
            count: self.count,
            nulls: self.nulls,
            distinct,
            distinct_estimated,
            min: self.min,
            max: self.max,
            mean,
            std_dev,
            text_lengths,
            quartiles,
            distribution,
            top_values: Vec::new(),
            top_estimated: sampled_counts && !most_frequent.is_empty(),
            column: self.column,
        };
        Ok((stats, most_frequent))
    }
}

/// Whether min and max mean something for this type: numbers, dates,
/// times and durations.
fn has_range(data_type: &DataType) -> bool {
    match data_type {
        DataType::Dictionary(_, values) => has_range(values),
        t => t.is_numeric() || t.is_temporal(),
    }
}

/// The smallest and largest valid values of `array` as one-value arrays,
/// for text and number arrays; `None` for other types (or no valid values).
fn batch_extremes(array: &ArrayRef) -> Option<(ArrayRef, ArrayRef)> {
    use arrow::array::{AsArray, StringArray};
    use arrow::compute::{max, max_string, min, min_string};
    macro_rules! primitive {
        ($t:ty) => {{
            let values = array.as_primitive::<$t>();
            let (low, high) = (min(values)?, max(values)?);
            let one = |v| -> ArrayRef {
                std::sync::Arc::new(
                    arrow::array::PrimitiveArray::<$t>::from(vec![v])
                        .with_data_type(array.data_type().clone()),
                )
            };
            Some((one(low), one(high)))
        }};
    }
    use arrow::datatypes::*;
    match array.data_type() {
        DataType::Utf8 => {
            let values = array.as_string::<i32>();
            let (low, high) = (min_string(values)?, max_string(values)?);
            Some((
                std::sync::Arc::new(StringArray::from(vec![low])),
                std::sync::Arc::new(StringArray::from(vec![high])),
            ))
        }
        DataType::Int8 => primitive!(Int8Type),
        DataType::Int16 => primitive!(Int16Type),
        DataType::Int32 => primitive!(Int32Type),
        DataType::Int64 => primitive!(Int64Type),
        DataType::UInt8 => primitive!(UInt8Type),
        DataType::UInt16 => primitive!(UInt16Type),
        DataType::UInt32 => primitive!(UInt32Type),
        DataType::UInt64 => primitive!(UInt64Type),
        DataType::Date32 => primitive!(Date32Type),
        DataType::Date64 => primitive!(Date64Type),
        DataType::Timestamp(TimeUnit::Second, _) => primitive!(TimestampSecondType),
        DataType::Timestamp(TimeUnit::Millisecond, _) => primitive!(TimestampMillisecondType),
        DataType::Timestamp(TimeUnit::Microsecond, _) => primitive!(TimestampMicrosecondType),
        DataType::Timestamp(TimeUnit::Nanosecond, _) => primitive!(TimestampNanosecondType),
        _ => None,
    }
}

fn is_numeric(t: &DataType) -> bool {
    t.is_integer()
        || t.is_floating()
        || matches!(
            t,
            DataType::Decimal32(..)
                | DataType::Decimal64(..)
                | DataType::Decimal128(..)
                | DataType::Decimal256(..)
        )
}

fn moments_of(data_type: &DataType) -> Moments {
    if is_numeric(data_type) {
        Moments::Numbers
    } else if data_type.is_temporal() {
        Moments::Temporal
    } else {
        Moments::None
    }
}

/// Lowers `min` and raises `max` (one value each) to `array`'s extremes.
pub(super) fn extremes(
    array: &ArrayRef,
    min: &mut Option<ArrayRef>,
    max: &mut Option<ArrayRef>,
) -> Result<()> {
    let options = SortOptions::default();
    // Text and numbers: Arrow's kernels find the batch's extremes; other
    // types compare value by value.
    if let Some((low, high)) = batch_extremes(array) {
        let keep = |current: &Option<ArrayRef>, candidate: ArrayRef, want_less: bool| {
            let Some(current) = current else {
                return Ok::<_, Error>(Some(candidate));
            };
            let order = make_comparator(candidate.as_ref(), current.as_ref(), options)?(0, 0);
            let better = if want_less {
                order.is_lt()
            } else {
                order.is_gt()
            };
            Ok(Some(if better { candidate } else { current.clone() }))
        };
        *min = keep(min, low, true)?;
        *max = keep(max, high, false)?;
        return Ok(());
    }
    let compare = make_comparator(array.as_ref(), array.as_ref(), options)?;
    let mut low: Option<usize> = None;
    let mut high: Option<usize> = None;
    for i in (0..array.len()).filter(|&i| array.is_valid(i)) {
        if low.is_none_or(|l| compare(i, l).is_lt()) {
            low = Some(i);
        }
        if high.is_none_or(|h| compare(i, h).is_gt()) {
            high = Some(i);
        }
    }
    let pick = |current: &Option<ArrayRef>, candidate: Option<usize>, want_less: bool| {
        let Some(c) = candidate else {
            return Ok(current.clone());
        };
        let candidate = array.slice(c, 1);
        let Some(current) = current else {
            return Ok(Some(candidate));
        };
        let order = make_comparator(candidate.as_ref(), current.as_ref(), options)?(0, 0);
        let better = if want_less {
            order.is_lt()
        } else {
            order.is_gt()
        };
        Ok::<_, Error>(Some(if better { candidate } else { current.clone() }))
    };
    *min = pick(min, low, true)?;
    *max = pick(max, high, false)?;
    Ok(())
}

/// `array`'s values as floats, for mean, spread and quartiles: numbers as
/// they are, dates and times as their underlying numbers. `None` for other
/// types.
pub(super) fn as_numbers(array: &ArrayRef) -> Result<Option<ArrayRef>> {
    Ok(match moments_of(array.data_type()) {
        Moments::Numbers => Some(cast(array, &DataType::Float64)?),
        Moments::Temporal => Some(cast(&underlying(array)?, &DataType::Float64)?),
        Moments::None => None,
    })
}

/// A temporal array's underlying numbers (days, seconds, … since its
/// origin) as 64-bit integers.
fn underlying(array: &ArrayRef) -> Result<ArrayRef> {
    Ok(match cast(array, &DataType::Int64) {
        Ok(ints) => ints,
        Err(_) => cast(&cast(array, &DataType::Int32)?, &DataType::Int64)?,
    })
}

fn float_value(x: f64) -> ArrayRef {
    Arc::new(Float64Array::from(vec![x]))
}

/// The value of `data_type` whose underlying number is `x` (rounded).
fn temporal_value(x: f64, data_type: &DataType) -> Result<ArrayRef> {
    let x = x.round();
    let ints: ArrayRef = match data_type {
        DataType::Date32 | DataType::Time32(_) => Arc::new(Int32Array::from(vec![x as i32])),
        _ => Arc::new(Int64Array::from(vec![x as i64])),
    };
    Ok(cast(&ints, data_type)?)
}

/// A spread of `x` underlying units of `data_type`, as a duration.
fn duration_value(x: f64, data_type: &DataType) -> Result<ArrayRef> {
    let (unit, scale) = match data_type {
        DataType::Date32 => (TimeUnit::Second, 86_400.0),
        DataType::Date64 => (TimeUnit::Millisecond, 1.0),
        DataType::Timestamp(unit, _)
        | DataType::Time32(unit)
        | DataType::Time64(unit)
        | DataType::Duration(unit) => (*unit, 1.0),
        _ => return Err(invalid!(ExpectedNumbers)),
    };
    let ints: ArrayRef = Arc::new(Int64Array::from(vec![(x * scale).round() as i64]));
    Ok(cast(&ints, &DataType::Duration(unit))?)
}

/// Adds the length in characters of each text value of `array`.
fn add_lengths(array: &ArrayRef, lengths: &mut Lengths) -> Result<()> {
    let strings = cast(array, &DataType::Utf8)?;
    for value in strings.as_string::<i32>().iter().flatten() {
        lengths.add(value.chars().count() as u64);
    }
    Ok(())
}
