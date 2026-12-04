//! CSV and JSON: import, export and round trips through Parquet.

#![allow(clippy::unwrap_used)] // Tests.

use veta_core::convert::{CsvExportOptions, CsvOptions};
use veta_core::display::{format_batch, type_name};
use veta_core::{DataFrame, WriterSettings, read_csv, read_json, read_parquet};
use veta_testkit::{TempDir, fixtures};

const CSV: &str = "id,name,score,flag\n1,Ann,1.5,true\n2,\"Smith, Bo\",,false\n3,Cé,-2.25,\n";

fn all(frame: &DataFrame) -> Vec<Vec<Option<String>>> {
    format_batch(&frame.rows(0..frame.num_rows().unwrap()).unwrap()).unwrap()
}

fn types(frame: &DataFrame) -> Vec<String> {
    frame
        .schema()
        .fields()
        .iter()
        .map(|f| type_name(f.data_type()))
        .collect()
}

#[test]
fn csv_import_guesses_types_and_round_trips() {
    let dir = TempDir::new();
    let path = dir.join("in.csv");
    std::fs::write(&path, CSV).unwrap();
    let frame = read_csv(&path, CsvOptions::default()).unwrap();
    let report = frame.import_report().unwrap();
    assert_eq!(report.rows, 3);
    assert!(report.failures.is_empty());
    assert_eq!(types(&frame), ["int64", "string", "float64", "bool"]);
    assert_eq!(frame.num_rows().unwrap(), 3);
    assert_eq!(all(&frame)[1][1].as_deref(), Some("Smith, Bo"));
    assert_eq!(all(&frame)[1][2], None);

    let out = dir.join("out.csv");
    frame.write_csv(&out, CsvExportOptions::default()).unwrap();
    assert_eq!(std::fs::read_to_string(&out).unwrap(), CSV);
}

#[test]
fn csv_with_semicolons_and_decimal_commas() {
    let dir = TempDir::new();
    let path = dir.join("eu.csv");
    std::fs::write(&path, "a;b\n1,5;x\n-2,25;y\n").unwrap();
    let options = CsvOptions {
        delimiter: b';',
        decimal: ',',
        ..CsvOptions::default()
    };
    let frame = read_csv(&path, options).unwrap();
    assert_eq!(types(&frame), ["float64", "string"]);
    assert_eq!(all(&frame)[1][0].as_deref(), Some("-2.25"));
    let out = dir.join("eu-out.csv");
    let options = CsvExportOptions {
        delimiter: b';',
        decimal: ',',
        ..CsvExportOptions::default()
    };
    frame.write_csv(&out, options).unwrap();
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "a;b\n1,5;x\n-2,25;y\n"
    );
}

#[test]
fn csv_values_that_do_not_fit_are_reported() {
    let dir = TempDir::new();
    let path = dir.join("bad.csv");
    std::fs::write(&path, "n\n1\n2\nthree\n").unwrap();
    let options = CsvOptions {
        types: Some(vec![veta_core::arrow::datatypes::DataType::Int64]),
        ..CsvOptions::default()
    };
    let frame = read_csv(&path, options).unwrap();
    let report = frame.import_report().unwrap();
    assert_eq!(report.failures, [("n".to_owned(), 1)]);
    // The value is kept in an error column next to its column.
    assert_eq!(frame.num_columns(), 2);
    assert_eq!(all(&frame)[2][0], None);
}

#[test]
fn json_round_trips_through_parquet() {
    let dir = TempDir::new();
    let path = dir.join("mixed.parquet");
    fixtures::mixed_settings(&path);
    let frame = read_parquet(&path, false).unwrap();
    for (name, lines) in [("rows.jsonl", true), ("rows.json", false)] {
        let out = dir.join(name);
        match lines {
            true => frame.write_ndjson(&out),
            false => frame.write_json(&out),
        }
        .unwrap();
        let imported = read_json(&out).unwrap();
        assert_eq!(imported.num_rows().unwrap(), frame.num_rows().unwrap());
        assert_eq!(all(&imported), all(&frame), "{name}");

        // And on to Parquet and back.
        let parquet = dir.join(format!("{name}.parquet").as_str());
        imported
            .write_parquet(&parquet, &WriterSettings::default())
            .unwrap();
        let saved = read_parquet(&parquet, false).unwrap();
        assert_eq!(all(&saved), all(&frame), "{name} saved");
    }
}

#[test]
fn nested_values_export_as_json() {
    let dir = TempDir::new();
    let path = dir.join("nested.parquet");
    fixtures::nested(&path);
    let frame = read_parquet(&path, false).unwrap();
    let out = dir.join("nested.jsonl");
    frame.write_ndjson(&out).unwrap();
    let text = std::fs::read_to_string(&out).unwrap();
    let first: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(first["point"]["x"], 1);
    assert_eq!(first["tags"][1], "b");
    let imported = read_json(&out).unwrap();
    assert_eq!(imported.num_rows().unwrap(), frame.num_rows().unwrap());
}
