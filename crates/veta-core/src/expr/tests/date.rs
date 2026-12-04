//! The `date` module.

use super::*;
use crate::expr::date::{self, Unit, WeekStart, *};

/// The first value, written with `fmt`.
fn shown(x: Expr, fmt: &str) -> Option<String> {
    let text = eval(format(x, fmt));
    let text = text.as_string::<i32>();
    text.is_valid(0).then(|| text.value(0).to_owned())
}

fn day_of(x: Expr) -> Option<String> {
    shown(x, "%Y-%m-%d")
}

fn some(s: &str) -> Option<String> {
    Some(s.to_owned())
}

fn first(x: Expr) -> Option<i64> {
    ints(x)[0]
}

fn d(y: i64, m: i64, day: i64) -> Expr {
    date::date(y, m, day)
}

fn dt(y: i64, m: i64, day: i64, h: i64, mi: i64, s: f64) -> Expr {
    datetime(y, m, day, h, mi, s)
}

#[test]
fn parts() {
    let leap = || d(2024, 2, 29);
    assert_eq!(first(year(leap())), Some(2024));
    assert_eq!(first(quarter(leap())), Some(1));
    assert_eq!(first(month(leap())), Some(2));
    assert_eq!(first(day(leap())), Some(29));
    assert_eq!(first(day_of_year(leap())), Some(60));
    // A Thursday.
    assert_eq!(first(weekday(leap(), WeekStart::Monday)), Some(4));
    assert_eq!(first(weekday(leap(), WeekStart::Sunday)), Some(5));
    assert_eq!(bools(is_leap_year(leap()))[0], Some(true));
    assert_eq!(first(days_in_month(d(2023, 2, 1))), Some(28));
    // ISO weeks: 1 Jan 2021 is in 2020's week 53; 30 Dec 2024 in week 1.
    assert_eq!(first(week(d(2021, 1, 1), WeekStart::Monday)), Some(53));
    assert_eq!(first(week(d(2024, 12, 30), WeekStart::Monday)), Some(1));
    assert_eq!(first(week(d(2024, 1, 1), WeekStart::Sunday)), Some(1));
    assert_eq!(first(week(d(2024, 1, 7), WeekStart::Sunday)), Some(2));
    let at = || dt(2024, 3, 10, 13, 45, 30.5);
    assert_eq!(first(hour(at())), Some(13));
    assert_eq!(first(minute(at())), Some(45));
    assert_eq!(first(second(at())), Some(30));
    assert_eq!(
        code(planned(year(col("a")))),
        ErrorCode::FormulaNeedsDateTime
    );
}

#[test]
fn building() {
    assert_eq!(day_of(d(2023, 2, 29)), None);
    assert_eq!(day_of(d(2024, 13, 1)), None);
    assert_eq!(shown(dt(2024, 1, 2, 24, 0, 0.0), "%H"), None);
    assert_eq!(
        shown(dt(2024, 1, 2, 3, 4, 5.25), "%Y-%m-%d %H:%M:%S.%f"),
        some("2024-01-02 03:04:05.250000")
    );
    let today = first(year(today())).unwrap();
    assert!(today >= 2026, "{today}");
    assert_eq!(
        eval(now()).data_type(),
        &DataType::Timestamp(arrow::datatypes::TimeUnit::Microsecond, Some("UTC".into()))
    );
    assert_eq!(
        code(eval_with(d(2023, 2, 29), Invalid::Fail)),
        ErrorCode::FormulaNoResult
    );
}

#[test]
fn durations() {
    // Months clamp to the month's end.
    assert_eq!(day_of(d(2024, 1, 31) + months(1)), some("2024-02-29"));
    assert_eq!(day_of(d(2023, 1, 31) + months(1)), some("2023-02-28"));
    assert_eq!(day_of(d(2024, 2, 29) + years(1)), some("2025-02-28"));
    assert_eq!(day_of(d(2024, 3, 31) - months(1)), some("2024-02-29"));
    assert_eq!(day_of(d(2024, 3, 1) - days(1)), some("2024-02-29"));
    assert_eq!(day_of(weeks(2) + d(2024, 1, 1)), some("2024-01-15"));
    assert_eq!(
        day_of(d(2024, 1, 1) + (months(1) + days(2))),
        some("2024-02-03")
    );
    assert_eq!(
        planned(d(2024, 1, 1) + months(1)).unwrap(),
        DataType::Date32
    );
    // Exact durations make a date a time.
    assert_eq!(
        shown(d(2024, 1, 1) + hours(36), "%Y-%m-%d %H:%M"),
        some("2024-01-02 12:00")
    );
    assert_eq!(
        shown(dt(2024, 1, 1, 0, 0, 0.0) + minutes(1.5), "%H:%M:%S"),
        some("00:01:30")
    );
    // Between two dates: an exact duration.
    let between = eval(d(2024, 3, 1) - d(2024, 2, 1));
    let between = between.as_primitive::<arrow::datatypes::DurationMicrosecondType>();
    assert_eq!(between.value(0), 29 * 86_400 * 1_000_000);
    assert_eq!(
        code(planned(d(2024, 1, 1) + 1)),
        ErrorCode::FormulaCantCalculate
    );
    assert_eq!(
        code(planned(d(2024, 1, 1) + d(2024, 1, 1))),
        ErrorCode::FormulaCantCalculate
    );
}

#[test]
fn differences_and_periods() {
    let age = |y, m, day| first(date::diff(d(2000, 5, 10), d(y, m, day), Unit::Year));
    assert_eq!(age(2024, 5, 9), Some(23));
    assert_eq!(age(2024, 5, 10), Some(24));
    assert_eq!(
        first(date::diff(d(2024, 5, 10), d(2000, 5, 10), Unit::Year)),
        Some(-24)
    );
    assert_eq!(
        first(date::diff(d(2024, 1, 31), d(2024, 2, 29), Unit::Month)),
        Some(0)
    );
    assert_eq!(
        first(date::diff(d(2024, 1, 1), d(2024, 12, 31), Unit::Quarter)),
        Some(3)
    );
    assert_eq!(
        first(date::diff(d(2024, 1, 1), d(2024, 3, 1), Unit::Day)),
        Some(60)
    );
    assert_eq!(
        first(date::diff(d(2024, 1, 1), d(2024, 1, 15), Unit::Week)),
        Some(2)
    );
    assert_eq!(
        first(date::diff(
            dt(2024, 1, 1, 10, 0, 0.0),
            dt(2024, 1, 2, 9, 59, 0.0),
            Unit::Hour
        )),
        Some(23)
    );
    assert_eq!(
        day_of(start_of(d(2024, 5, 15), Unit::Quarter)),
        some("2024-04-01")
    );
    assert_eq!(
        day_of(start_of(d(2024, 5, 15), Unit::Week)),
        some("2024-05-13")
    );
    assert_eq!(
        day_of(end_of(d(2024, 2, 15), Unit::Month)),
        some("2024-02-29")
    );
    assert_eq!(
        day_of(end_of(d(2024, 2, 15), Unit::Year)),
        some("2024-12-31")
    );
    assert_eq!(
        shown(
            end_of(dt(2024, 5, 15, 10, 0, 0.0), Unit::Day),
            "%H:%M:%S.%f"
        ),
        some("23:59:59.999999")
    );
    assert_eq!(
        shown(
            start_of(dt(2024, 5, 15, 10, 31, 7.0), Unit::Hour),
            "%H:%M:%S"
        ),
        some("10:00:00")
    );
}

#[test]
fn formatting() {
    assert_eq!(
        shown(
            dt(2024, 5, 6, 14, 5, 9.0),
            "%d/%m/%y %I:%M %p %a %b %A %B %j 100%%"
        ),
        some("06/05/24 02:05 PM Mon May Monday May 127 100%")
    );
    assert_eq!(
        code(planned(format(d(2024, 1, 1), "%Q"))),
        ErrorCode::FormatUnknownCode
    );
}

#[test]
fn time_zones() {
    let noon = || dt(2024, 7, 1, 12, 0, 0.0);
    assert_eq!(first(hour(to_timezone(noon(), "Europe/Madrid"))), Some(14));
    let madrid = || set_timezone(noon(), "Europe/Madrid");
    assert_eq!(first(hour(madrid())), Some(12));
    assert_eq!(first(hour(to_timezone(madrid(), "UTC"))), Some(10));
    // 02:30 doesn't exist on 31 March 2024 in Madrid.
    assert_eq!(
        first(hour(set_timezone(
            dt(2024, 3, 31, 2, 30, 0.0),
            "Europe/Madrid"
        ))),
        None
    );
    // A day keeps the wall-clock time across the change; 24 hours don't.
    let before = || set_timezone(dt(2024, 3, 30, 12, 0, 0.0), "Europe/Madrid");
    assert_eq!(first(hour(before() + days(1))), Some(12));
    assert_eq!(first(hour(before() + hours(24))), Some(13));
    assert_eq!(
        code(planned(to_timezone(noon(), "Mars/Base"))),
        ErrorCode::FormulaBadTimezone
    );
}

#[test]
fn compared_with_text() {
    // Text is read as the date (or time) it is compared with.
    assert_eq!(
        bools(d(2024, 1, 31).equals(lit("2024-01-31")))[0],
        Some(true)
    );
    assert_eq!(
        bools(lit("2024-02-01").greater(d(2024, 1, 31)))[0],
        Some(true)
    );
    assert_eq!(
        bools(dt(2024, 1, 31, 12, 0, 0.0).less(lit("2024-01-31T13:00:00")))[0],
        Some(true)
    );
    // Text that isn't a date is null.
    assert_eq!(bools(d(2024, 1, 31).equals(lit("soon")))[0], None);
}
