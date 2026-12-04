//! Whole workflows through the public API: read a file, change it, save,
//! read it back, in memory and lazily.

#![allow(clippy::unwrap_used)] // Tests.

use veta_core::arrow::datatypes::DataType;
use veta_core::display::format_batch;
use veta_core::expr::col;
use veta_core::model::KeyValue;
use veta_core::{DataFrame, Null, Order, WriterSettings, read_parquet};
use veta_testkit::{TempDir, fixtures};

fn all(frame: &DataFrame) -> String {
    format_batch(&frame.rows(0..frame.num_rows().unwrap()).unwrap())
        .unwrap()
        .iter()
        .map(|row| {
            row.iter()
                .map(|c| c.as_deref().unwrap_or("null"))
                .collect::<Vec<_>>()
                .join("|")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn edits(frame: &DataFrame) -> DataFrame {
    let mut metadata = frame.metadata();
    metadata.key_value.push(KeyValue {
        key: "checked_by".into(),
        value: Some("tests".into()),
    });
    frame
        .set(0, "name", "first")
        .unwrap()
        .insert_rows(2, 3)
        .unwrap()
        .drop_rows((10..30).collect::<Vec<_>>())
        .unwrap()
        .insert_column("note", DataType::Utf8, 1)
        .unwrap()
        .rename([("score", "points")])
        .unwrap()
        .filter(col("id").less(900))
        .unwrap()
        .sort([("points", Order::Desc)], false)
        .unwrap()
        .set_metadata(metadata)
        .unwrap()
}

#[test]
fn edit_save_and_reopen() {
    let dir = TempDir::new();
    let path = dir.join("mixed.parquet");
    fixtures::mixed_settings(&path);
    let mut outputs = Vec::new();
    for (k, lazy) in [false, true].into_iter().enumerate() {
        let frame = edits(&read_parquet(&path, lazy).unwrap());
        let expected = all(&frame);
        let out = dir.join(&format!("out-{k}.parquet"));
        frame.write_parquet(&out, &frame.writer_settings()).unwrap();

        let saved = read_parquet(&out, false).unwrap();
        assert_eq!(all(&saved), expected);
        assert_eq!(saved.columns()[1], "note");
        let checked = saved
            .metadata()
            .get("checked_by")
            .and_then(|kv| kv.value.clone());
        assert_eq!(checked.as_deref(), Some("tests"));
        outputs.push(expected);
    }
    assert_eq!(outputs[0], outputs[1], "in memory and lazy agree");
}

#[test]
fn new_frame_saves() {
    let dir = TempDir::new();
    let frame = DataFrame::new()
        .insert_column("n", DataType::Int64, 0)
        .unwrap()
        .insert_rows(0, 2)
        .unwrap()
        .set(1, "n", 7)
        .unwrap()
        .set(0, "n", Null)
        .unwrap();
    let out = dir.join("new.parquet");
    frame
        .write_parquet(&out, &WriterSettings::default())
        .unwrap();
    assert_eq!(all(&read_parquet(&out, false).unwrap()), "null\n7");
}
