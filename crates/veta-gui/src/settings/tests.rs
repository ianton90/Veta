//! Tests for the Settings dialog.

use super::*;

fn theme() -> VetaTheme {
    crate::settings::theme::load_all(None).0.remove(0)
}

#[test]
fn save_validates_and_applies() {
    let config = Config::default();
    let mut draft = Draft::new(&config, &theme());
    assert_eq!(
        draft.update(SettingsMessage::FontSize("big".into()), &config),
        Outcome::Editing
    );
    assert_eq!(
        draft.update(SettingsMessage::Save, &config),
        Outcome::Editing
    );
    assert!(draft.error.as_deref().unwrap().contains("not a number"));

    draft.update(SettingsMessage::FontSize("16".into()), &config);
    draft.update(SettingsMessage::Memory("512".into()), &config);
    draft.update(SettingsMessage::Mode(ModePreference::Dark), &config);
    draft.update(SettingsMessage::FontFamily(FontChoice::Theme), &config);
    let Outcome::Saved(saved) = draft.update(SettingsMessage::Save, &config) else {
        panic!("expected save");
    };
    assert_eq!(saved.appearance.font_size, Some(16.0));
    assert_eq!(saved.appearance.font_family, None);
    assert_eq!(saved.appearance.mode, ModePreference::Dark);
    assert_eq!(saved.data.memory_budget_mib, Some(512));
}

#[test]
fn samples_follow_the_typed_sizes() {
    let config = Config::default();
    let theme = theme();
    let mut draft = Draft::new(&config, &theme);
    let default = Ok(theme.font_size);
    assert_eq!(draft.sample_sizes(), (default.clone(), default.clone()));
    draft.update(SettingsMessage::TableFontSize("20,5".into()), &config);
    assert_eq!(draft.sample_sizes(), (default.clone(), Ok(20.5)));
    draft.update(SettingsMessage::FontSize("100".into()), &config);
    draft.update(SettingsMessage::TableFontSize("".into()), &config);
    let (interface, table) = draft.sample_sizes();
    assert!(interface.is_err());
    // Same as the interface, which isn't a size: the theme's.
    assert_eq!(table, default);
}

#[test]
fn font_sizes_step_from_what_is_typed() {
    let config = Config::default();
    let theme = theme();
    let mut draft = Draft::new(&config, &theme);
    let step = |table, by| SettingsMessage::StepFontSize { table, by };
    // Empty: from the theme's size.
    draft.update(step(false, 1.0), &config);
    assert_eq!(draft.font_size, (theme.font_size.round() + 1.0).to_string());
    // The table follows the interface until it has its own.
    draft.update(SettingsMessage::FontSize("12".into()), &config);
    draft.update(step(true, -1.0), &config);
    assert_eq!(draft.table_font_size, "11");
    // Within 6 to 48, from the number typed even when out of range.
    draft.update(SettingsMessage::FontSize("48".into()), &config);
    draft.update(step(false, 1.0), &config);
    assert_eq!(draft.font_size, "48");
    draft.update(SettingsMessage::FontSize("100".into()), &config);
    draft.update(step(false, -1.0), &config);
    assert_eq!(draft.font_size, "48");
    draft.update(SettingsMessage::FontSize("5".into()), &config);
    draft.update(step(false, 1.0), &config);
    assert_eq!(draft.font_size, "6");
    // Not a number: from the theme's size.
    draft.update(SettingsMessage::FontSize("big".into()), &config);
    draft.update(step(false, 1.0), &config);
    assert_eq!(draft.font_size, (theme.font_size.round() + 1.0).to_string());
}

#[test]
fn date_formats_from_the_list_or_typed() {
    let mut config = Config::default();
    config.appearance.timestamp_format = Some("%H:%M %d-%m".into());
    let theme = theme();
    let mut draft = Draft::new(&config, &theme);
    assert_eq!(draft.date_format, FormatChoice::all(false)[0]);
    assert!(draft.timestamp_format.custom);
    assert_eq!(draft.timestamp_custom, "%H:%M %d-%m");
    assert_eq!(FormatChoice::all(false)[1].to_string(), "31/01/2024");

    draft.update(
        SettingsMessage::DateFormat(FormatChoice::all(false)[1]),
        &config,
    );
    draft.update(SettingsMessage::TimestampCustom("%Q".into()), &config);
    assert_eq!(
        draft.update(SettingsMessage::Save, &config),
        Outcome::Editing
    );
    assert!(draft.error.as_deref().unwrap().contains("%Q"));
    draft.update(
        SettingsMessage::TimestampFormat(FormatChoice::all(true)[0]),
        &config,
    );
    let Outcome::Saved(saved) = draft.update(SettingsMessage::Save, &config) else {
        panic!("expected save");
    };
    assert_eq!(saved.appearance.date_format.as_deref(), Some("%d/%m/%Y"));
    assert_eq!(saved.appearance.timestamp_format, None);
}

#[test]
fn missing_font_is_kept() {
    let mut config = Config::default();
    config.appearance.font_family = Some("No Such Font 123".into());
    let mut draft = Draft::new(&config, &theme());
    let missing = FontChoice::Missing("No Such Font 123".into());
    assert_eq!(draft.font_family, missing);
    assert_eq!(draft.fonts[..2], [FontChoice::Theme, missing]);
    let Outcome::Saved(saved) = draft.update(SettingsMessage::Save, &config) else {
        panic!("expected save");
    };
    assert_eq!(saved.appearance.font_family, config.appearance.font_family);
    if let Some(installed) = crate::fonts::families().first() {
        draft.update(
            SettingsMessage::FontFamily(FontChoice::Installed(installed)),
            &config,
        );
        let Outcome::Saved(saved) = draft.update(SettingsMessage::Save, &config) else {
            panic!("expected save");
        };
        assert_eq!(saved.appearance.font_family.as_ref(), Some(installed));
    }
}

#[test]
fn language_is_saved_by_locale() {
    let config = Config::default();
    let mut draft = Draft::new(&config, &theme());
    let spanish = Language::of("es-ES");
    assert_eq!(spanish.to_string(), "Español (España)");
    draft.update(SettingsMessage::Language(spanish), &config);
    let Outcome::Saved(saved) = draft.update(SettingsMessage::Save, &config) else {
        panic!("expected save");
    };
    assert_eq!(saved.appearance.language.as_deref(), Some("es-ES"));
    assert_eq!(saved.language(), "es-ES");
}

#[test]
fn memory_budget_has_minimum() {
    let config = Config::default();
    let mut draft = Draft::new(&config, &theme());
    draft.update(SettingsMessage::Memory("4".into()), &config);
    assert_eq!(
        draft.update(SettingsMessage::Save, &config),
        Outcome::Editing
    );
    assert!(draft.error.is_some());
}

#[test]
fn cancel() {
    let config = Config::default();
    let mut draft = Draft::new(&config, &theme());
    assert_eq!(
        draft.update(SettingsMessage::Cancel, &config),
        Outcome::Cancelled
    );
}

#[test]
fn writer_defaults_for_new_files() {
    let config = Config::default();
    let mut draft = Draft::new(&config, &theme());
    draft.update(
        SettingsMessage::Compression(Compression::Zstd(None)),
        &config,
    );
    draft.update(SettingsMessage::Level(Level(Some(5))), &config);
    draft.update(SettingsMessage::Statistics(StatisticsLevel::Chunk), &config);
    draft.update(SettingsMessage::RowGroup("0".into()), &config);
    assert_eq!(
        draft.update(SettingsMessage::Save, &config),
        Outcome::Editing
    );
    draft.update(SettingsMessage::RowGroup("5000".into()), &config);
    let Outcome::Saved(saved) = draft.update(SettingsMessage::Save, &config) else {
        panic!("expected save");
    };
    assert_eq!(saved.new_files.compression, "zstd(5)");
    let settings = saved.new_files.settings();
    assert_eq!(
        settings.default_column.compression,
        Compression::Zstd(Some(5))
    );
    assert_eq!(settings.default_column.statistics, StatisticsLevel::Chunk);
    assert_eq!(settings.max_row_group_rows, 5000);
    // Round trip through config.toml text.
    let text = toml::to_string(&saved).unwrap();
    let back: Config = toml::from_str(&text).unwrap();
    assert_eq!(back.new_files, saved.new_files);
}
