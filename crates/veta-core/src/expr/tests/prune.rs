//! Which row groups a condition may hold in, from their statistics.

use arrow::array::{Float64Array, Int64Array, StringArray, UInt64Array};

use super::*;
use crate::expr::{ColumnStats, Groups};

/// Three groups of ten rows: `x` from 0–9, 10–19, 20–29, with no nulls but
/// five in the last; `f` decimals 0–9 in each, NaN counts as given.
fn groups(nans: [Option<u64>; 3]) -> Groups {
    let ints = |v: [i64; 3]| -> ArrayRef { Arc::new(Int64Array::from(v.to_vec())) };
    let x = ColumnStats {
        min: ints([0, 10, 20]),
        max: ints([9, 19, 29]),
        nulls: UInt64Array::from(vec![0, 0, 5]),
        nans: UInt64Array::from(vec![None; 3]),
    };
    let f = ColumnStats {
        min: Arc::new(Float64Array::from(vec![0.0; 3])),
        max: Arc::new(Float64Array::from(vec![9.0; 3])),
        nulls: UInt64Array::from(vec![0; 3]),
        nans: UInt64Array::from(nans.to_vec()),
    };
    Groups {
        rows: vec![0..10, 10..20, 20..30],
        columns: [("x".to_owned(), x), ("f".to_owned(), f)].into(),
        moved: None,
    }
}

fn may(expr: impl Into<Expr>) -> Vec<bool> {
    expr.into().may_hold(&groups([Some(0); 3]))
}

#[test]
fn comparisons_rule_out_groups() {
    assert_eq!(may(col("x").greater(15)), [false, true, true]);
    assert_eq!(may(col("x").greater_eq(19)), [false, true, true]);
    assert_eq!(may(col("x").less(10)), [true, false, false]);
    assert_eq!(may(col("x").less_eq(10)), [true, true, false]);
    assert_eq!(may(col("x").equals(5)), [true, false, false]);
    // The value first, a decimal against whole numbers.
    assert_eq!(may(lit(25.5).less(col("x"))), [false, false, true]);
    assert_eq!(may(col("x").between(12, 13)), [false, true, false]);
    assert_eq!(may(col("x").is_in([25, 3])), [true, false, true]);
    // A comparison with null is true nowhere.
    assert_eq!(may(col("x").greater(Null)), [false; 3]);
}

#[test]
fn logic_and_nulls() {
    assert_eq!(
        may(col("x").greater(15) & col("x").less(18)),
        [false, true, false]
    );
    assert_eq!(
        may(col("x").less(5) | col("x").greater(25)),
        [true, false, true]
    );
    assert_eq!(
        may(all([col("x").greater(5), col("x").less(12)])),
        [true, true, false]
    );
    // Not: ruled out only where the condition surely holds in every row.
    assert_eq!(may(!col("x").less(100)), [false, false, true]);
    assert_eq!(may(!col("x").less(15)), [false, true, true]);
    assert_eq!(may(col("x").is_null()), [false, false, true]);
    assert_eq!(may(!col("x").is_null()), [true; 3]);
}

#[test]
fn nan_is_above_every_number() {
    // Statistics leave NaN out, and NaN is above every number.
    let unknown = groups([None, Some(0), Some(2)]);
    let above = col("f").greater(100).may_hold(&unknown);
    assert_eq!(above, [true, false, true]);
    assert_eq!(col("f").less(-1).may_hold(&unknown), [false; 3]);
    assert_eq!(col("f").equals(f64::NAN).may_hold(&unknown), [true; 3]);
}

#[test]
fn columns_against_columns() {
    // `f` is 0–9 in every group, `x` 0–9, 10–19, 20–29.
    assert_eq!(may(col("f").greater(col("x"))), [true, false, false]);
    assert_eq!(may(col("x").less_eq(col("f"))), [true, false, false]);
    assert_eq!(may(col("x").equals(col("f"))), [true, false, false]);
    assert_eq!(may(col("x").greater(col("f"))), [true; 3]);
    // Not: `x > f` surely holds in the last two groups, but the third has
    // nulls.
    assert_eq!(may(!col("x").greater(col("f"))), [true, false, true]);
    // NaN in `f` may be above anything.
    let nans = groups([None, Some(0), Some(1)]);
    let above = col("f").greater(col("x")).may_hold(&nans);
    assert_eq!(above, [true, false, true]);
}

#[test]
fn texts_starting_with() {
    let texts = |min: [&str; 3], max: [&str; 3]| ColumnStats {
        min: Arc::new(StringArray::from(min.to_vec())),
        max: Arc::new(StringArray::from(max.to_vec())),
        nulls: UInt64Array::from(vec![0; 3]),
        nans: UInt64Array::from(vec![None; 3]),
    };
    let groups = Groups {
        rows: vec![0..10, 10..20, 20..30],
        columns: [(
            "t".to_owned(),
            texts(["apple", "banana", "bz"], ["avocado", "bzz", "cherry"]),
        )]
        .into(),
        moved: None,
    };
    let may = |prefix: &str| crate::expr::text::starts_with(col("t"), prefix).may_hold(&groups);
    assert_eq!(may("b"), [false, true, true]);
    assert_eq!(may("ap"), [true, false, false]);
    assert_eq!(may("bz"), [false, true, true]);
    assert_eq!(may("c"), [false, false, true]);
    assert_eq!(may("d"), [false; 3]);
    // Every text of the first group starts with "a".
    let not_a = !crate::expr::text::starts_with(col("t"), "a");
    assert_eq!(not_a.may_hold(&groups), [false, true, true]);
}

#[test]
fn rows_picked_or_reordered() {
    let groups = groups([Some(0); 3]);
    // Rows 5–24 kept: output rows 0–4 from the first group, 5–14 the
    // second, 15–19 the third.
    let kept = groups.clone().kept(|row| row.clamp(5, 25) - 5);
    assert_eq!(kept.len(), 20);
    assert_eq!(col("x").greater(15).ruled_out(&kept), vec![0..5]);
    assert_eq!(col("x").less(15).ruled_out(&kept), vec![15..20]);
    // Reversed: the last group's rows first.
    let order: Vec<u32> = (0..30).rev().collect();
    let reversed = groups.reordered(&order);
    assert_eq!(reversed.len(), 30);
    // One part of all rows: from every group.
    assert!(col("x").greater(25).ruled_out(&reversed).is_empty());
    assert_eq!(col("x").greater(100).ruled_out(&reversed), vec![0..30]);
}

#[test]
fn anything_else_may_hold() {
    assert_eq!(may(col("x").greater(col("x").mean())), [true; 3]);
    assert_eq!(may(col("other").greater(100)), [true; 3]);
    assert_eq!(may(col("x").greater(1) ^ col("x").less(1)), [true; 3]);
}
