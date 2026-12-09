//! App tests, by area, driven through `App::update` as the window would.
//! Shared helpers and general tests (theme, settings, menus) are here.

use super::*;
use crate::dialogs::{
    CastMessage, CollectMessage, ColumnMessage, CombineMessage, CustomMessage, FilterMessage,
    FormatMessage, MergeMessage, ReplaceMessage, SortMessage, SplitMessage,
};
use veta_core::arrow::datatypes::DataType;
use veta_testkit::{TempDir, fixtures};

mod clipboard;
mod columns;
mod documents;
mod editing;
mod nested;
mod rows;
mod steps;

fn app() -> App {
    let (themes, _) = theme::load_all(None);
    // English whatever the system language, so texts can be checked.
    let mut config = Config::default();
    config.appearance.language = Some("en-GB".into());
    let startup = Startup {
        config,
        config_path: None,
        themes,
        themes_dir: None,
        errors: Vec::new(),
    };
    App::new(startup, Vec::new()).0
}

fn app_with(paths: &[&Path]) -> App {
    let mut app = app();
    for path in paths {
        let doc = Document::open(path).unwrap();
        let _ = app.update(Message::Opened(path.to_path_buf(), Ok(Loaded::new(doc))));
        finish_reading_into_memory(&mut app);
    }
    app
}

/// Reads the file just opened into memory here, as the worker would.
fn finish_reading_into_memory(app: &mut App) {
    let transfer = app.transfers.last().expect("reading into memory");
    let (transfer, id) = (transfer.id, transfer.document.expect("of a document"));
    let job = app.workbook.get(id).and_then(Document::memory_job).unwrap();
    let _ = app.update(Message::InMemory(id, job.run(&mut |_| true)));
    let _ = app.update(Message::TransferDone(transfer));
}

/// Runs the background job started for document `id` here, as the worker
/// would.
fn finish_job(app: &mut App, id: DocumentId, target: Target) {
    let c = app.computing.as_ref().expect("a job running");
    assert_eq!((c.document, c.target), (id, target));
    let job = ComputeJob {
        frame: c.frame.clone(),
        step: c.step,
        // A count of an error column is the document's own.
        count: match target {
            Target::Check => app.workbook.get(id).and_then(|d| d.check_job()?.count),
            _ => None,
        },
    };
    let number = c.job;
    let result = job.run(&mut |_| true);
    let _ = app.update(Message::ComputeDone(id, number, result));
}

/// Runs the pending step of document `id` here.
fn finish_compute(app: &mut App, id: DocumentId) {
    finish_job(app, id, Target::Document);
}

/// Runs the pending count of a new cast's error column here.
fn finish_check(app: &mut App, id: DocumentId) {
    finish_job(app, id, Target::Check);
}

/// Runs the pending filter of document `id`'s tab here.
fn finish_filter(app: &mut App, id: DocumentId) {
    finish_job(app, id, Target::View);
}

/// Runs the pending statistics pass here, as the worker would.
fn finish_stats(app: &mut App) {
    let run = app.stats.running.as_ref().unwrap();
    let (id, revision) = (run.document, run.revision);
    let frame = app.workbook.get(id).unwrap().reader();
    let job = veta_core::stats::StatsJob::new(frame, run.columns.clone())
        .unwrap()
        .with_options(veta_core::stats::StatsOptions::ALL);
    let result = job.run(&mut |_| true);
    let _ = app.update(Message::StatsDone(id, revision, result));
}

#[test]
fn theme_follows_mode() {
    let mut app = app();
    assert_eq!(app.current_theme().name, theme::DEFAULT_LIGHT);
    let _ = app.update(Message::SystemMode(iced::theme::Mode::Dark));
    assert_eq!(app.current_theme().name, theme::DEFAULT_DARK);
    let _ = app.update(Message::Action(Action::Mode(ModePreference::Light)));
    assert_eq!(app.current_theme().name, theme::DEFAULT_LIGHT);
}

#[test]
fn missing_theme_falls_back_to_built_in() {
    let (themes, _) = theme::load_all(None);
    let mut config = Config::default();
    config.appearance.mode = ModePreference::Dark;
    config.appearance.dark_theme = "Gone".into();
    assert_eq!(pick_theme(&themes, &config, None).name, theme::DEFAULT_DARK);
}

#[test]
fn settings_dialog_saves_config() {
    let mut app = app();
    let _ = app.update(Message::Action(Action::Settings));
    assert!(matches!(app.dialog, Some(Dialog::Settings(_))));
    let _ = app.update(Message::Settings(SettingsMessage::Mode(
        ModePreference::Dark,
    )));
    let _ = app.update(Message::Settings(SettingsMessage::Save));
    assert!(app.dialog.is_none());
    assert_eq!(app.config.appearance.mode, ModePreference::Dark);

    let _ = app.update(Message::Action(Action::About));
    let _ = app.update(Message::CloseDialog);
    assert!(app.dialog.is_none());
}

#[test]
fn zoom_and_table_font_size() {
    use super::actions::{ZOOM_LEVELS, zoom_step};
    assert_eq!(zoom_step(100, 1), 110);
    assert_eq!(zoom_step(100, -2), 80);
    assert_eq!(zoom_step(300, 1), 300, "stops at the last level");
    assert_eq!(zoom_step(50, -1), 50);
    assert_eq!(zoom_step(105, -1), 100, "off-level zooms snap to a level");
    assert_eq!(ZOOM_LEVELS.len(), 13);

    let dir = TempDir::new();
    let path = dir.join("m.parquet");
    fixtures::mixed_settings(&path);
    let mut app = app_with(&[&path]);
    let interface = app.interface_font().1;
    let size = |app: &App| app.tabs[0].grid.text_size();
    assert_eq!(size(&app), interface);
    let _ = app.update(Message::Action(Action::ZoomIn));
    assert_eq!(app.config.appearance.zoom, 110);
    assert!((size(&app) - interface * 1.1).abs() < 1e-4);
    // Ctrl+wheel over the table zooms too.
    let id = app.tabs[0].id;
    let _ = app.update(Message::Grid(id, GridEvent::Zoom(-2)));
    assert_eq!(app.config.appearance.zoom, 90);
    let _ = app.update(Message::Action(Action::ZoomReset));
    assert_eq!(size(&app), interface);

    // The table has its own size; the interface keeps its own.
    let _ = app.update(Message::Action(Action::Settings));
    let _ = app.update(Message::Settings(SettingsMessage::TableFontSize(
        "20".into(),
    )));
    let _ = app.update(Message::Settings(SettingsMessage::Save));
    assert_eq!(app.config.appearance.table_font_size, Some(20.0));
    assert_eq!(size(&app), 20.0);
    assert_eq!(app.interface_font().1, interface);
    let _ = app.update(Message::Action(Action::ZoomOut));
    assert!((size(&app) - 18.0).abs() < 1e-4);
}

#[test]
fn menu_sections_follow_the_target() {
    use veta_core::arrow::datatypes::{DataType, Field, Fields};
    let titles = |target, column_type: Option<&DataType>| -> Vec<&str> {
        panes::menu_sections(target, 1, 1, column_type, None)
            .into_iter()
            .map(|(title, _)| title)
            .collect()
    };
    let point = DataType::Struct(Fields::from(vec![Field::new("x", DataType::Int64, true)]));
    assert_eq!(titles(MenuTarget::Blank, None), ["ST_MENU_SECTION_ADD"]);
    assert_eq!(
        titles(MenuTarget::Rows, None),
        ["ST_MENU_SECTION_CLIPBOARD", "ST_MENU_SECTION_ROWS"]
    );
    assert_eq!(
        titles(MenuTarget::Cell, Some(&DataType::Int64)),
        [
            "ST_MENU_SECTION_CLIPBOARD",
            "ST_MENU_SECTION_CELL",
            "ST_MENU_SECTION_FILTER",
            "ST_MENU_SECTION_ROWS"
        ]
    );
    assert_eq!(
        titles(MenuTarget::Column(0), Some(&point)),
        [
            "ST_MENU_SECTION_CLIPBOARD",
            "ST_MENU_SECTION_COLUMN",
            "ST_MENU_SECTION_DATA"
        ]
    );
    // Adding inside a struct or list stays, in the Column or Cell section.
    let last = |target, column_type: &DataType| {
        let sections = panes::menu_sections(target, 1, 1, Some(column_type), None);
        sections[1].1.last().map(|(_, label, _, _)| label.clone())
    };
    let tags = DataType::new_list(DataType::Utf8, true);
    assert_eq!(
        last(MenuTarget::Column(0), &point).as_deref(),
        Some("Add field…")
    );
    assert_eq!(
        last(MenuTarget::Cell, &tags).as_deref(),
        Some("Add item at the end")
    );
}

/// The open step dialog, if it is a `D`.
fn step_dialog<D: 'static>(app: &App) -> Option<&D> {
    match &app.dialog {
        Some(Dialog::Step { dialog, .. }) => dialog.as_any().downcast_ref(),
        _ => None,
    }
}

#[test]
fn missing_font_message_clears_once_fixed() {
    use crate::settings::FontChoice;
    let mut app = app();
    app.config.appearance.font_family = Some("No Such Font 123".into());
    let message = missing_font(&app.config, app.current_theme()).unwrap();
    assert!(message.contains("No Such Font 123"));
    app.errors.push(message);
    let _ = app.update(Message::Action(Action::Settings));
    let _ = app.update(Message::Settings(SettingsMessage::FontFamily(
        FontChoice::Theme,
    )));
    let _ = app.update(Message::Settings(SettingsMessage::Save));
    assert_eq!(app.config.appearance.font_family, None);
    assert!(app.errors.is_empty());
}
