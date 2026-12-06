//! Formulas and filters through the `DataFrame` API, eager and lazy.

#![allow(clippy::unwrap_used)] // Tests.

use std::sync::Arc;

use arrow::array::{AsArray, Float64Array, Int64Array, StringArray};
use arrow::datatypes::{DataType, Field, Float64Type, Int64Type, Schema};
use arrow::record_batch::RecordBatch;
use veta_core::error::ErrorCode;
use veta_core::expr::{col, lit, norm, stats, when};
use veta_core::{DataFrame, Error, Invalid, Order};

/// id: i, amount: i * 10 (null every 4th), name: "n{i % 3}", in batches of
/// 1000 rows.
fn frame(n: i64) -> DataFrame {
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("amount", DataType::Int64, true),
        Field::new("name", DataType::Utf8, false),
    ]));
    let batches = (0..n)
        .step_by(1000)
        .map(|start| {
            let ids = start..(start + 1000).min(n);
            let amounts: Int64Array = ids
                .clone()
                .map(|i| (i % 4 != 3).then_some(i * 10))
                .collect();
            let names: StringArray = ids.clone().map(|i| Some(format!("n{}", i % 3))).collect();
            RecordBatch::try_new(
                schema.clone(),
                vec![
                    Arc::new(Int64Array::from_iter_values(ids)),
                    Arc::new(amounts),
                    Arc::new(names),
                ],
            )
            .unwrap()
        })
        .collect();
    DataFrame::from_batches(schema, batches).unwrap()
}

/// The same frame eager and lazy.
fn modes(n: i64) -> [DataFrame; 2] {
    let df = frame(n);
    [df.clone(), df.lazy()]
}

fn ints(frame: &DataFrame, column: &str) -> Vec<Option<i64>> {
    let values = frame.column(column).unwrap().values().unwrap();
    values.as_primitive::<Int64Type>().iter().collect()
}

fn code(result: veta_core::Result<DataFrame>) -> ErrorCode {
    match result.and_then(|df| df.num_rows().map(|_| df)) {
        Err(Error::Invalid(e)) => e.code,
        other => panic!("expected an error, got {other:?}"),
    }
}

#[test]
fn apply_formula_adds_or_replaces() {
    for df in modes(8) {
        let df = df
            .apply_formula("net", col("amount") * (1 - lit(0.25)), Invalid::Nan)
            .unwrap();
        assert_eq!(df.columns(), ["id", "amount", "name", "net"]);
        let net = df.column("net").unwrap().values().unwrap();
        let net: Vec<_> = net.as_primitive::<Float64Type>().iter().collect();
        assert_eq!(net[..4], [Some(0.0), Some(7.5), Some(15.0), None]);
        // Same name: in place, with the new type.
        let df = df
            .apply_formula("amount", col("amount").fill_null(-1), Invalid::Nan)
            .unwrap();
        assert_eq!(df.columns(), ["id", "amount", "name", "net"]);
        assert_eq!(
            ints(&df, "amount")[..4],
            [Some(0), Some(10), Some(20), Some(-1)]
        );
        let band = when(col("id").less(2), "low").otherwise(col("name"));
        let df = df.apply_formula("band", band, Invalid::Nan).unwrap();
        let band = df.column("band").unwrap().values().unwrap();
        let band: Vec<_> = band.as_string::<i32>().iter().take(4).collect();
        assert_eq!(band, [Some("low"), Some("low"), Some("n2"), Some("n0")]);
    }
}

#[test]
fn filter_drops_false_and_null() {
    for df in modes(5000) {
        // amount > 100 is null where amount is null: those rows go too.
        let kept = df
            .filter(col("amount").greater(100) & col("name").is_in(["n0", "n1"]))
            .unwrap();
        let ids: Vec<i64> = ints(&kept, "id").into_iter().flatten().collect();
        let expected: Vec<i64> = (0..5000)
            .filter(|i| i % 4 != 3 && i * 10 > 100 && i % 3 != 2)
            .collect();
        assert_eq!(ids, expected);
        // Conditions on no column, and filters that follow other steps.
        assert_eq!(df.filter(lit(false)).unwrap().num_rows().unwrap(), 0);
        assert_eq!(df.filter(true).unwrap().num_rows().unwrap(), 5000);
        let last = df
            .sort([("id", Order::Desc)], false)
            .unwrap()
            .filter(col("id").greater_eq(4998))
            .unwrap();
        assert_eq!(ints(&last, "id"), [Some(4999), Some(4998)]);
    }
}

#[test]
fn errors_when_planned_or_run() {
    let df = frame(5000);
    assert_eq!(
        code(df.filter(col("amount") + 1)),
        ErrorCode::FilterNeedsCondition
    );
    assert_eq!(
        code(df.filter(col("nope").equals(1))),
        ErrorCode::ColumnNotFound
    );
    assert_eq!(
        code(df.apply_formula("", lit(1), Invalid::Nan)),
        ErrorCode::ColumnNameEmpty
    );
    assert_eq!(
        code(df.apply_formula("x", col("name") * 2, Invalid::Nan)),
        ErrorCode::FormulaCantCalculate
    );
    // Fail names the input row, past the first batch, eager and lazy.
    for df in modes(5000) {
        let ratio = col("id") % (col("id") - 4321);
        let read = |df: DataFrame| df.column("ratio")?.values().map(|_| ());
        match df
            .apply_formula("ratio", ratio.clone(), Invalid::Fail)
            .and_then(read)
        {
            Err(Error::Invalid(e)) => {
                assert_eq!(e.code, ErrorCode::FormulaNoResult);
                assert!(e.args.contains(&("row", "4321".into())), "{:?}", e.args);
            }
            other => panic!("expected an error, got {other:?}"),
        }
        let df = df.apply_formula("ratio", ratio, Invalid::Nan).unwrap();
        assert_eq!(ints(&df, "ratio")[4321], None);
    }
}

#[test]
fn undo_and_steps() {
    let df = frame(10).with_history(true);
    let df = df.filter(col("id").less(3)).unwrap();
    let df = df
        .apply_formula("double", col("id") * 2, Invalid::Nan)
        .unwrap();
    assert_eq!(ints(&df, "double"), [Some(0), Some(2), Some(4)]);
    let df = df.undo().unwrap().undo().unwrap();
    assert_eq!(df.num_rows().unwrap(), 10);
    // Editing the filter replans the formula after it.
    let df = df.redo().unwrap().redo().unwrap();
    let k = df.num_steps() - 2;
    let df = df
        .edit_step(k, |before| before.filter(col("id").greater(7)))
        .unwrap();
    assert_eq!(ints(&df, "double"), [Some(16), Some(18)]);
}

#[test]
fn decimals_follow_ieee() {
    let schema = Arc::new(Schema::new(vec![Field::new("x", DataType::Float64, true)]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![Arc::new(Float64Array::from(vec![
            Some(1.0),
            Some(0.0),
            None,
        ]))],
    )
    .unwrap();
    let df = DataFrame::from_batches(schema, vec![batch]).unwrap();
    let df = df.apply_formula("inv", 1 / col("x"), Invalid::Nan).unwrap();
    let inv = df.column("inv").unwrap().values().unwrap();
    let inv: Vec<_> = inv.as_primitive::<Float64Type>().iter().collect();
    assert_eq!(inv, [Some(1.0), Some(f64::INFINITY), None]);
    assert!(
        df.apply_formula("inv", 1 / col("x"), Invalid::Fail)
            .is_err()
    );
}

#[test]
fn whole_column_over_every_batch() {
    for df in modes(5000) {
        // Totals: of all 5000 rows, whatever batch a row is in.
        let df = df
            .apply_formula("total", col("id").sum(), Invalid::Nan)
            .unwrap()
            .apply_formula("running", stats::cum_sum(col("id")), Invalid::Nan)
            .unwrap()
            .apply_formula("place", stats::rank(-col("id")), Invalid::Nan)
            .unwrap()
            .apply_formula("before", stats::diff(col("id"), 1), Invalid::Nan)
            .unwrap();
        assert!(
            ints(&df, "total")
                .iter()
                .all(|&t| t == Some(4999 * 5000 / 2))
        );
        let running = ints(&df, "running");
        assert_eq!(running[1999], Some(1999 * 2000 / 2));
        assert_eq!(running[4999], Some(4999 * 5000 / 2));
        assert_eq!(ints(&df, "place")[1000], Some(4000));
        let before = ints(&df, "before");
        assert_eq!(before[0], None);
        assert!(before[1..].iter().all(|&d| d == Some(1)));
        // A filter by a total.
        let above = df.filter(col("id").greater(col("id").mean())).unwrap();
        assert_eq!(above.num_rows().unwrap(), 2500);
        let z = df
            .apply_formula("z", norm::zscore(col("amount"), true), Invalid::Nan)
            .unwrap();
        let z = z.column("z").unwrap().values().unwrap();
        let z: Vec<f64> = z.as_primitive::<Float64Type>().iter().flatten().collect();
        let mean = z.iter().sum::<f64>() / z.len() as f64;
        assert_eq!(z.len(), 3750);
        assert!(mean.abs() < 1e-9, "{mean}");
    }
}

#[test]
fn random_draws_repeat() {
    let draws = |df: &DataFrame| {
        let df = df
            .apply_formula("u", stats::rand(stats::uniform(0.0, 1.0), 42), Invalid::Nan)
            .unwrap();
        let u = df.column("u").unwrap().values().unwrap();
        u.as_primitive::<Float64Type>().iter().collect::<Vec<_>>()
    };
    let [eager, lazy] = modes(3000);
    let first = draws(&eager);
    assert_eq!(first, draws(&lazy));
    let mean = first.iter().flatten().sum::<f64>() / 3000.0;
    assert!((mean - 0.5).abs() < 0.03, "{mean}");
}

#[test]
fn nested_values_equal_json_text() {
    use veta_core::values::parse_value;
    let point = DataType::Struct(
        vec![
            Field::new("x", DataType::Int64, true),
            Field::new("tag", DataType::Utf8, true),
        ]
        .into(),
    );
    let tags = DataType::List(Arc::new(Field::new("item", DataType::Float64, true)));
    let entries = Field::new(
        "entries",
        DataType::Struct(
            vec![
                Field::new("key", DataType::Utf8, false),
                Field::new("value", DataType::Int64, true),
            ]
            .into(),
        ),
        false,
    );
    let counts = DataType::Map(Arc::new(entries), false);
    let column = |t: &DataType, values: &[Option<&str>]| {
        let parts: Vec<_> = values.iter().map(|v| parse_value(*v, t).unwrap()).collect();
        let parts: Vec<&dyn arrow::array::Array> = parts.iter().map(|a| a.as_ref()).collect();
        arrow::compute::concat(&parts).unwrap()
    };
    let schema = Arc::new(Schema::new(vec![
        Field::new("point", point.clone(), true),
        Field::new("tags", tags.clone(), true),
        Field::new("counts", counts.clone(), true),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            column(
                &point,
                &[
                    Some(r#"{"x": 1, "tag": "a"}"#),
                    Some(r#"{"x": 2, "tag": null}"#),
                    None,
                ],
            ),
            column(&tags, &[Some("[1.5, 2]"), Some("[]"), Some("[1.5]")]),
            column(
                &counts,
                &[Some(r#"{"a": 1}"#), Some(r#"{"a": 1, "b": 2}"#), None],
            ),
        ],
    )
    .unwrap();
    let df = DataFrame::from_batches(schema, vec![batch]).unwrap();
    for df in [df.clone(), df.lazy()] {
        let rows = |formula: &str| {
            let condition = veta_core::expr::parse(formula, &df.schema()).unwrap();
            df.filter(condition).unwrap().num_rows().unwrap()
        };
        // Spacing and field order of the text don't matter; missing
        // fields are null.
        assert_eq!(rows(r#"[point] = "{""tag"":""a"",""x"":1}""#), 1);
        assert_eq!(rows(r#"[point] = "{""x"": 2}""#), 1);
        assert_eq!(rows(r#"[point] <> "{""x"": 2}""#), 1, "null rows drop");
        assert_eq!(rows(r#"[tags] = "[]""#), 1);
        assert_eq!(rows(r#""[1.5]" = [tags]"#), 1);
        assert_eq!(rows(r#"[counts] = "{""a"": 1}""#), 1);
        // Text that isn't a value of the type matches nothing.
        assert_eq!(rows(r#"[point] = "x""#), 0);
        // JSON text for text tests.
        assert_eq!(rows(r#"contains(to_json([point]), """tag"":null")"#), 1);
        assert_eq!(rows(r#"starts_with(to_json([tags]), "[1.5")"#), 2);
        // Only equal or not.
        let less = veta_core::expr::parse(r#"[point] < "{}""#, &df.schema());
        assert!(less.and_then(|c| df.filter(c)).is_err());
    }
}

#[test]
fn whole_column_in_pieces() {
    // Past one piece (about a million rows) and many batches of 64K, so
    // totals merge and windows reach across batches (#217).
    let n: i64 = 1_100_000;
    let df = frame(n).lazy();
    let df = df
        .apply_formula("running", stats::cum_sum(col("amount")), Invalid::Nan)
        .unwrap()
        .apply_formula("back", stats::diff(col("id"), 3), Invalid::Nan)
        .unwrap()
        .apply_formula("ahead", stats::diff(col("id"), -2), Invalid::Nan)
        .unwrap()
        .apply_formula("window", stats::rolling_sum(col("id"), 5), Invalid::Nan)
        .unwrap()
        .apply_formula("total", col("amount").sum(), Invalid::Nan)
        .unwrap()
        .apply_formula("spread", col("id").std(false), Invalid::Nan)
        .unwrap()
        .apply_formula("corr", stats::corr(col("id"), col("amount")), Invalid::Nan)
        .unwrap();
    let amounts: Vec<i64> = (0..n)
        .map(|i| if i % 4 != 3 { i * 10 } else { 0 })
        .collect();
    let rows = [
        0,
        1,
        2,
        65_535,
        65_536,
        65_537,
        1_048_575,
        1_048_576,
        n - 2,
        n - 1,
    ];
    let pick = |column: &str| {
        let values = ints(&df, column);
        rows.map(|r| values[r as usize])
    };
    let prefix = |r: i64| amounts[..=r as usize].iter().sum::<i64>();
    let running = rows.map(|r| (r % 4 != 3).then(|| prefix(r)));
    assert_eq!(pick("running"), running);
    assert_eq!(pick("back"), rows.map(|r| (r >= 3).then_some(3)));
    assert_eq!(pick("ahead"), rows.map(|r| (r < n - 2).then_some(-2)));
    let window = rows.map(|r| (r >= 4).then(|| (r - 4..=r).sum::<i64>()));
    assert_eq!(pick("window"), window);
    assert_eq!(ints(&df, "total")[0], Some(amounts.iter().sum()));
    let decimal = |column: &str| {
        let values = df.column(column).unwrap().values().unwrap();
        values.as_primitive::<Float64Type>().value(0)
    };
    // Population standard deviation of 0..n.
    let expected = ((n as f64 * n as f64 - 1.0) / 12.0).sqrt();
    assert!((decimal("spread") - expected).abs() / expected < 1e-12);
    // amount = 10 × id where not null: perfectly correlated.
    assert!((decimal("corr") - 1.0).abs() < 1e-12);
}
