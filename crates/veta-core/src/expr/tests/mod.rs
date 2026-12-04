//! Expressions evaluated on one batch: types, nulls, NaN and failures.

#![allow(clippy::unwrap_used)] // Tests.

use std::sync::Arc;

use arrow::array::{
    Array, ArrayRef, AsArray, BooleanArray, Float64Array, Int32Array, Int64Array, StringArray,
};
use arrow::datatypes::{DataType, Field, Float64Type, Int64Type, Schema};
use arrow::record_batch::RecordBatch;

use super::*;
use crate::error::{Error, ErrorCode};
use crate::frame::Null;

mod date;
mod formula;
mod list;
mod math;
mod norm;
mod prune;
mod stats;
mod structs;
mod text;

/// a: 7, -7, 0, null (int32); b: 2, 2, 0, 5; x: 1.5, NaN, -2, null;
/// s: "ES", "FR", null, "PT"; t: true, false, null, true.
fn batch() -> RecordBatch {
    let schema = Arc::new(Schema::new(vec![
        Field::new("a", DataType::Int32, true),
        Field::new("b", DataType::Int64, true),
        Field::new("x", DataType::Float64, true),
        Field::new("s", DataType::Utf8, true),
        Field::new("t", DataType::Boolean, true),
    ]));
    let columns: Vec<ArrayRef> = vec![
        Arc::new(Int32Array::from(vec![Some(7), Some(-7), Some(0), None])),
        Arc::new(Int64Array::from(vec![2, 2, 0, 5])),
        Arc::new(Float64Array::from(vec![
            Some(1.5),
            Some(f64::NAN),
            Some(-2.0),
            None,
        ])),
        Arc::new(StringArray::from(vec![
            Some("ES"),
            Some("FR"),
            None,
            Some("PT"),
        ])),
        Arc::new(BooleanArray::from(vec![
            Some(true),
            Some(false),
            None,
            Some(true),
        ])),
    ];
    RecordBatch::try_new(schema, columns).unwrap()
}

/// Evaluates `expr` as rows 100–103 of a step's input (as all of it, with
/// whole-column operations), checking its result has the planned type.
fn eval_with(expr: impl Into<Expr>, invalid: Invalid) -> Result<ArrayRef> {
    let (expr, batch) = (expr.into(), batch());
    let t = expr.data_type(&batch.schema())?;
    let result = match expr.has_whole_column() {
        true => crate::DataFrame::from_batches(batch.schema(), vec![batch])?
            .apply_formula("result", expr.clone(), invalid)?
            .column("result")?
            .values()?,
        false => expr.eval(&batch, 100, invalid)?,
    };
    assert_eq!(result.data_type(), &t, "{expr:?}");
    Ok(result)
}

fn eval(expr: impl Into<Expr>) -> ArrayRef {
    eval_with(expr, Invalid::Nan).unwrap()
}

fn ints(expr: impl Into<Expr>) -> Vec<Option<i64>> {
    eval(expr).as_primitive::<Int64Type>().iter().collect()
}

fn floats(expr: impl Into<Expr>) -> Vec<Option<f64>> {
    eval(expr).as_primitive::<Float64Type>().iter().collect()
}

/// The first value, a decimal.
fn one(expr: impl Into<Expr>) -> f64 {
    floats(expr)[0].unwrap()
}

fn bools(expr: impl Into<Expr>) -> Vec<Option<bool>> {
    eval(expr).as_boolean().iter().collect()
}

fn code(result: Result<impl std::fmt::Debug>) -> ErrorCode {
    match result {
        Err(Error::Invalid(e)) => e.code,
        other => panic!("expected an error, got {other:?}"),
    }
}

fn planned(expr: impl Into<Expr>) -> Result<DataType> {
    expr.into().data_type(&batch().schema())
}

#[test]
fn arithmetic_types() {
    assert_eq!(
        ints(col("a") + col("b")),
        [Some(9), Some(-5), Some(0), None]
    );
    assert_eq!(
        ints(1 - col("b") * 2),
        [Some(-3), Some(-3), Some(1), Some(-9)]
    );
    assert_eq!(floats(col("a") / col("b"))[0], Some(3.5));
    assert_eq!(
        floats(col("a") + 0.5)[..3],
        [Some(7.5), Some(-6.5), Some(0.5)]
    );
    assert_eq!(ints(-col("a")), [Some(-7), Some(7), Some(0), None]);
    assert_eq!(code(planned(col("s") + 1)), ErrorCode::FormulaCantCalculate);
    assert_eq!(code(planned(col("s") / 1)), ErrorCode::FormulaCantDivide);
    assert_eq!(code(planned(-col("s"))), ErrorCode::FormulaNeedsNumber);
}

#[test]
fn remainder_floors() {
    // −7 % 2 = 1: the remainder takes the divisor's sign (decision 77).
    assert_eq!(ints(col("a") % col("b")), [Some(1), Some(1), None, None]);
    assert_eq!(ints(col("a") % -2), [Some(-1), Some(-1), Some(0), None]);
    assert_eq!(floats(col("x") % 2.0)[2], Some(0.0));
    assert_eq!(floats(lit(-7.5) % 2.0)[0], Some(0.5));
}

#[test]
fn whole_numbers_overflow_to_null() {
    assert_eq!(ints(lit(i64::MAX) + col("b"))[0], None);
    assert_eq!(ints(lit(i64::MIN) * -1)[0], None);
    assert_eq!(ints(-lit(i64::MIN))[0], None);
    // Division by zero: whole numbers null, decimals IEEE.
    assert_eq!(ints(col("a") % col("b"))[2], None);
    assert!(floats(col("a") / col("b"))[2].unwrap().is_nan());
    assert_eq!(floats(lit(1.0) / 0.0)[0], Some(f64::INFINITY));
}

#[test]
fn fail_names_the_row() {
    let fail = |expr: Expr| match eval_with(expr, Invalid::Fail) {
        Err(Error::Invalid(e)) => (e.code, e.args),
        other => panic!("expected an error, got {other:?}"),
    };
    // Row 2 of the batch is row 102 of the input.
    let (code, args) = fail(col("a") / col("b"));
    assert_eq!(code, ErrorCode::FormulaNoResult);
    assert!(args.contains(&("row", "102".into())) && args.contains(&("function", "/".into())));
    assert_eq!(fail(lit(i64::MAX) + col("b")).0, ErrorCode::FormulaNoResult);
    // A NaN already in the data isn't a failure of the formula.
    assert!(eval_with(col("x") * 2, Invalid::Fail).is_ok());
    assert!(eval_with(col("a") + col("b"), Invalid::Fail).is_ok());
}

#[test]
fn comparisons() {
    assert_eq!(
        bools(col("a").greater(col("b"))),
        [Some(true), Some(false), Some(false), None]
    );
    assert_eq!(
        bools(col("a").greater_eq(0)),
        [Some(true), Some(false), Some(true), None]
    );
    assert_eq!(
        bools(col("a").less(0.5)),
        [Some(false), Some(true), Some(true), None]
    );
    assert_eq!(
        bools(col("b").less_eq(2)),
        [Some(true), Some(true), Some(true), Some(false)]
    );
    assert_eq!(
        bools(col("s").equals("FR")),
        [Some(false), Some(true), None, Some(false)]
    );
    assert_eq!(
        bools(col("a").between(0, 7)),
        [Some(true), Some(false), Some(true), None]
    );
    // NaN equals itself and is above every number.
    assert_eq!(bools(col("x").equals(f64::NAN))[1], Some(true));
    assert_eq!(bools(col("x").greater(1e300))[1], Some(true));
    assert_eq!(bools(col("a").equals(Null)), [None, None, None, None]);
    assert_eq!(
        code(planned(col("s").greater(1))),
        ErrorCode::FormulaCantCompare
    );
}

#[test]
fn is_in() {
    assert_eq!(
        bools(col("s").is_in(["ES", "PT"])),
        [Some(true), Some(false), None, Some(true)]
    );
    assert_eq!(
        bools(col("a").is_in([7, 0])),
        [Some(true), Some(false), Some(true), None]
    );
    assert_eq!(
        bools(col("a").is_in(Vec::<i64>::new())),
        [Some(false), Some(false), Some(false), None]
    );
    assert_eq!(
        code(planned(col("s").is_in([1]))),
        ErrorCode::FormulaCantCompare
    );
}

#[test]
fn logic_is_three_valued() {
    let f = lit(false);
    assert_eq!(
        bools(col("t") & col("t")),
        [Some(true), Some(false), None, Some(true)]
    );
    assert_eq!(bools(col("t") & f.clone()), [Some(false); 4]);
    assert_eq!(bools(col("t") | true), [Some(true); 4]);
    assert_eq!(
        bools(col("t") ^ true),
        [Some(false), Some(true), None, Some(false)]
    );
    assert_eq!(
        bools(!col("t")),
        [Some(false), Some(true), None, Some(false)]
    );
    assert_eq!(
        bools(all([col("t"), col("a").greater(0)])),
        [Some(true), Some(false), Some(false), None]
    );
    assert_eq!(
        bools(any([col("t"), col("a").greater(0)])),
        [Some(true), Some(false), None, Some(true)]
    );
    assert_eq!(bools(all(Vec::<Expr>::new())), [Some(true); 4]);
    assert_eq!(bools(any(Vec::<Expr>::new())), [Some(false); 4]);
    // On numbers, logic fails: `^` is not a power, `!` not a bitwise not.
    assert_eq!(
        code(planned(col("a") ^ 2)),
        ErrorCode::FormulaLogicOnNumbers
    );
    assert_eq!(code(planned(!col("a"))), ErrorCode::FormulaLogicOnNumbers);
    assert_eq!(code(planned(col("s") & true)), ErrorCode::FormulaNeedsBool);
}

#[test]
fn nulls_and_nan() {
    assert_eq!(
        bools(col("a").is_null()),
        [Some(false), Some(false), Some(false), Some(true)]
    );
    assert_eq!(bools(!col("a").is_null())[3], Some(false));
    assert_eq!(
        ints(col("a").fill_null(col("b"))),
        [Some(7), Some(-7), Some(0), Some(5)]
    );
    let filled = floats(col("x").fill_null(Null).fill_nan(0).fill_null(9));
    assert_eq!(filled, [Some(1.5), Some(0.0), Some(-2.0), Some(9.0)]);
    assert_eq!(ints(col("a").fill_nan(1))[0], Some(7));
    assert_eq!(
        code(planned(col("a").fill_null("x"))),
        ErrorCode::FormulaCantFill
    );
}

#[test]
fn when_otherwise() {
    let band = when(col("a").greater(5), "high")
        .when(col("a").greater_eq(0), "low")
        .otherwise("negative");
    let band = eval(band);
    let band: Vec<_> = band.as_string::<i32>().iter().collect();
    assert_eq!(
        band,
        [
            Some("high"),
            Some("negative"),
            Some("low"),
            Some("negative")
        ]
    );
    // No otherwise: no match is null; whole and decimal values give decimals.
    assert_eq!(
        floats(when(col("t"), col("a")).when(col("b").equals(0), 0.5)),
        [Some(7.0), None, Some(0.5), None]
    );
    assert_eq!(
        code(planned(when(col("a"), 1))),
        ErrorCode::FormulaNeedsBool
    );
    assert_eq!(
        code(planned(when(col("t"), 1).otherwise("x"))),
        ErrorCode::FormulaCantChoose
    );
}

#[test]
fn cast() {
    let numbers = Expr::from("12").cast(DataType::Int64);
    assert_eq!(ints(numbers)[0], Some(12));
    assert_eq!(
        ints(col("s").cast(DataType::Int64)),
        [None, None, None, None]
    );
    match eval_with(col("s").cast(DataType::Int64), Invalid::Fail) {
        Err(Error::Invalid(e)) => {
            assert_eq!(e.code, ErrorCode::FormulaCastFailed);
            assert!(
                e.args.contains(&("row", "100".into())) && e.args.contains(&("value", "ES".into()))
            );
        }
        other => panic!("expected an error, got {other:?}"),
    }
    assert_eq!(
        code(planned(col("t").cast(DataType::Date32))),
        ErrorCode::FormulaCantCast
    );
}

#[test]
fn columns_and_debug() {
    let expr = (col("a") + col("b")) * col("a") + 1;
    assert_eq!(expr.columns(), ["a", "b"]);
    assert_eq!(
        format!("{expr:?}"),
        "+(*(+(col(\"a\"), col(\"b\")), col(\"a\")), 1)"
    );
    assert_eq!(code(planned(col("nope") + 1)), ErrorCode::ColumnNotFound);
    assert_eq!(eval(lit(1)).len(), 4);
}
