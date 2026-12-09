//! Lazy runs (#207): filters skip the row groups their condition rules
//! out, and `collect` runs every pending step.

#![allow(clippy::unwrap_used)] // Tests.

use arrow::array::AsArray;
use arrow::datatypes::Int64Type;
use veta_core::error::ErrorCode;
use veta_core::expr::{Expr, col};
use veta_core::{DataFrame, Error, Invalid, read_parquet};
use veta_testkit::{TempDir, fixtures};

const ROWS: usize = 300_000;

fn ids(frame: &DataFrame, column: &str) -> Vec<i64> {
    let values = frame.column(column).unwrap().values().unwrap();
    values.as_primitive::<Int64Type>().values().to_vec()
}

#[test]
fn filters_skip_row_groups() {
    let dir = TempDir::new();
    let path = dir.path().join("large.parquet");
    // Three row groups of 100 000 rows; `id` counts up, `value` is id / 3.
    fixtures::large(&path, ROWS, 100_000);
    let eager = read_parquet(&path, false).unwrap();
    let lazy = read_parquet(&path, true).unwrap();
    let conditions: Vec<(Expr, usize)> = vec![
        (col("id").greater_eq(200_000), 100_000),
        (col("id").between(150_000, 150_009), 10),
        (col("value").less(10.0), 30),
        (col("value").greater(99_000.0), 2_999),
        (col("label").is_in(["row-5", "row-250000"]), 2),
        (!col("id").less(250_000), 50_000),
        (col("id").less(10) | col("id").greater(299_990), 19),
        (col("id").is_null(), 0),
    ];
    for (condition, rows) in conditions {
        let want = eager.filter(condition.clone()).unwrap();
        let got = lazy.filter(condition.clone()).unwrap();
        assert_eq!(got.num_rows().unwrap(), rows, "{condition:?}");
        assert_eq!(ids(&got, "id"), ids(&want, "id"), "{condition:?}");
    }
    // Through steps that keep rows in place.
    let renamed = lazy
        .rename([("id", "key")])
        .unwrap()
        .apply_formula("double", col("key") * 2, Invalid::Nan)
        .unwrap()
        .filter(col("key").greater_eq(299_998))
        .unwrap();
    assert_eq!(ids(&renamed, "key"), [299_998, 299_999]);
    assert_eq!(ids(&renamed, "double"), [599_996, 599_998]);
    // On a column a formula made: no statistics, every row read.
    let made = lazy
        .apply_formula("id", col("id") - 100_000, Invalid::Nan)
        .unwrap()
        .filter(col("id").less(0))
        .unwrap();
    assert_eq!(made.num_rows().unwrap(), 100_000);
}

#[test]
fn collect_runs_pending_steps() {
    let dir = TempDir::new();
    let path = dir.path().join("large.parquet");
    fixtures::large(&path, 10_000, 4_000);
    let lazy = read_parquet(&path, true).unwrap();
    // Lazy, a formula that fails is only found out when run.
    let failing = lazy
        .apply_formula("ratio", col("id") % (col("id") - 4321), Invalid::Fail)
        .unwrap();
    match failing.collect() {
        Err(Error::Invalid(e)) => assert_eq!(e.code, ErrorCode::FormulaNoResult),
        other => panic!("expected an error, got {other:?}"),
    }
    let frame = lazy
        .filter(col("id").greater_eq(9_998))
        .unwrap()
        .apply_formula("next", col("id") + 1, Invalid::Fail)
        .unwrap()
        .collect()
        .unwrap();
    assert!(!frame.is_lazy());
    assert_eq!(ids(&frame, "next"), [9_999, 10_000]);
}

#[test]
fn formula_of_no_columns_after_a_sort() {
    let dir = TempDir::new();
    let path = dir.path().join("large.parquet");
    fixtures::large(&path, 5, 5);
    let sorted = read_parquet(&path, true)
        .unwrap()
        .sort([("id", veta_core::Order::Desc)], false)
        .unwrap();
    sorted.run_pending_steps().unwrap();
    let numbered = sorted
        .apply_formula("n", veta_core::expr::math::row(), Invalid::Nan)
        .unwrap();
    assert_eq!(ids(&numbered, "n"), [1, 2, 3, 4, 5]);
    assert_eq!(ids(&numbered, "id"), [4, 3, 2, 1, 0]);
}

#[test]
fn a_file_read_as_needed_moves_into_memory() {
    let dir = TempDir::new();
    let path = dir.path().join("large.parquet");
    fixtures::large(&path, ROWS, 100_000);
    let eager = read_parquet(&path, false).unwrap();
    let lazy = read_parquet(&path, true).unwrap();
    let filtered = lazy.filter(col("id").greater_eq(250_000)).unwrap();
    assert_eq!(lazy.head(3).unwrap().num_rows(), 3);

    // Cancelled, it stays read as needed.
    let progress = veta_core::Progress::new();
    progress.cancel();
    let err = lazy
        .with_progress(&progress)
        .read_into_memory()
        .unwrap_err();
    assert!(matches!(err, Error::Cancelled));
    assert_eq!(lazy.source_mode(), veta_core::SourceMode::Paged);

    assert!(filtered.read_into_memory().unwrap());
    // Frames over the same file read share it.
    assert_eq!(lazy.source_mode(), veta_core::SourceMode::InMemory);
    assert_eq!(ids(&lazy, "id"), ids(&eager, "id"));
    assert_eq!(
        ids(&filtered, "id"),
        (250_000..ROWS as i64).collect::<Vec<_>>()
    );
}
