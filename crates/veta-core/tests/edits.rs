//! Cell edits from text: pasting, values inside structs, lists and maps,
//! and the checks on metadata and writer settings.

#![allow(clippy::unwrap_used)] // Tests.

use veta_core::display::{PathPart, value_json};
use veta_core::error::{Error, ErrorCode};
use veta_core::model::KeyValue;
use veta_core::{DataFrame, read_parquet};
use veta_testkit::{TempDir, fixtures};

fn nested(dir: &TempDir) -> DataFrame {
    let path = dir.join("nested.parquet");
    fixtures::nested(&path);
    read_parquet(&path, false).unwrap().with_history(true)
}

/// The cell as JSON, parsed.
fn cell(df: &DataFrame, row: usize, column: &str) -> serde_json::Value {
    let value = df.value(row, column).unwrap();
    let text = value_json(value.as_ref(), 0)
        .unwrap()
        .unwrap_or("null".into());
    serde_json::from_str(&text).unwrap()
}

fn code<T: std::fmt::Debug>(result: veta_core::Result<T>) -> ErrorCode {
    match result {
        Err(Error::Invalid(e)) => e.code,
        other => panic!("expected an error, got {other:?}"),
    }
}

#[test]
fn pasting_adds_rows_as_one_step() {
    let dir = TempDir::new();
    let df = nested(&dir);
    let rows = fixtures::NESTED_ROWS;
    let values = vec![vec![Some("10".into())], vec![Some("11".into())]];
    let pasted = df.paste(rows - 1, 0, &values).unwrap();
    assert_eq!(pasted.num_rows().unwrap(), rows + 1);
    assert_eq!(cell(&pasted, rows, "id"), 11);
    assert_eq!(pasted.undo().unwrap().num_rows().unwrap(), rows);

    let fields = df
        .paste_fields(0, &[(1, vec!["x".into()])], &[vec![Some("70".into())]])
        .unwrap();
    assert_eq!(
        cell(&fields, 0, "point"),
        serde_json::json!({"x": 70, "y": 2})
    );

    assert_eq!(code(df.paste(0, 0, &[])), ErrorCode::NothingToPaste);
    let wide = vec![vec![Some("1".into()), Some("2".into())]];
    assert_eq!(code(df.paste(0, 5, &wide)), ErrorCode::PasteTooWide);
    let targets = [(1, vec!["x".into()])];
    assert_eq!(
        code(df.paste_fields(0, &targets, &wide)),
        ErrorCode::PasteTooWideThere
    );
}

#[test]
fn values_inside_lists_maps_and_structs() {
    let dir = TempDir::new();
    let df = nested(&dir);
    let tags = |df: &DataFrame| cell(df, 0, "tags");

    let df = df
        .set_at(0, "tags", &[PathPart::Index(0)], Some("z"))
        .unwrap();
    assert_eq!(tags(&df), serde_json::json!(["z", "b"]));
    let df = df.insert_item(0, "tags", &[], 1, None).unwrap();
    assert_eq!(tags(&df), serde_json::json!(["z", null, "b"]));
    let df = df.remove_item(0, "tags", &[], 0).unwrap();
    assert_eq!(tags(&df), serde_json::json!([null, "b"]));

    let df = df
        .set_at(0, "owner", &[PathPart::Field("name".into())], Some("Eva"))
        .unwrap();
    assert_eq!(cell(&df, 0, "owner")["name"], "Eva");

    assert_eq!(
        code(df.insert_item(0, "scores", &[], 0, None)),
        ErrorCode::EntryNeedsKey
    );
    let df = df.insert_item(0, "scores", &[], 0, Some("music")).unwrap();
    let df = df.set_key(0, "scores", &[], 0, "drama").unwrap();
    assert_eq!(cell(&df, 0, "scores")["drama"], serde_json::Value::Null);

    assert_eq!(
        code(df.set_at(0, "tags", &[], None)),
        ErrorCode::NoPathInCell
    );
    assert_eq!(
        code(df.insert_item(0, "id", &[], 0, None)),
        ErrorCode::NotListOrMapColumn
    );
    assert_eq!(code(df.set_key(0, "tags", &[], 0, "k")), ErrorCode::NoMapAt);
    assert_eq!(
        code(df.set_text(0, "nothing", Some("1"))),
        ErrorCode::ColumnNotFound
    );
    assert_eq!(
        cell(&df.set_text(1, "id", Some("41")).unwrap(), 1, "id"),
        41
    );
}

#[test]
fn metadata_keys_and_row_groups_are_checked() {
    let dir = TempDir::new();
    let df = nested(&dir);
    let key = |k: &str| KeyValue {
        key: k.into(),
        value: Some("v".into()),
    };
    let mut metadata = df.metadata();
    metadata.key_value = vec![key(" ")];
    assert_eq!(
        code(df.set_metadata(metadata.clone())),
        ErrorCode::MetadataKeyEmpty
    );
    metadata.key_value = vec![key("a"), key("a")];
    assert_eq!(
        code(df.set_metadata(metadata.clone())),
        ErrorCode::MetadataKeyTwice
    );
    metadata.key_value = vec![key("a")];
    metadata.columns = vec![("nothing".into(), vec![key("b")])];
    assert_eq!(
        code(df.set_metadata(metadata.clone())),
        ErrorCode::ColumnNotFound
    );
    metadata.columns = vec![("id".into(), vec![key("b")])];
    assert_eq!(
        df.set_metadata(metadata).unwrap().metadata().key_value[0].key,
        "a"
    );

    let mut settings = df.writer_settings();
    settings.max_row_group_rows = 0;
    assert_eq!(
        code(df.set_writer_settings(settings)),
        ErrorCode::RowGroupSize
    );
}
