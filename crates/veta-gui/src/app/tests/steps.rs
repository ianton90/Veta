//! App tests: applied steps, filters, sorting and background passes.

use super::*;
use crate::document::FilterOp;

#[test]
fn applied_steps_preview_edit_and_warnings() {
    let dir = TempDir::new();
    let path = dir.join("m.parquet");
    fixtures::mixed_settings(&path);
    let mut app = app_with(&[&path]);
    let id = app.tabs[0].id;
    let doc = |app: &App| app.workbook.get(id).unwrap().steps().len();

    // Rename "name" → "label", then delete row 1.
    let _ = app.update(Message::Grid(
        id,
        GridEvent::SelectColumns {
            column: 1,
            extend: false,
        },
    ));
    let _ = app.update(Message::Action(Action::RenameColumn));
    let _ = app.update(Message::Step(StepMessage::Column(ColumnMessage::Name(
        "label".into(),
    ))));
    let _ = app.update(Message::Step(StepMessage::Column(ColumnMessage::Submit)));
    let _ = app.update(Message::Grid(
        id,
        GridEvent::SelectRows {
            row: 0,
            extend: false,
        },
    ));
    let _ = app.update(Message::Grid(id, GridEvent::DeleteRows));
    assert_eq!(doc(&app), 2);

    // Preview the source: read-only.
    let _ = app.update(Message::PreviewStep(id, 0));
    assert_eq!(app.tabs[0].grid.preview(), Some(0));
    assert_eq!(app.tabs[0].grid.value(0, 0), Some(Some("0")));
    let _ = app.update(Message::Grid(id, GridEvent::DeleteRows));
    assert_eq!(doc(&app), 2, "changes are disabled while previewing");
    assert_eq!(app.errors.len(), 1);
    let _ = app.update(Message::PreviewStep(id, usize::MAX));
    assert_eq!(app.tabs[0].grid.preview(), None);

    // Editing the rename asks first, because a later step deletes rows
    // by position.
    let _ = app.update(Message::EditStep(0));
    let _ = app.update(Message::Step(StepMessage::Column(ColumnMessage::Name(
        "title".into(),
    ))));
    let _ = app.update(Message::Step(StepMessage::Column(ColumnMessage::Submit)));
    assert!(matches!(app.dialog, Some(Dialog::ConfirmStep { .. })));
    let _ = app.update(Message::ConfirmStep(true));
    let schema = app.workbook.get(id).unwrap().schema();
    assert_eq!(schema.field(1).name(), "title");

    // Removing the last step doesn't ask.
    let _ = app.update(Message::RemoveStep(1));
    assert!(app.dialog.is_none());
    assert_eq!(doc(&app), 1);
}

#[test]
fn hand_written_filters_edit_as_formulas() {
    let dir = TempDir::new();
    let path = dir.join("m.parquet");
    fixtures::mixed_settings(&path);
    let mut app = app_with(&[&path]);
    let id = app.tabs[0].id;
    let filter = |condition: &str| Op::Filter {
        condition: condition.into(),
    };
    // As a recipe would write it: the filter dialog can't show it.
    let added = app.add_or_replace(id, None, vec![filter("[score] * 2 > 1")]);
    assert_eq!(added, Ok(()));
    let _ = app.schedule_compute();
    finish_compute(&mut app, id);
    let _ = app.update(Message::EditStep(0));
    assert!(step_dialog::<CustomDialog>(&app).is_some());

    // Not true/false: the dialog stays open.
    let _ = app.update(Message::Step(StepMessage::Custom(
        CustomMessage::Expression("[id] + 1".into()),
    )));
    let _ = app.update(Message::Step(StepMessage::Custom(CustomMessage::Apply)));
    assert!(step_dialog::<CustomDialog>(&app).is_some());

    let _ = app.update(Message::Step(StepMessage::Custom(
        CustomMessage::Expression("[id] < 10".into()),
    )));
    let _ = app.update(Message::Step(StepMessage::Custom(CustomMessage::Apply)));
    assert!(app.dialog.is_none());
    finish_compute(&mut app, id);
    let doc = app.workbook.get(id).unwrap();
    assert_eq!(doc.steps(), [filter("[id] < 10")]);
    assert_eq!(doc.num_rows(), 10);
}

#[test]
fn filter_view_then_keep_or_remove() {
    let dir = TempDir::new();
    let path = dir.join("m.parquet");
    fixtures::mixed_settings(&path);
    let mut app = app_with(&[&path]);
    let id = app.tabs[0].id;
    let n = fixtures::MIXED_SETTINGS_ROWS;
    let rows = |app: &App| app.workbook.get(id).unwrap().num_rows();
    let steps = |app: &App| app.workbook.get(id).unwrap().steps().len();
    let shown = |app: &App| {
        let doc = app.workbook.get(id).unwrap();
        app.tabs[0].grid.filter_counts(doc).map(|c| c.0)
    };
    let anas = (0..n).filter(|i| i % 5 == 0 && i % 7 != 0).count();

    // Filter opens on the selected column and sets a view, not a step.
    let _ = app.update(Message::Grid(
        id,
        GridEvent::SelectColumns {
            column: 1,
            extend: false,
        },
    ));
    let _ = app.update(Message::Action(Action::FilterRows));
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Op(
        0,
        FilterOp::Greater,
    ))));
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Column(
        0,
        "score".into(),
    ))));
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Value(
        0,
        "abc".into(),
    ))));
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Apply)));
    assert!(
        step_dialog::<FilterDialog>(&app).is_some(),
        "an invalid value keeps the dialog open"
    );
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Column(
        0,
        "name".into(),
    ))));
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Op(
        0,
        FilterOp::Equals,
    ))));
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Value(
        0,
        "ANA".into(),
    ))));
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Apply)));
    assert!(app.dialog.is_none());
    assert_eq!(steps(&app), 0);
    assert!(
        app.computing
            .as_ref()
            .is_some_and(|c| c.target == Target::View)
    );
    finish_filter(&mut app, id);
    assert_eq!(shown(&app), Some(anas));
    assert_eq!(app.tabs[0].grid.value(0, 1), Some(Some("ana")));

    // Read-only while filtered.
    let _ = app.update(Message::Grid(id, GridEvent::Select { row: 0, column: 0 }));
    let _ = app.update(Message::Grid(id, GridEvent::DeleteRows));
    assert_eq!(steps(&app), 0);
    assert!(!app.errors.is_empty());
    app.errors.clear();

    // Filter by a cell value adds to the filter.
    let _ = app.update(Message::Grid(id, GridEvent::Select { row: 0, column: 3 }));
    let _ = app.update(Message::Grid(
        id,
        GridEvent::ContextMenu {
            target: MenuTarget::Cell,
            position: iced::Point::ORIGIN,
        },
    ));
    let _ = app.update(Message::Menu(MenuItem::ExcludeValue));
    assert_eq!(app.tabs[0].grid.filter().unwrap().conditions.len(), 2);
    finish_filter(&mut app, id);
    let first_flag = app.tabs[0].grid.value(0, 3).flatten().map(str::to_owned);
    assert!(first_flag.is_some());

    // Remove rows: the inverse of what's shown becomes a step.
    let shown_now = shown(&app).unwrap();
    let _ = app.update(Message::Action(Action::RemoveRows));
    assert!(app.tabs[0].grid.filter().is_none());
    finish_compute(&mut app, id);
    assert_eq!(rows(&app), n - shown_now);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(rows(&app), n);

    // Clear drops the view; Keep keeps the rows shown.
    let _ = app.update(Message::Grid(id, GridEvent::Select { row: 1, column: 1 }));
    let _ = app.update(Message::Grid(
        id,
        GridEvent::ContextMenu {
            target: MenuTarget::Cell,
            position: iced::Point::ORIGIN,
        },
    ));
    let _ = app.update(Message::Menu(MenuItem::KeepValue));
    finish_filter(&mut app, id);
    let _ = app.update(Message::ClearFilter);
    assert!(app.tabs[0].grid.filter().is_none());
    assert_eq!(app.tabs[0].grid.value(0, 0), Some(Some("0")));
    let _ = app.update(Message::Grid(
        id,
        GridEvent::ContextMenu {
            target: MenuTarget::Cell,
            position: iced::Point::ORIGIN,
        },
    ));
    let _ = app.update(Message::Menu(MenuItem::KeepValue));
    finish_filter(&mut app, id);
    let _ = app.update(Message::Action(Action::KeepRows));
    finish_compute(&mut app, id);
    let bos = (0..n).filter(|i| i % 5 == 1 && i % 7 != 0).count();
    assert_eq!(rows(&app), bos);

    // Cancel while filtering clears the filter.
    let _ = app.update(Message::Action(Action::FilterRows));
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Value(
        0,
        "x".into(),
    ))));
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Apply)));
    assert!(app.computing.is_some());
    let _ = app.update(Message::CancelCompute);
    assert!(app.tabs[0].grid.filter().is_none());
    assert_eq!(steps(&app), 1);

    // Editing the filter step still works through the dialog.
    let _ = app.update(Message::EditStep(0));
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Value(
        0,
        "ana".into(),
    ))));
    let _ = app.update(Message::Step(StepMessage::Filter(FilterMessage::Apply)));
    finish_compute(&mut app, id);
    assert_eq!(rows(&app), anas);
}

#[test]
fn no_edits_while_computing_but_other_files_work() {
    let dir = TempDir::new();
    let a = dir.join("a.parquet");
    let b = dir.join("b.parquet");
    fixtures::mixed_settings(&a);
    fixtures::mixed_settings(&b);
    let mut app = app_with(&[&a, &b]);
    let (ida, idb) = (app.tabs[0].id, app.tabs[1].id);
    let _ = app.update(Message::SelectTab(ida));
    let _ = app.update(Message::Grid(ida, GridEvent::Select { row: 0, column: 0 }));
    let _ = app.update(Message::Action(Action::SortDescending));
    let steps = |app: &App, id| app.workbook.get(id).unwrap().steps().len();
    assert_eq!(steps(&app, ida), 1);

    let attempts = [
        Message::Grid(
            ida,
            GridEvent::StartEdit {
                initial: Some("5".into()),
            },
        ),
        Message::EditInput("5".into()),
        Message::Grid(ida, GridEvent::ClearCell),
        Message::Grid(ida, GridEvent::DeleteRows),
        Message::Grid(ida, GridEvent::InsertRows),
        Message::Grid(ida, GridEvent::MoveColumn { from: 0, to: 1 }),
        Message::Action(Action::RemoveRows),
        Message::Action(Action::RemoveColumns),
        Message::Action(Action::SortAscending),
        Message::Action(Action::Undo),
        Message::RemoveStep(0),
        Message::EditStep(0),
        Message::LoadRecipe,
    ];
    for message in attempts {
        let _ = app.update(message.clone());
        assert!(app.edit.is_none(), "{message:?}");
        assert!(app.dialog.is_none(), "{message:?}");
        assert_eq!(steps(&app, ida), 1, "{message:?}");
        assert!(app.computing.is_some(), "{message:?}");
    }
    // The column menu's actions are refused too.
    let _ = app.update(Message::Grid(
        ida,
        GridEvent::ContextMenu {
            target: MenuTarget::Column(0),
            position: iced::Point::ORIGIN,
        },
    ));
    let _ = app.update(Message::Menu(MenuItem::RemoveColumns));
    assert_eq!(steps(&app, ida), 1);

    // The other file can be edited meanwhile.
    let _ = app.update(Message::SelectTab(idb));
    let _ = app.update(Message::Grid(idb, GridEvent::Select { row: 0, column: 0 }));
    let _ = app.update(Message::Action(Action::RemoveColumns));
    assert!(matches!(app.dialog, Some(Dialog::Choose { .. })));
    let _ = app.update(Message::CloseDialog);
    let _ = app.update(Message::Grid(idb, GridEvent::Select { row: 1, column: 1 }));
    let _ = app.update(Message::Grid(idb, GridEvent::ClearCell));
    assert_eq!(steps(&app, idb), 1);

    let _ = app.update(Message::SelectTab(ida));
    finish_compute(&mut app, ida);
    let _ = app.update(Message::Action(Action::Undo));
    assert_eq!(steps(&app, ida), 0);
}

#[test]
fn statistics_pane_follows_selection_and_edits() {
    let dir = TempDir::new();
    let path = dir.join("m.parquet");
    fixtures::mixed_settings(&path);
    let mut app = app_with(&[&path]);
    let id = app.tabs[0].id;

    // Hidden: nothing computed.
    let _ = app.update(Message::Grid(id, GridEvent::Select { row: 0, column: 0 }));
    assert!(app.stats.running.is_none());

    let _ = app.update(Message::Action(Action::StatisticsPane));
    assert_eq!(app.side_tab, SideTab::Stats);
    // The file's footer statistics while the pass runs.
    let view = app.stats_view(id, false);
    assert_eq!(view.columns.len(), 1);
    let (name, stats, partial) = &view.columns[0];
    assert_eq!(name, "id");
    let quick = stats.as_ref().unwrap();
    assert!(*partial && quick.max.is_some() && quick.distinct.is_none());
    assert_eq!(app.stats.running.as_ref().unwrap().columns, ["id"]);
    finish_stats(&mut app);
    let view = app.stats_view(id, false);
    let (_, full, partial) = &view.columns[0];
    assert!(!partial);
    assert_eq!(full.as_ref().unwrap().distinct, Some(1000));

    // Selecting more columns computes only the missing ones.
    let _ = app.update(Message::Grid(
        id,
        GridEvent::SelectColumns {
            column: 0,
            extend: false,
        },
    ));
    let _ = app.update(Message::Grid(
        id,
        GridEvent::SelectColumns {
            column: 1,
            extend: true,
        },
    ));
    assert_eq!(app.stats.running.as_ref().unwrap().columns, ["name"]);
    finish_stats(&mut app);
    assert!(app.stats.running.is_none());

    // The summary computes the rest; the pane keeps to the selection.
    let _ = app.update(Message::OpenSummary);
    assert!(matches!(app.dialog, Some(Dialog::Summary { .. })));
    assert_eq!(
        app.stats.running.as_ref().unwrap().columns,
        ["score", "flag"]
    );
    finish_stats(&mut app);
    assert_eq!(app.stats_view(id, true).columns.len(), 4);
    assert!(
        app.stats_view(id, true)
            .columns
            .iter()
            .all(|(_, _, partial)| !partial)
    );
    assert_eq!(app.stats_view(id, false).columns.len(), 2);
    let _ = app.update(Message::CloseDialog);

    // After an edit the statistics are recomputed (once the step is).
    let _ = app.update(Message::Grid(id, GridEvent::Select { row: 0, column: 2 }));
    let _ = app.update(Message::Grid(id, GridEvent::DeleteRows));
    let _ = app.update(Message::Grid(
        id,
        GridEvent::SelectColumns {
            column: 0,
            extend: false,
        },
    ));
    finish_stats(&mut app);
    let view = app.stats_view(id, false);
    assert_eq!(view.columns[0].1.as_ref().unwrap().count, 999);
    assert!(
        app.stats
            .cache
            .keys()
            .all(|(_, r, _)| *r == app.workbook.get(id).unwrap().revision())
    );

    // Switching tabs stops a pass.
    let _ = app.update(Message::Action(Action::Undo));
    assert!(app.stats.running.is_some());
    let _ = app.update(Message::SideTab(SideTab::Steps));
    assert!(app.stats.running.is_none());
}

#[test]
fn sort_from_ribbon_and_edit_step() {
    let dir = TempDir::new();
    let path = dir.join("m.parquet");
    fixtures::mixed_settings(&path);
    let mut app = app_with(&[&path]);
    let id = app.tabs[0].id;
    let id_at = |app: &App, row: usize| {
        let doc = app.workbook.get(id).unwrap();
        veta_core::display::format_batch(&doc.read(row..row + 1).unwrap()).unwrap()[0][0].clone()
    };

    // Opening a file starts on the first cell (#90).
    assert_eq!(app.tabs[0].grid.selected(), Some((0, 0)));
    let _ = app.update(Message::Action(Action::SortDescending));
    finish_compute(&mut app, id);
    assert_eq!(id_at(&app, 0).as_deref(), Some("999"));

    // Custom sort: score descending with nulls first, as a new step.
    let _ = app.update(Message::Grid(id, GridEvent::Select { row: 0, column: 2 }));
    let _ = app.update(Message::Action(Action::CustomSort));
    let _ = app.update(Message::Step(StepMessage::Sort(SortMessage::Direction(
        0,
        dialogs::Direction::Descending,
    ))));
    let _ = app.update(Message::Step(StepMessage::Sort(SortMessage::Nulls(
        dialogs::Nulls::First,
    ))));
    let _ = app.update(Message::Step(StepMessage::Sort(SortMessage::Apply)));
    finish_compute(&mut app, id);
    assert_eq!(app.workbook.get(id).unwrap().steps().len(), 2);
    let doc = app.workbook.get(id).unwrap();
    let first = veta_core::display::format_batch(&doc.read(0..1).unwrap()).unwrap();
    assert_eq!(first[0][2], None, "nulls first");
    let _ = app.update(Message::Action(Action::Undo));

    // Edit it into a two-key sort: flag, then id ascending.
    let _ = app.update(Message::EditStep(0));
    assert!(step_dialog::<SortDialog>(&app).is_some());
    let _ = app.update(Message::Step(StepMessage::Sort(SortMessage::Direction(
        0,
        dialogs::Direction::Ascending,
    ))));
    let _ = app.update(Message::Step(StepMessage::Sort(SortMessage::Add)));
    let _ = app.update(Message::Step(StepMessage::Sort(SortMessage::Column(
        0,
        "flag".into(),
    ))));
    let _ = app.update(Message::Step(StepMessage::Sort(SortMessage::Column(
        1,
        "id".into(),
    ))));
    let _ = app.update(Message::Step(StepMessage::Sort(SortMessage::Apply)));
    assert!(app.dialog.is_none());
    finish_compute(&mut app, id);
    assert_eq!(id_at(&app, 0).as_deref(), Some("1"));
    assert_eq!(id_at(&app, 500).as_deref(), Some("0"));
}

#[test]
fn cell_edit_steps_expand_to_list_their_edits() {
    let dir = TempDir::new();
    let path = dir.join("m.parquet");
    fixtures::mixed_settings(&path);
    let mut app = app_with(&[&path]);
    let id = app.tabs[0].id;
    for (row, value) in [(2, "7.25"), (4, "8.5")] {
        let _ = app.update(Message::Grid(id, GridEvent::Select { row, column: 2 }));
        let _ = app.update(Message::Grid(
            id,
            GridEvent::StartEdit {
                initial: Some(value.into()),
            },
        ));
        let _ = app.update(Message::CommitEdit);
    }
    let doc = app.workbook.get(id).unwrap();
    assert_eq!(doc.steps().len(), 1, "edits share one step");
    assert_eq!(
        crate::i18n::model::step_name(&doc.steps()[0]),
        "Edited 2 cells"
    );

    let _ = app.update(Message::ToggleStep(id, 0));
    assert!(app.tabs[0].expanded_steps.contains(&0));
    let _ = app.view();
    let _ = app.update(Message::ToggleStep(id, 0));
    assert!(app.tabs[0].expanded_steps.is_empty());
}
