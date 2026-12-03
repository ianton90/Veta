//! `+` and `-` with dates, times and durations (decision 86): a date or
//! time plus or minus a duration, the duration between two of them, and
//! durations added together.
//!
//! Calendar durations (`years` … `days`, an Arrow interval) move the wall
//! clock: 31 January + 1 month is the last day of February, and a day
//! across a clock change keeps the time. Exact durations (`hours`,
//! `minutes`, `seconds`, an Arrow duration) move the instant.

use std::sync::Arc;

use arrow::array::{
    Array, ArrayRef, AsArray, DurationMicrosecondArray, IntervalMonthDayNanoArray, new_null_array,
};
use arrow::compute::cast;
use arrow::datatypes::{
    DataType, DurationMicrosecondType, IntervalMonthDayNano, IntervalMonthDayNanoType,
    IntervalUnit, TimeUnit,
};

use super::calendar::{Civil, from_instants, from_wall, instants, wall, wall_of};
use crate::error::Result;

/// What a value is, for arithmetic.
#[derive(Debug, Clone, Copy, PartialEq)]
enum K {
    Date,
    Time,
    Calendar,
    Exact,
    Null,
    Other,
}

fn kind(t: &DataType) -> K {
    match t {
        DataType::Date32 | DataType::Date64 => K::Date,
        DataType::Timestamp(..) => K::Time,
        DataType::Interval(_) => K::Calendar,
        DataType::Duration(_) => K::Exact,
        DataType::Null => K::Null,
        _ => K::Other,
    }
}

pub(crate) fn calendar_type() -> DataType {
    DataType::Interval(IntervalUnit::MonthDayNano)
}

pub(crate) fn exact_type() -> DataType {
    DataType::Duration(TimeUnit::Microsecond)
}

fn micro_time() -> DataType {
    DataType::Timestamp(TimeUnit::Microsecond, None)
}

/// The type of `a + b` (or `a - b`) when either is a date, time or
/// duration; `None` when neither is, or they don't go together.
pub(crate) fn arith_type(sub: bool, a: &DataType, b: &DataType) -> Option<DataType> {
    use K::*;
    let (ka, kb) = (kind(a), kind(b));
    if ![ka, kb]
        .iter()
        .any(|k| matches!(k, Date | Time | Calendar | Exact))
    {
        return None;
    }
    Some(match (ka, kb) {
        (Date | Time | Calendar | Exact, Null) => a.clone(),
        (Null, Calendar | Exact) => b.clone(),
        (Null, Date | Time) if !sub => b.clone(),
        (Date | Time, Calendar) => a.clone(),
        (Calendar, Date | Time) if !sub => b.clone(),
        (Date, Exact) => micro_time(),
        (Exact, Date) if !sub => micro_time(),
        (Time, Exact) => a.clone(),
        (Exact, Time) if !sub => b.clone(),
        (Date | Time, Date | Time) if sub => exact_type(),
        (Calendar, Calendar) => calendar_type(),
        (Exact, Exact) => exact_type(),
        _ => return None,
    })
}

/// `a + b` or `a - b`, of type `t` ([`arith_type`]).
pub(crate) fn arith(sub: bool, a: &ArrayRef, b: &ArrayRef, t: &DataType) -> Result<ArrayRef> {
    use K::*;
    let sign = if sub { -1 } else { 1 };
    let (ka, kb) = (kind(a.data_type()), kind(b.data_type()));
    if ka == Null || kb == Null {
        return Ok(new_null_array(t, a.len()));
    }
    Ok(match (ka, kb) {
        (Date | Time, Calendar) => move_calendar(a, b, sign, t)?,
        (Calendar, Date | Time) => move_calendar(b, a, 1, t)?,
        (Date | Time, Exact) => move_exact(a, b, sign, t)?,
        (Exact, Date | Time) => move_exact(b, a, 1, t)?,
        (Date | Time, Date | Time) => {
            let (a, b) = (instants(a)?, instants(b)?);
            Arc::new(DurationMicrosecondArray::from_iter(
                a.into_iter().zip(b).map(|(a, b)| a?.checked_sub(b?)),
            ))
        }
        (Calendar, Calendar) => {
            let (a, b) = (calendars(a)?, calendars(b)?);
            Arc::new(IntervalMonthDayNanoArray::from_iter(
                a.iter().zip(b.iter()).map(|(a, b)| {
                    let (a, b) = (a?, b?);
                    Some(IntervalMonthDayNano::new(
                        a.months.checked_add(sign as i32 * b.months)?,
                        a.days.checked_add(sign as i32 * b.days)?,
                        a.nanoseconds.checked_add(sign * b.nanoseconds)?,
                    ))
                }),
            ))
        }
        _ => {
            let (a, b) = (exacts(a)?, exacts(b)?);
            Arc::new(DurationMicrosecondArray::from_iter(
                a.iter()
                    .zip(b.iter())
                    .map(|(a, b)| a?.checked_add(sign.checked_mul(b?)?)),
            ))
        }
    })
}

fn calendars(array: &ArrayRef) -> Result<arrow::array::IntervalMonthDayNanoArray> {
    Ok(cast(array, &calendar_type())?
        .as_primitive::<IntervalMonthDayNanoType>()
        .clone())
}

fn exacts(array: &ArrayRef) -> Result<DurationMicrosecondArray> {
    Ok(cast(array, &exact_type())?
        .as_primitive::<DurationMicrosecondType>()
        .clone())
}

/// `x` moved by calendar durations `by` times `sign`, on the wall clock.
fn move_calendar(x: &ArrayRef, by: &ArrayRef, sign: i64, t: &DataType) -> Result<ArrayRef> {
    let by = calendars(by)?;
    let moved = wall(x)?
        .into_iter()
        .zip(by.iter())
        .map(|(x, by)| {
            let (x, by) = (Civil::of(x?), by?);
            let months = i64::from(by.months) * sign;
            let at = wall_of(x.year, i64::from(x.month) + months, x.day, x.time)?;
            let days = (i64::from(by.days) * sign).checked_mul(super::calendar::US_PER_DAY)?;
            at.checked_add(days)?
                .checked_add(by.nanoseconds / 1000 * sign)
        })
        .collect();
    from_wall(moved, t)
}

/// `x` moved by exact durations `by` times `sign`, as instants.
fn move_exact(x: &ArrayRef, by: &ArrayRef, sign: i64, t: &DataType) -> Result<ArrayRef> {
    let by = exacts(by)?;
    let moved = instants(x)?
        .into_iter()
        .zip(by.iter())
        .map(|(x, by)| x?.checked_add(by?.checked_mul(sign)?))
        .collect();
    from_instants(moved, t)
}
