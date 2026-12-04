//! Which row groups a condition may hold in, from their statistics.

use arrow::array::{Float64Array, Int64Array, UInt64Array};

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
fn anything_else_may_hold() {
    assert_eq!(may(col("x").greater(col("f"))), [true; 3]);
    assert_eq!(may(col("x").greater(col("x").mean())), [true; 3]);
    assert_eq!(may(col("other").greater(100)), [true; 3]);
    assert_eq!(may(col("x").greater(1) ^ col("x").less(1)), [true; 3]);
}
