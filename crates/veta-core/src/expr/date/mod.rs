//! Date and time functions (decision 86): parts, building dates,
//! durations (used with `+` and `-`), differences, periods, formatting and
//! time zones.
//!
//! ```no_run
//! # use veta_core::expr::{col, date};
//! # use veta_core::expr::date::{Unit, WeekStart};
//! let due = col("invoiced") + date::months(1);
//! let age = date::diff(col("born"), date::today(), Unit::Year);
//! let weekday = date::weekday(col("day"), WeekStart::Monday);
//! let local = date::to_timezone(col("at"), "Europe/Madrid");
//! ```
//!
//! Dates are worked on as the wall clock shows them, in their time zone;
//! times without a zone are read as UTC where an instant is needed
//! (`to_timezone`, `end - start`). Working days are out of scope.

mod arith;
mod calendar;

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use arrow::array::{
    Array, ArrayRef, BooleanArray, Date32Array, DurationMicrosecondArray, Int64Array,
    IntervalMonthDayNanoArray, StringArray, TimestampMicrosecondArray,
};
use arrow::datatypes::{DataType, IntervalMonthDayNano, TimeUnit};

use super::types::{decimals, is_number, is_whole, whole};
use super::{Eval, Expr, Function};
use crate::display::type_name;
use crate::error::{Error, Result, invalid};
use calendar::{
    Civil, US_PER_DAY, US_PER_SECOND, days_from_civil, days_in_month as month_days, from_instants,
    from_wall, instants, is_date, is_leap, wall, wall_of, zone,
};

pub(super) use arith::{arith, arith_type};

/// Which day weeks start on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeekStart {
    /// ISO 8601: Monday is day 1; week 1 holds the year's first Thursday.
    Monday,
    /// The US and Excel count: Sunday is day 1; week 1 holds 1 January.
    Sunday,
}

/// A unit of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Year,
    Quarter,
    Month,
    /// Weeks start on Monday.
    Week,
    Day,
    Hour,
    Minute,
    Second,
}

/// An error unless `t` is a date or a time.
pub(super) fn needs_date(function: &str, t: &DataType) -> Error {
    invalid!(
        FormulaNeedsDateTime,
        what = function,
        data_type = type_name(t)
    )
}

fn check_date(function: &str, t: &DataType) -> Result<()> {
    match is_date(t) || *t == DataType::Null {
        true => Ok(()),
        false => Err(needs_date(function, t)),
    }
}

fn check_whole(function: &str, t: &DataType) -> Result<()> {
    match is_whole(t) || *t == DataType::Null {
        true => Ok(()),
        false => Err(invalid!(
            FormulaNeedsWholeNumber,
            what = function,
            data_type = type_name(t)
        )),
    }
}

fn unit_text(unit: Unit) -> String {
    super::formula::quoted(match unit {
        Unit::Year => "year",
        Unit::Quarter => "quarter",
        Unit::Month => "month",
        Unit::Week => "week",
        Unit::Day => "day",
        Unit::Hour => "hour",
        Unit::Minute => "minute",
        Unit::Second => "second",
    })
}

// Parts.

#[derive(Debug, Clone, Copy, PartialEq)]
enum P {
    Year,
    Quarter,
    Month,
    Week(WeekStart),
    Day,
    Weekday(WeekStart),
    DayOfYear,
    Hour,
    Minute,
    Second,
    DaysInMonth,
    IsLeapYear,
}

#[derive(Debug)]
struct Part(P);

impl Part {
    fn of(&self, c: Civil) -> i64 {
        match self.0 {
            P::Year => c.year,
            P::Quarter => (i64::from(c.month) - 1) / 3 + 1,
            P::Month => i64::from(c.month),
            P::Day => i64::from(c.day),
            P::DayOfYear => c.day_of_year(),
            P::Hour => c.time / (3600 * US_PER_SECOND),
            P::Minute => c.time / (60 * US_PER_SECOND) % 60,
            P::Second => c.time / US_PER_SECOND % 60,
            P::DaysInMonth => i64::from(month_days(c.year, c.month)),
            P::IsLeapYear => i64::from(is_leap(c.year)),
            P::Weekday(WeekStart::Monday) => c.weekday() + 1,
            P::Weekday(WeekStart::Sunday) => (c.weekday() + 1) % 7 + 1,
            P::Week(WeekStart::Monday) => iso_week(c),
            P::Week(WeekStart::Sunday) => {
                let jan_1 = Civil::of(days_from_civil(c.year, 1, 1) * US_PER_DAY);
                let jan_1_from_sunday = (jan_1.weekday() + 1) % 7;
                (c.day_of_year() - 1 + jan_1_from_sunday) / 7 + 1
            }
        }
    }
}

/// The ISO 8601 week, 1 to 53.
fn iso_week(c: Civil) -> i64 {
    let weeks_in = |year: i64| {
        let jan_1 = Civil::of(days_from_civil(year, 1, 1) * US_PER_DAY).weekday();
        match jan_1 == 3 || (jan_1 == 2 && is_leap(year)) {
            true => 53,
            false => 52,
        }
    };
    let week = (c.day_of_year() - (c.weekday() + 1) + 10) / 7;
    match week {
        0 => weeks_in(c.year - 1),
        w if w > weeks_in(c.year) => 1,
        w => w,
    }
}

impl Function for Part {
    fn formula(&self, args: &[String]) -> Option<String> {
        let start = match self.0 {
            P::Week(start) | P::Weekday(start) => start,
            _ => return Some(super::formula::call(self.name(), args)),
        };
        let start = match start {
            WeekStart::Monday => "\"monday\"",
            WeekStart::Sunday => "\"sunday\"",
        };
        Some(super::formula::call(
            self.name(),
            &[args[0].clone(), start.into()],
        ))
    }

    fn name(&self) -> &str {
        match self.0 {
            P::Year => "year",
            P::Quarter => "quarter",
            P::Month => "month",
            P::Week(_) => "week",
            P::Day => "day",
            P::Weekday(_) => "weekday",
            P::DayOfYear => "day_of_year",
            P::Hour => "hour",
            P::Minute => "minute",
            P::Second => "second",
            P::DaysInMonth => "days_in_month",
            P::IsLeapYear => "is_leap_year",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        check_date(self.name(), &args[0])?;
        Ok(match self.0 {
            P::IsLeapYear => DataType::Boolean,
            _ => DataType::Int64,
        })
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let values = wall(&args[0])?
            .into_iter()
            .map(|w| w.map(|w| self.of(Civil::of(w))));
        Ok(match self.0 {
            P::IsLeapYear => Arc::new(values.map(|v| v.map(|v| v == 1)).collect::<BooleanArray>()),
            _ => Arc::new(values.collect::<Int64Array>()),
        })
    }
}

fn part(p: P, x: impl Into<Expr>) -> Expr {
    Expr::call(Part(p), vec![x.into()])
}

/// The year.
pub fn year(x: impl Into<Expr>) -> Expr {
    part(P::Year, x)
}

/// The quarter, 1 to 4.
pub fn quarter(x: impl Into<Expr>) -> Expr {
    part(P::Quarter, x)
}

/// The month, 1 to 12.
pub fn month(x: impl Into<Expr>) -> Expr {
    part(P::Month, x)
}

/// The week of the year, counted as `start` says.
pub fn week(x: impl Into<Expr>, start: WeekStart) -> Expr {
    part(P::Week(start), x)
}

/// The day of the month.
pub fn day(x: impl Into<Expr>) -> Expr {
    part(P::Day, x)
}

/// The day of the week, 1 to 7, from `start`.
pub fn weekday(x: impl Into<Expr>, start: WeekStart) -> Expr {
    part(P::Weekday(start), x)
}

/// The day of the year, from 1.
pub fn day_of_year(x: impl Into<Expr>) -> Expr {
    part(P::DayOfYear, x)
}

/// The hour, 0 to 23.
pub fn hour(x: impl Into<Expr>) -> Expr {
    part(P::Hour, x)
}

/// The minute, 0 to 59.
pub fn minute(x: impl Into<Expr>) -> Expr {
    part(P::Minute, x)
}

/// The second, 0 to 59 (whole).
pub fn second(x: impl Into<Expr>) -> Expr {
    part(P::Second, x)
}

/// The number of days in the month.
pub fn days_in_month(x: impl Into<Expr>) -> Expr {
    part(P::DaysInMonth, x)
}

/// Whether the year has 29 February.
pub fn is_leap_year(x: impl Into<Expr>) -> Expr {
    part(P::IsLeapYear, x)
}

// Building.

#[derive(Debug)]
struct Make {
    time: bool,
}

impl Function for Make {
    fn formula(&self, args: &[String]) -> Option<String> {
        let name = match self.time {
            true => "datetime",
            false => "date",
        };
        Some(super::formula::call(name, args))
    }

    fn name(&self) -> &str {
        match self.time {
            true => "datetime",
            false => "date",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        for (i, t) in args.iter().enumerate() {
            match i {
                5 if is_number(t) || *t == DataType::Null => {}
                _ => check_whole(self.name(), t)?,
            }
        }
        Ok(match self.time {
            true => DataType::Timestamp(TimeUnit::Microsecond, None),
            false => DataType::Date32,
        })
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let parts = args[..args.len().min(5)]
            .iter()
            .map(whole)
            .collect::<Result<Vec<_>>>()?;
        let seconds = match self.time {
            true => Some(decimals(&args[5])?),
            false => None,
        };
        let get = |a: &Int64Array, i: usize| a.is_valid(i).then(|| a.value(i));
        let values: Vec<Option<i64>> = (0..at.rows)
            .map(|i| {
                let (y, m, d) = (get(&parts[0], i)?, get(&parts[1], i)?, get(&parts[2], i)?);
                let (m, d) = (u32::try_from(m).ok()?, u32::try_from(d).ok()?);
                if !(1..=12).contains(&m) || d < 1 || d > month_days(y, m) {
                    return None;
                }
                let day = days_from_civil(y, m, d).checked_mul(US_PER_DAY)?;
                let Some(seconds) = &seconds else {
                    return Some(day);
                };
                let (h, mi) = (get(&parts[3], i)?, get(&parts[4], i)?);
                let s = seconds.is_valid(i).then(|| seconds.value(i))?;
                if !(0..24).contains(&h) || !(0..60).contains(&mi) || !(0.0..60.0).contains(&s) {
                    return None;
                }
                let time = (h * 3600 + mi * 60) * US_PER_SECOND + (s * 1e6).round() as i64;
                day.checked_add(time)
            })
            .collect();
        let result = from_wall(values, &self.data_type(&[])?)?;
        at.check(self.name(), args, &result)?;
        Ok(result)
    }
}

/// The date `year`-`month`-`day` (null if there is none).
pub fn date(year: impl Into<Expr>, month: impl Into<Expr>, day: impl Into<Expr>) -> Expr {
    Expr::call(
        Make { time: false },
        vec![year.into(), month.into(), day.into()],
    )
}

/// The date and time (no time zone); `second` may have decimals.
pub fn datetime(
    year: impl Into<Expr>,
    month: impl Into<Expr>,
    day: impl Into<Expr>,
    hour: impl Into<Expr>,
    minute: impl Into<Expr>,
    second: impl Into<Expr>,
) -> Expr {
    Expr::call(
        Make { time: true },
        vec![
            year.into(),
            month.into(),
            day.into(),
            hour.into(),
            minute.into(),
            second.into(),
        ],
    )
}

/// Today or now: taken once when the step runs (so replays may differ).
#[derive(Debug)]
struct Now {
    date: bool,
}

impl Function for Now {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        match self.date {
            true => "today",
            false => "now",
        }
    }

    fn data_type(&self, _args: &[DataType]) -> Result<DataType> {
        Ok(match self.date {
            true => DataType::Date32,
            false => DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into())),
        })
    }

    /// Once for the whole step, so every row gets the same moment.
    fn whole_column(&self) -> bool {
        true
    }

    fn eval(&self, _args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let micros = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_micros() as i64);
        Ok(match self.date {
            true => Arc::new(Date32Array::from(vec![(micros / US_PER_DAY) as i32])),
            false => Arc::new(TimestampMicrosecondArray::from(vec![micros]).with_timezone("UTC")),
        })
    }
}

/// Today's date (in UTC).
pub fn today() -> Expr {
    Expr::call(Now { date: true }, vec![])
}

/// This moment, in UTC (see [`to_timezone`]).
pub fn now() -> Expr {
    Expr::call(Now { date: false }, vec![])
}

// Durations.

#[derive(Debug)]
struct Span(Unit);

impl Function for Span {
    fn formula(&self, args: &[String]) -> Option<String> {
        match self.0 {
            Unit::Quarter => None,
            _ => Some(super::formula::call(self.name(), args)),
        }
    }

    fn name(&self) -> &str {
        match self.0 {
            Unit::Year => "years",
            Unit::Quarter => "quarters",
            Unit::Month => "months",
            Unit::Week => "weeks",
            Unit::Day => "days",
            Unit::Hour => "hours",
            Unit::Minute => "minutes",
            Unit::Second => "seconds",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        match self.0 {
            Unit::Hour | Unit::Minute | Unit::Second => {
                if !is_number(&args[0]) && args[0] != DataType::Null {
                    return Err(super::types::needs_number(self.name(), &args[0]));
                }
                Ok(arith::exact_type())
            }
            _ => {
                check_whole(self.name(), &args[0])?;
                Ok(arith::calendar_type())
            }
        }
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let result: ArrayRef = match self.0 {
            Unit::Hour | Unit::Minute | Unit::Second => {
                let seconds = match self.0 {
                    Unit::Hour => 3600.0,
                    Unit::Minute => 60.0,
                    _ => 1.0,
                };
                Arc::new(DurationMicrosecondArray::from_iter(
                    decimals(&args[0])?.iter().map(|n| {
                        let us = (n? * seconds * 1e6).round();
                        (us.abs() < 9.2e18).then_some(us as i64)
                    }),
                ))
            }
            unit => Arc::new(IntervalMonthDayNanoArray::from_iter(
                whole(&args[0])?.iter().map(|n| {
                    let n = i32::try_from(n?).ok()?;
                    Some(match unit {
                        Unit::Year => IntervalMonthDayNano::new(n.checked_mul(12)?, 0, 0),
                        Unit::Quarter => IntervalMonthDayNano::new(n.checked_mul(3)?, 0, 0),
                        Unit::Month => IntervalMonthDayNano::new(n, 0, 0),
                        Unit::Week => IntervalMonthDayNano::new(0, n.checked_mul(7)?, 0),
                        _ => IntervalMonthDayNano::new(0, n, 0),
                    })
                }),
            )),
        };
        at.check(self.name(), args, &result)?;
        Ok(result)
    }
}

fn span(unit: Unit, n: impl Into<Expr>) -> Expr {
    Expr::call(Span(unit), vec![n.into()])
}

/// `n` years, to add to or subtract from dates (clamped to the month's
/// end: 29 February + 1 year is 28 February).
pub fn years(n: impl Into<Expr>) -> Expr {
    span(Unit::Year, n)
}

/// `n` months (31 January + 1 month is the last day of February).
pub fn months(n: impl Into<Expr>) -> Expr {
    span(Unit::Month, n)
}

/// `n` weeks.
pub fn weeks(n: impl Into<Expr>) -> Expr {
    span(Unit::Week, n)
}

/// `n` days (on the wall clock: across a clock change the time stays).
pub fn days(n: impl Into<Expr>) -> Expr {
    span(Unit::Day, n)
}

/// `n` hours (exact; decimals allowed).
pub fn hours(n: impl Into<Expr>) -> Expr {
    span(Unit::Hour, n)
}

/// `n` minutes.
pub fn minutes(n: impl Into<Expr>) -> Expr {
    span(Unit::Minute, n)
}

/// `n` seconds.
pub fn seconds(n: impl Into<Expr>) -> Expr {
    span(Unit::Second, n)
}

// Differences and periods.

#[derive(Debug)]
struct Diff(Unit);

impl Function for Diff {
    fn formula(&self, args: &[String]) -> Option<String> {
        let mut all = args.to_vec();
        all.push(unit_text(self.0));
        Some(super::formula::call("diff", &all))
    }

    fn name(&self) -> &str {
        "diff"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        for t in args {
            check_date("diff", t)?;
        }
        Ok(DataType::Int64)
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let (start, end) = (&args[0], &args[1]);
        let values: Vec<Option<i64>> = match self.0 {
            Unit::Hour | Unit::Minute | Unit::Second => {
                let unit = match self.0 {
                    Unit::Hour => 3600,
                    Unit::Minute => 60,
                    _ => 1,
                } * US_PER_SECOND;
                let (s, e) = (instants(start)?, instants(end)?);
                s.into_iter()
                    .zip(e)
                    .map(|(s, e)| Some(e?.checked_sub(s?)? / unit))
                    .collect()
            }
            Unit::Day | Unit::Week => {
                let unit = if self.0 == Unit::Week { 7 } else { 1 } * US_PER_DAY;
                let (s, e) = (wall(start)?, wall(end)?);
                s.into_iter()
                    .zip(e)
                    .map(|(s, e)| Some(e?.checked_sub(s?)? / unit))
                    .collect()
            }
            unit => {
                let per = match unit {
                    Unit::Year => 12,
                    Unit::Quarter => 3,
                    _ => 1,
                };
                let (s, e) = (wall(start)?, wall(end)?);
                s.into_iter()
                    .zip(e)
                    .map(|(s, e)| Some(whole_months(Civil::of(s?), Civil::of(e?)) / per))
                    .collect()
            }
        };
        let result: ArrayRef = Arc::new(Int64Array::from(values));
        at.check("diff", args, &result)?;
        Ok(result)
    }
}

/// Whole months from `s` to `e` (negative when `e` is earlier).
fn whole_months(s: Civil, e: Civil) -> i64 {
    let months = (e.year * 12 + i64::from(e.month)) - (s.year * 12 + i64::from(s.month));
    let (rest_s, rest_e) = ((s.day, s.time), (e.day, e.time));
    match months {
        m if m > 0 && rest_e < rest_s => m - 1,
        m if m < 0 && rest_e > rest_s => m + 1,
        m => m,
    }
}

/// Whole `unit`s from `start` to `end`, towards zero (`Unit::Year`: an
/// age; a month ends on the same day of the next month).
pub fn diff(start: impl Into<Expr>, end: impl Into<Expr>, unit: Unit) -> Expr {
    Expr::call(Diff(unit), vec![start.into(), end.into()])
}

#[derive(Debug)]
struct Period {
    unit: Unit,
    end: bool,
}

/// The wall clock at the start of `unit` holding `w`.
fn start_of_wall(w: i64, unit: Unit) -> Option<i64> {
    let c = Civil::of(w);
    let day = c.days * US_PER_DAY;
    let truncate = |by: i64| Some(w - w.rem_euclid(by * US_PER_SECOND));
    match unit {
        Unit::Year => wall_of(c.year, 1, 1, 0),
        Unit::Quarter => wall_of(c.year, (i64::from(c.month) - 1) / 3 * 3 + 1, 1, 0),
        Unit::Month => wall_of(c.year, i64::from(c.month), 1, 0),
        Unit::Week => Some(day - c.weekday() * US_PER_DAY),
        Unit::Day => Some(day),
        Unit::Hour => truncate(3600),
        Unit::Minute => truncate(60),
        Unit::Second => truncate(1),
    }
}

/// The wall clock at the start of the next `unit` after the one holding `w`.
fn next_wall(w: i64, unit: Unit) -> Option<i64> {
    let start = start_of_wall(w, unit)?;
    let c = Civil::of(start);
    match unit {
        Unit::Year => wall_of(c.year + 1, 1, 1, 0),
        Unit::Quarter => wall_of(c.year, i64::from(c.month) + 3, 1, 0),
        Unit::Month => wall_of(c.year, i64::from(c.month) + 1, 1, 0),
        Unit::Week => start.checked_add(7 * US_PER_DAY),
        Unit::Day => start.checked_add(US_PER_DAY),
        Unit::Hour => start.checked_add(3600 * US_PER_SECOND),
        Unit::Minute => start.checked_add(60 * US_PER_SECOND),
        Unit::Second => start.checked_add(US_PER_SECOND),
    }
}

impl Function for Period {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(
            self.name(),
            &[args[0].clone(), unit_text(self.unit)],
        ))
    }

    fn name(&self) -> &str {
        match self.end {
            true => "end_of",
            false => "start_of",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        check_date(self.name(), &args[0])?;
        Ok(args[0].clone())
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let x = &args[0];
        let is_day = matches!(x.data_type(), DataType::Date32 | DataType::Date64);
        let values = wall(x)?
            .into_iter()
            .map(|w| match (self.end, is_day) {
                (false, _) => start_of_wall(w?, self.unit),
                // A date's period ends on its last day.
                (true, true) => next_wall(w?, self.unit)?.checked_sub(US_PER_DAY),
                (true, false) => next_wall(w?, self.unit)?.checked_sub(1),
            })
            .collect();
        let result = from_wall(values, x.data_type())?;
        at.check(self.name(), args, &result)?;
        Ok(result)
    }
}

/// The start of the `unit` that holds `x` (weeks start on Monday).
pub fn start_of(x: impl Into<Expr>, unit: Unit) -> Expr {
    Expr::call(Period { unit, end: false }, vec![x.into()])
}

/// The end of the `unit` that holds `x`: its last day for dates, its last
/// microsecond for times.
pub fn end_of(x: impl Into<Expr>, unit: Unit) -> Expr {
    Expr::call(Period { unit, end: true }, vec![x.into()])
}

// Formatting.

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

#[derive(Debug)]
struct Format(String);

/// Checks `format`'s codes.
fn check_codes(format: &str) -> Result<()> {
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.next() {
                Some('Y' | 'y' | 'm' | 'd' | 'b' | 'B' | 'a' | 'A' | 'j' | 'H' | 'I' | 'p')
                | Some('M' | 'S' | 'f' | '%') => {}
                Some(other) => return Err(invalid!(FormatUnknownCode, code = other)),
                None => return Err(invalid!(FormatEndsWithPercent)),
            }
        }
    }
    Ok(())
}

/// `c` written as `format` says (codes already checked).
fn write(c: Civil, format: &str, out: &mut String) {
    use std::fmt::Write;
    let (month, weekday) = (MONTHS[c.month as usize - 1], WEEKDAYS[c.weekday() as usize]);
    let hour = c.time / (3600 * US_PER_SECOND);
    let mut chars = format.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        // Writing to a String can't fail.
        let _ = match chars.next() {
            Some('Y') => write!(out, "{:04}", c.year),
            Some('y') => write!(out, "{:02}", c.year.rem_euclid(100)),
            Some('m') => write!(out, "{:02}", c.month),
            Some('d') => write!(out, "{:02}", c.day),
            Some('b') => write!(out, "{}", &month[..3]),
            Some('B') => write!(out, "{month}"),
            Some('a') => write!(out, "{}", &weekday[..3]),
            Some('A') => write!(out, "{weekday}"),
            Some('j') => write!(out, "{:03}", c.day_of_year()),
            Some('H') => write!(out, "{hour:02}"),
            Some('I') => write!(out, "{:02}", (hour + 11) % 12 + 1),
            Some('p') => write!(out, "{}", if hour < 12 { "AM" } else { "PM" }),
            Some('M') => write!(out, "{:02}", c.time / (60 * US_PER_SECOND) % 60),
            Some('S') => write!(out, "{:02}", c.time / US_PER_SECOND % 60),
            Some('f') => write!(out, "{:06}", c.time % US_PER_SECOND),
            _ => write!(out, "%"),
        };
    }
}

impl Function for Format {
    fn formula(&self, args: &[String]) -> Option<String> {
        let format = super::formula::quoted(&self.0);
        Some(super::formula::call("format", &[args[0].clone(), format]))
    }

    fn name(&self) -> &str {
        "format"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        check_date("format", &args[0])?;
        check_codes(&self.0)?;
        Ok(DataType::Utf8)
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let mut text = String::new();
        let values: StringArray = wall(&args[0])?
            .into_iter()
            .map(|w| {
                text.clear();
                write(Civil::of(w?), &self.0, &mut text);
                Some(text.clone())
            })
            .collect();
        Ok(Arc::new(values))
    }
}

/// `x` as text, written as `format` says: `%Y` year, `%y` its last two
/// digits, `%m` month, `%d` day, `%b`/`%B` month name, `%a`/`%A` weekday
/// name, `%j` day of the year, `%H` hour, `%I` hour of 12 with `%p` AM/PM,
/// `%M` minute, `%S` second, `%f` microseconds, `%%` a `%`.
pub fn format(x: impl Into<Expr>, format: &str) -> Expr {
    Expr::call(Format(format.to_owned()), vec![x.into()])
}

// Time zones.

#[derive(Debug)]
struct Zone {
    zone: String,
    /// Read the wall clock as the zone's (else: show the same instant).
    set: bool,
}

impl Function for Zone {
    fn formula(&self, args: &[String]) -> Option<String> {
        let zone = super::formula::quoted(&self.zone);
        Some(super::formula::call(self.name(), &[args[0].clone(), zone]))
    }

    fn name(&self) -> &str {
        match self.set {
            true => "set_timezone",
            false => "to_timezone",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        check_date(self.name(), &args[0])?;
        zone(&self.zone)?;
        let unit = match &args[0] {
            DataType::Timestamp(unit, _) => *unit,
            _ => TimeUnit::Microsecond,
        };
        Ok(DataType::Timestamp(unit, Some(self.zone.as_str().into())))
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let x = &args[0];
        let t = self.data_type(&[x.data_type().clone()])?;
        let result = match self.set {
            true => from_wall(wall(x)?, &t)?,
            false => from_instants(instants(x)?, &t)?,
        };
        at.check(self.name(), args, &result)?;
        Ok(result)
    }
}

/// The same instant as the clock shows it in `zone` (`"Europe/Madrid"`,
/// `"+02:00"`); a time without a zone is read as UTC.
pub fn to_timezone(x: impl Into<Expr>, zone: &str) -> Expr {
    Expr::call(
        Zone {
            zone: zone.to_owned(),
            set: false,
        },
        vec![x.into()],
    )
}

/// The same wall-clock time, read as `zone`'s: null where the zone's clock
/// skips or repeats it.
pub fn set_timezone(x: impl Into<Expr>, zone: &str) -> Expr {
    Expr::call(
        Zone {
            zone: zone.to_owned(),
            set: true,
        },
        vec![x.into()],
    )
}
