//! Files larger than one read chunk (64Ki rows) and spread over several row
//! groups: sort, filter and implode must not lose or repeat rows at chunk
//! and row group boundaries.

#![allow(clippy::unwrap_used)] // Tests.

use veta_core::arrow::array::{Array, Int64Array, ListArray};
use veta_core::expr::{col, text};
use veta_core::{DataFrame, Invalid, Order, WriterSettings, read_parquet};
use veta_testkit::{TempDir, fixtures};

const ROWS: usize = 150_000;

/// The file read into memory, and read when needed.
fn open_large(dir: &TempDir) -> Vec<DataFrame> {
    let path = dir.join("large.parquet");
    fixtures::large(&path, ROWS, 40_000);
    [false, true]
        .into_iter()
        .map(|lazy| read_parquet(&path, lazy).unwrap())
        .collect()
}

/// The `id` column of rows `rows`.
fn ids(frame: &DataFrame, rows: std::ops::Range<usize>) -> Vec<i64> {
    let batch = frame.rows(rows).unwrap();
    let column = batch.column(batch.schema().index_of("id").unwrap()).clone();
    let ids = column.as_any().downcast_ref::<Int64Array>().unwrap();
    ids.values().to_vec()
}

fn sort(frame: &DataFrame) -> DataFrame {
    frame.sort([("value", Order::Desc)], false).unwrap()
}

fn filter(frame: &DataFrame) -> DataFrame {
    frame.filter(text::ends_with(col("label"), "7")).unwrap()
}

#[test]
fn sort_across_chunks() {
    let dir = TempDir::new();
    for frame in open_large(&dir) {
        let frame = sort(&frame);
        assert_eq!(frame.num_rows().unwrap(), ROWS);
        // Every id once, high to low, read across the chunk boundary.
        let around = 65_536 - 3..65_536 + 3;
        let expected: Vec<i64> = around.clone().map(|r| (ROWS - 1 - r) as i64).collect();
        assert_eq!(ids(&frame, around), expected);
        let all = ids(&frame, 0..ROWS);
        assert!(all.windows(2).all(|w| w[0] == w[1] + 1));
        assert_eq!(all[0], ROWS as i64 - 1);
    }
}

#[test]
fn filter_across_chunks() {
    let dir = TempDir::new();
    for frame in open_large(&dir) {
        let frame = filter(&frame);
        assert_eq!(frame.num_rows().unwrap(), ROWS / 10);
        let all = ids(&frame, 0..ROWS / 10);
        let expected: Vec<i64> = (0..ROWS as i64 / 10).map(|k| 10 * k + 7).collect();
        assert_eq!(all, expected);
    }
}

#[test]
fn implode_across_chunks() {
    let dir = TempDir::new();
    for frame in open_large(&dir) {
        let frame = frame
            .apply_formula("group", col("id") % 10, Invalid::Nan)
            .unwrap()
            .implode("group", "id")
            .unwrap();
        assert_eq!(frame.num_rows().unwrap(), 10);
        let batch = frame.head(10).unwrap();
        // Columns keep their order: `id`, then `group`.
        let groups = batch
            .column(1)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        let lists = batch
            .column(0)
            .as_any()
            .downcast_ref::<ListArray>()
            .unwrap();
        let mut seen = 0;
        for row in 0..10 {
            let group = groups.value(row);
            let items = lists.value(row);
            let items = items.as_any().downcast_ref::<Int64Array>().unwrap();
            assert_eq!(items.len(), ROWS / 10);
            assert!(items.values().iter().all(|id| id % 10 == group));
            seen += items.len();
        }
        assert_eq!(seen, ROWS);
    }
}

#[test]
fn a_pending_filter_or_sort_is_saved_whole() {
    let dir = TempDir::new();
    for (k, step) in [sort, filter].into_iter().enumerate() {
        for (m, frame) in open_large(&dir).into_iter().enumerate() {
            // Saved before the step has run.
            let frame = step(&frame.lazy());
            let saved = dir.join(&format!("saved-{k}-{m}.parquet"));
            frame
                .write_parquet(&saved, &WriterSettings::default())
                .unwrap();
            let rows = frame.num_rows().unwrap();
            let reopened = read_parquet(&saved, false).unwrap();
            assert_eq!(reopened.num_rows().unwrap(), rows);
            assert_eq!(
                reopened.rows(0..rows).unwrap(),
                frame.rows(0..rows).unwrap()
            );
        }
    }
}
