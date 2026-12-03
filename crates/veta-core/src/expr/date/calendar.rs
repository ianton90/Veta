//! The calendar under the date functions: dates and times as microseconds,
//! either as the wall clock shows them (in their time zone) or as instants
//! (UTC), and back to Arrow's types.

use std::sync::Arc;

use arrow::array::temporal_conversions::as_datetime_with_timezone;
use arrow::array::timezone::Tz;
use arrow::array::{Array, ArrayRef, AsArray, Date32Array, Date64Array, TimestampMicrosecondArray};
use arrow::compute::cast;
use arrow::datatypes::{DataType, TimeUnit, TimestampMicrosecondType};

use crate::error::{Result, invalid};
pub(crate) use crate::transforms::cast::{days_from_civil, days_in_month};

pub(crate) const US_PER_SECOND: i64 = 1_000_000;
pub(crate) const US_PER_DAY: i64 = 86_400 * US_PER_SECOND;

/// Whether `t` is a date or a date and time.
pub(crate) fn is_date(t: &DataType) -> bool {
    matches!(
        t,
        DataType::Date32 | DataType::Date64 | DataType::Timestamp(..)
    )
}

/// The time zone `zone`, or why it isn't one.
pub(crate) fn zone(zone: &str) -> Result<Tz> {
    zone.parse::<Tz>()
        .map_err(|_| invalid!(FormulaBadTimezone, zone = zone))
}

/// The year, month and day of day `z` since 1970-01-01.
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

pub(crate) fn is_leap(year: i64) -> bool {
    days_in_month(year, 2) == 29
}

/// A wall-clock time, split.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Civil {
    pub(crate) year: i64,
    pub(crate) month: u32,
    pub(crate) day: u32,
    /// Days since 1970-01-01.
    pub(crate) days: i64,
    /// Microseconds since midnight.
    pub(crate) time: i64,
}

impl Civil {
    pub(crate) fn of(wall: i64) -> Civil {
        let days = wall.div_euclid(US_PER_DAY);
        let (year, month, day) = civil_from_days(days);
        Civil {
            year,
            month,
            day,
            days,
            time: wall.rem_euclid(US_PER_DAY),
        }
    }

    /// Day of the week, Monday 0 … Sunday 6.
    pub(crate) fn weekday(&self) -> i64 {
        (self.days + 3).rem_euclid(7)
    }

    /// Day of the year, from 1.
    pub(crate) fn day_of_year(&self) -> i64 {
        self.days - days_from_civil(self.year, 1, 1) + 1
    }
}

/// The wall clock of `year`-`month`-`day` plus `time` microseconds, with
/// the day clamped to the month's end.
pub(crate) fn wall_of(year: i64, month: i64, day: u32, time: i64) -> Option<i64> {
    let total = year.checked_mul(12)?.checked_add(month - 1)?;
    let (year, month) = (total.div_euclid(12), (total.rem_euclid(12) + 1) as u32);
    let day = day.min(days_in_month(year, month));
    days_from_civil(year, month, day)
        .checked_mul(US_PER_DAY)?
        .checked_add(time)
}

/// `array` as microseconds of `TimeUnit`-typed timestamps of zone `tz`.
fn micros(array: &ArrayRef, tz: Option<Arc<str>>) -> Result<TimestampMicrosecondArray> {
    let t = DataType::Timestamp(TimeUnit::Microsecond, tz);
    Ok(cast(array, &t)?
        .as_primitive::<TimestampMicrosecondType>()
        .clone())
}

/// Each value as the wall clock shows it, in microseconds since
/// 1970-01-01 (dates at midnight; times with a zone in that zone).
pub(crate) fn wall(array: &ArrayRef) -> Result<Vec<Option<i64>>> {
    Ok(match array.data_type() {
        DataType::Date32 => array
            .as_primitive::<arrow::datatypes::Date32Type>()
            .iter()
            .map(|d| i64::from(d?).checked_mul(US_PER_DAY))
            .collect(),
        DataType::Date64 => array
            .as_primitive::<arrow::datatypes::Date64Type>()
            .iter()
            .map(|d| d?.checked_mul(1000))
            .collect(),
        DataType::Timestamp(_, Some(tz)) => {
            let zone = zone(tz)?;
            micros(array, Some(tz.clone()))?
                .iter()
                .map(|v| {
                    let local = as_datetime_with_timezone::<TimestampMicrosecondType>(v?, zone)?;
                    Some(local.naive_local().and_utc().timestamp_micros())
                })
                .collect()
        }
        DataType::Timestamp(_, None) => micros(array, None)?.iter().collect(),
        DataType::Null => vec![None; array.len()],
        t => return Err(super::needs_date("date", t)),
    })
}

/// Each value as an instant, in microseconds since 1970-01-01 UTC (dates
/// and times without a zone read as UTC).
pub(crate) fn instants(array: &ArrayRef) -> Result<Vec<Option<i64>>> {
    match array.data_type() {
        DataType::Timestamp(_, tz) => Ok(micros(array, tz.clone())?.iter().collect()),
        _ => wall(array),
    }
}

/// Values of type `t` from wall-clock microseconds: dates take the day;
/// times with a zone are read in that zone, null where it skips or
/// repeats that time (a clock change).
pub(crate) fn from_wall(values: Vec<Option<i64>>, t: &DataType) -> Result<ArrayRef> {
    Ok(match t {
        DataType::Date32 => Arc::new(Date32Array::from_iter(
            values
                .into_iter()
                .map(|v| i32::try_from(v?.div_euclid(US_PER_DAY)).ok()),
        )),
        DataType::Date64 => Arc::new(Date64Array::from_iter(
            values
                .into_iter()
                .map(|v| Some(v?.div_euclid(US_PER_DAY) * 86_400_000)),
        )),
        DataType::Timestamp(_, _) => {
            let naive: ArrayRef = Arc::new(TimestampMicrosecondArray::from(values));
            // Arrow reads times without a zone as wall clock of `t`'s zone.
            cast(&naive, t)?
        }
        t => return Err(super::needs_date("date", t)),
    })
}

/// Values of timestamp type `t` from instants (UTC microseconds).
pub(crate) fn from_instants(values: Vec<Option<i64>>, t: &DataType) -> Result<ArrayRef> {
    let DataType::Timestamp(_, tz) = t else {
        return from_wall(values, t);
    };
    let at: ArrayRef =
        Arc::new(TimestampMicrosecondArray::from(values).with_timezone_opt(tz.clone()));
    Ok(cast(&at, t)?)
}
