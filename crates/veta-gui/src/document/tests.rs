//! Documents: steps, computing in the background, undo, saving.

use super::*;
use veta_core::Order;
use veta_core::arrow::array::{Array, Int64Array, StringArray};
use veta_testkit::{TempDir, fixtures};

fn large(dir: &TempDir, rows: usize) -> Document {
    let path = dir.join("large.parquet");
    fixtures::large(&path, rows, 100);
    Document::open(&path).unwrap()
}

fn ids(doc: &Document) -> Vec<i64> {
    let batch = doc.read(0..doc.num_rows()).unwrap();
    let ids = batch.column_by_name("id").unwrap();
    let ids = ids.as_any().downcast_ref::<Int64Array>().unwrap();
    ids.values().to_vec()
}

fn sort_desc() -> Op {
    Op::Sort {
        keys: vec![("id".into(), Order::Desc)],
        nulls_first: false,
    }
}

/// Runs the document's pending step, as the app's worker does.
fn compute(doc: &Document) {
    doc.compute_job()
        .expect("a step to compute")
        .run(&mut |_| true)
        .unwrap();
}

#[test]
fn opens_unchanged() {
    let dir = TempDir::new();
    let doc = large(&dir, 5);
    assert!(doc.steps().is_empty());
    assert!(!doc.is_modified());
    assert!(doc.status().is_ready());
    assert_eq!(doc.num_rows(), 5);
    assert_eq!(doc.title_or("x"), "large.parquet");
    assert!(doc.compute_job().is_none());
}

#[test]
fn steps_needing_their_whole_input_run_in_a_job() {
    let dir = TempDir::new();
    let mut doc = large(&dir, 5);
    doc.execute(Command::AddStep(sort_desc())).unwrap();
    assert!(matches!(doc.status(), Status::Computing { step: 0 }));
    assert_eq!(doc.evaluated_steps(), 0);
    // Shows the data before the sort meanwhile; can't be exported.
    assert_eq!(ids(&doc), [0, 1, 2, 3, 4]);
    assert!(doc.output().is_err());
    let job = doc.compute_job().unwrap();
    assert!(doc.wants(&job.frame, job.step));
    compute(&doc);
    assert!(doc.status().is_ready());
    assert_eq!(ids(&doc), [4, 3, 2, 1, 0]);
    assert!(doc.is_modified());
    // Still the document's, though done.
    assert!(doc.wants(&job.frame, job.step));
    doc.execute(Command::RemoveStep { index: 0 }).unwrap();
    assert!(!doc.wants(&job.frame, job.step));
}

#[test]
fn undo_and_redo_steps() {
    let dir = TempDir::new();
    let mut doc = large(&dir, 3);
    let revision = doc.revision();
    doc.execute(Command::AddStep(Op::Reverse)).unwrap();
    assert!(doc.revision() > revision);
    assert_eq!(doc.steps(), [Op::Reverse]);
    assert!(doc.can_undo());
    assert!(doc.undo());
    assert!(doc.steps().is_empty());
    assert!(!doc.is_modified(), "back as opened");
    assert!(!doc.undo(), "the source isn't undone");
    assert!(doc.redo());
    assert_eq!(doc.steps(), [Op::Reverse]);
    assert!(!doc.redo());
}

#[test]
fn consecutive_cell_edits_are_one_step() {
    let dir = TempDir::new();
    let mut doc = large(&dir, 3);
    for row in 0..2 {
        doc.execute(Command::SetCell {
            row,
            column: "label".into(),
            value: Some(format!("x{row}")),
        })
        .unwrap();
    }
    let [Op::Set { cells }] = doc.steps() else {
        panic!("one edit step: {:?}", doc.steps());
    };
    assert_eq!(cells.len(), 2);
    let batch = doc.read(0..2).unwrap();
    let labels = batch.column_by_name("label").unwrap();
    let labels = labels.as_any().downcast_ref::<StringArray>().unwrap();
    assert_eq!((labels.value(0), labels.value(1)), ("x0", "x1"));
    // A value that doesn't fit the column changes nothing.
    let error = doc.execute(Command::SetCell {
        row: 0,
        column: "id".into(),
        value: Some("abc".into()),
    });
    assert!(error.is_err());
    assert_eq!(doc.steps().len(), 1);
}

#[test]
fn removing_a_step_breaks_those_that_need_it() {
    let dir = TempDir::new();
    let mut doc = large(&dir, 3);
    doc.execute(Command::AppendSteps(vec![
        Op::Rename {
            names: vec![("id".into(), "key".into())],
        },
        Op::DropColumns {
            columns: veta_core::Columns::Names(vec!["key".into()]),
        },
    ]))
    .unwrap();
    assert_eq!(doc.steps().len(), 2);
    assert_eq!(doc.num_columns(), 2);
    doc.execute(Command::RemoveStep { index: 0 }).unwrap();
    assert!(matches!(doc.status(), Status::Broken { step: 0, .. }));
    assert_eq!(doc.evaluated_steps(), 0);
    assert!(doc.output().is_err());
    // Undone as one change.
    assert!(doc.undo());
    assert!(doc.status().is_ready());
    assert!(doc.undo());
    assert!(doc.steps().is_empty());
}

#[test]
fn moves_and_replaces_steps() {
    let dir = TempDir::new();
    let mut doc = large(&dir, 4);
    doc.execute(Command::AppendSteps(vec![
        Op::Reverse,
        Op::KeepRows {
            rows: veta_core::Rows::Range(0..2),
        },
    ]))
    .unwrap();
    assert_eq!(ids(&doc), [3, 2]);
    doc.execute(Command::MoveStep { from: 1, to: 0 }).unwrap();
    assert_eq!(ids(&doc), [1, 0]);
    doc.execute(Command::ReplaceStep {
        index: 1,
        step: sort_desc(),
    })
    .unwrap();
    compute(&doc);
    assert_eq!(ids(&doc), [1, 0]);
    // Earlier steps can be read while later ones wait.
    assert_eq!(doc.num_rows_at(0), Some(4));
    assert_eq!(doc.num_rows_at(1), Some(2));
}

#[test]
fn saves_and_reopens() {
    let dir = TempDir::new();
    let mut doc = large(&dir, 3);
    doc.execute(Command::AddStep(Op::Reverse)).unwrap();
    let target = dir.join("saved.parquet");
    let saved = doc
        .save_job(Some(target.clone()))
        .unwrap()
        .run(&mut |_| true)
        .unwrap();
    doc.finish_save(saved);
    assert!(!doc.is_modified());
    assert_eq!(doc.path(), Some(target.as_path()));
    let reopened = Document::open(&target).unwrap();
    assert_eq!(ids(&reopened), [2, 1, 0]);
    // Changes after saving count again.
    doc.execute(Command::AddStep(Op::Reverse)).unwrap();
    assert!(doc.is_modified());
}

#[test]
fn saving_in_place_keeps_undo() {
    let dir = TempDir::new();
    let mut doc = large(&dir, 1000);
    let path = doc.path().unwrap().to_owned();
    let save = |doc: &mut Document| {
        let saved = doc.save_job(None).unwrap().run(&mut |_| true).unwrap();
        doc.finish_save(saved);
    };
    doc.execute(Command::AddStep(Op::DropRows {
        rows: veta_core::Rows::Range(0..500),
    }))
    .unwrap();
    save(&mut doc);
    assert_eq!(Document::open(&path).unwrap().num_rows(), 500);

    // Undo after saving brings the rows back; saving again restores the file.
    assert!(doc.undo());
    assert_eq!(doc.num_rows(), 1000);
    save(&mut doc);
    assert_eq!(
        ids(&Document::open(&path).unwrap()),
        (0..1000).collect::<Vec<_>>()
    );
}

#[test]
fn untitled_documents_need_a_path_and_columns() {
    let doc = Document::untitled("Untitled 2".into());
    assert_eq!(doc.title_or("x"), "Untitled 2");
    assert!(!doc.is_modified());
    assert!(doc.save_job(None).is_err());
    assert!(doc.save_job(Some("x.parquet".into())).is_err());
}

#[test]
fn initial_writer_settings_are_not_a_change() {
    let mut doc = Document::untitled("Untitled".into());
    let settings = WriterSettings {
        max_row_group_rows: 1234,
        ..WriterSettings::default()
    };
    doc.set_initial_writer_settings(settings);
    assert_eq!(doc.writer_settings().max_row_group_rows, 1234);
    assert!(doc.steps().is_empty());
    assert!(!doc.is_modified());
    assert!(!doc.can_undo());
}

#[test]
fn metadata_changes_are_steps() {
    let dir = TempDir::new();
    let mut doc = large(&dir, 2);
    let mut metadata = doc.metadata();
    metadata.key_value.push(veta_core::model::KeyValue {
        key: "owner".into(),
        value: Some("me".into()),
    });
    doc.execute(Command::SetMetadata(metadata)).unwrap();
    assert!(doc.metadata().get("owner").is_some());
    assert!(matches!(doc.steps(), [Op::SetMetadata { .. }]));
    // Keys must not be empty or repeated.
    let mut bad = doc.metadata();
    bad.key_value.push(veta_core::model::KeyValue {
        key: "owner".into(),
        value: None,
    });
    assert!(doc.execute(Command::SetMetadata(bad)).is_err());
}
