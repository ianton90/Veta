//! Settings and About dialogs, the persisted config and themes.
//!
//! Here: the settings being edited ([`Draft`]) and applying them;
//! `choices.rs`: the lists they pick from; `view.rs`: the dialogs;
//! `config.rs`: the saved config; `theme.rs`: themes.

pub mod config;
pub mod theme;

mod choices;
mod view;

pub use choices::{FontChoice, FormatChoice, Language};
pub use view::{about, view};

use crate::i18n::{tr, tr_with};
use iced::Font;
use veta_core::{Compression, FormatVersion, StatisticsLevel, WriterSettings};

use crate::dialogs::Level;
use crate::settings::config::{Config, ModePreference, NewFiles};
use crate::settings::theme::VetaTheme;

/// Settings being edited; applied to [`Config`] on save.
#[derive(Debug, Clone)]
pub struct Draft {
    language: Language,
    mode: ModePreference,
    light_theme: String,
    dark_theme: String,
    font_family: FontChoice,
    /// The font list: the theme's, a missing saved font, the installed ones.
    fonts: Vec<FontChoice>,
    /// Text typed to narrow the font list.
    font_search: String,
    /// The font the theme gives (shown for [`FontChoice::Theme`]).
    theme_font: Font,
    /// The theme's interface text size, used when none is typed.
    theme_size: f32,
    font_size: String,
    table_font_size: String,
    date_format: FormatChoice,
    /// The pattern typed for a custom date format.
    date_custom: String,
    timestamp_format: FormatChoice,
    timestamp_custom: String,
    memory_mib: String,
    /// Shown when `memory_mib` is empty: the default budget.
    memory_placeholder: String,
    /// Defaults for new files; `row_group` is the text being typed.
    new_files: WriterSettings,
    row_group: String,
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum SettingsMessage {
    Language(Language),
    Mode(ModePreference),
    LightTheme(String),
    DarkTheme(String),
    FontFamily(FontChoice),
    FontSearch(String),
    FontSize(String),
    TableFontSize(String),
    /// The − and + beside the interface (`false`) or table (`true`) font
    /// size: a point smaller or larger.
    StepFontSize {
        table: bool,
        by: f32,
    },
    DateFormat(FormatChoice),
    DateCustom(String),
    TimestampFormat(FormatChoice),
    TimestampCustom(String),
    Memory(String),
    Compression(Compression),
    Level(Level),
    Dictionary(bool),
    Statistics(StatisticsLevel),
    Version(FormatVersion),
    RowGroup(String),
    Save,
    Cancel,
}

/// Result of a settings message.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Editing,
    Saved(Box<Config>),
    Cancelled,
}

impl Draft {
    /// The settings of `config`; `theme` is the theme in use, for what
    /// "theme default" means.
    pub fn new(config: &Config, theme: &VetaTheme) -> Self {
        let a = &config.appearance;
        Self {
            language: Language::of(config.language()),
            mode: a.mode,
            light_theme: a.light_theme.clone(),
            dark_theme: a.dark_theme.clone(),
            font_family: FontChoice::of(a.font_family.as_deref()),
            fonts: std::iter::once(FontChoice::Theme)
                .chain(match FontChoice::of(a.font_family.as_deref()) {
                    missing @ FontChoice::Missing(_) => Some(missing),
                    _ => None,
                })
                .chain(
                    crate::fonts::families()
                        .iter()
                        .map(|f| FontChoice::Installed(f)),
                )
                .collect(),
            font_search: String::new(),
            theme_font: crate::fonts::resolve(theme.font_family.as_deref()),
            theme_size: theme.font_size,
            font_size: a.font_size.map(|s| s.to_string()).unwrap_or_default(),
            table_font_size: a.table_font_size.map(|s| s.to_string()).unwrap_or_default(),
            date_format: FormatChoice::of(a.date_format.as_deref(), false).0,
            date_custom: FormatChoice::of(a.date_format.as_deref(), false).1,
            timestamp_format: FormatChoice::of(a.timestamp_format.as_deref(), true).0,
            timestamp_custom: FormatChoice::of(a.timestamp_format.as_deref(), true).1,
            memory_placeholder: tr_with(
                "ST_SETTINGS_MEMORY_AUTOMATIC",
                &[(
                    "mib",
                    &(veta_core::memory::default_budget() / (1024 * 1024)),
                )],
            ),
            memory_mib: config
                .data
                .memory_budget_mib
                .map(|mib| mib.to_string())
                .unwrap_or_default(),
            new_files: config.new_files.settings(),
            row_group: config.new_files.settings().max_row_group_rows.to_string(),
            error: None,
        }
    }

    pub fn update(&mut self, message: SettingsMessage, config: &Config) -> Outcome {
        match message {
            SettingsMessage::Language(language) => self.language = language,
            SettingsMessage::Mode(mode) => self.mode = mode,
            SettingsMessage::LightTheme(name) => self.light_theme = name,
            SettingsMessage::DarkTheme(name) => self.dark_theme = name,
            SettingsMessage::FontFamily(family) => self.font_family = family,
            SettingsMessage::FontSearch(search) => self.font_search = search,
            SettingsMessage::FontSize(size) => self.font_size = size,
            SettingsMessage::TableFontSize(size) => self.table_font_size = size,
            SettingsMessage::StepFontSize { table, by } => {
                let (interface, table_size) = self.sample_sizes();
                let (current, field) = match table {
                    false => (interface, &mut self.font_size),
                    true => (table_size, &mut self.table_font_size),
                };
                // From the number typed, even out of range (100 then − gives
                // 48); else, empty or not a number, from the default.
                let typed = field.trim().replace(',', ".").parse::<f32>().ok();
                let from = typed
                    .filter(|n| n.is_finite())
                    .or(current.ok())
                    .unwrap_or(self.theme_size);
                let size = (from.round() + by).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                *field = size.to_string();
            }
            SettingsMessage::DateFormat(choice) => self.date_format = choice,
            SettingsMessage::DateCustom(text) => self.date_custom = text,
            SettingsMessage::TimestampFormat(choice) => self.timestamp_format = choice,
            SettingsMessage::TimestampCustom(text) => self.timestamp_custom = text,
            SettingsMessage::Memory(mib) => self.memory_mib = mib,
            SettingsMessage::Compression(c) => {
                let d = &mut self.new_files.default_column;
                let level = d
                    .compression
                    .level()
                    .filter(|l| c.level_range().is_some_and(|r| r.contains(l)));
                d.compression = c.with_level(level);
            }
            SettingsMessage::Level(level) => {
                let d = &mut self.new_files.default_column;
                d.compression = d.compression.with_level(level.0);
            }
            SettingsMessage::Dictionary(on) => self.new_files.default_column.dictionary = on,
            SettingsMessage::Statistics(s) => self.new_files.default_column.statistics = s,
            SettingsMessage::Version(v) => self.new_files.format_version = v,
            SettingsMessage::RowGroup(rows) => self.row_group = rows,
            SettingsMessage::Cancel => return Outcome::Cancelled,
            SettingsMessage::Save => match self.apply(config) {
                Ok(config) => return Outcome::Saved(Box::new(config)),
                Err(e) => self.error = Some(e),
            },
        }
        Outcome::Editing
    }

    /// The interface and table text sizes typed (or their defaults), for
    /// the samples; why not while one isn't a valid size.
    fn sample_sizes(&self) -> (Result<f32, String>, Result<f32, String>) {
        let interface =
            parse_font_size(&self.font_size).map(|size| size.unwrap_or(self.theme_size));
        let table = match parse_font_size(&self.table_font_size) {
            Ok(Some(size)) => Ok(size),
            Ok(None) => Ok(interface.clone().unwrap_or(self.theme_size)),
            Err(e) => Err(e),
        };
        (interface, table)
    }

    fn apply(&self, config: &Config) -> Result<Config, String> {
        let table_font_size = parse_font_size(&self.table_font_size)?;
        let font_size = parse_font_size(&self.font_size)?;
        let date_format = self.date_format.resolve(&self.date_custom)?;
        let timestamp_format = self.timestamp_format.resolve(&self.timestamp_custom)?;
        // Empty: the default, half of RAM.
        let memory = match self.memory_mib.trim() {
            "" => None,
            text => {
                let mib: u64 = text
                    .parse()
                    .map_err(|_| tr_with("ST_SETTINGS_MEMORY_NOT_NUMBER", &[("value", &text)]))?;
                if mib < 64 {
                    return Err(tr("ST_SETTINGS_MEMORY_MINIMUM"));
                }
                Some(mib)
            }
        };
        let row_group: usize = match self.row_group.trim().parse() {
            Ok(rows) if rows > 0 => rows,
            _ => return Err(tr("ST_SETTINGS_ROW_GROUP_INVALID")),
        };
        let mut new_files = self.new_files.clone();
        new_files.max_row_group_rows = row_group;

        let mut config = config.clone();
        let a = &mut config.appearance;
        a.language = Some(self.language.locale.to_owned());
        a.mode = self.mode;
        a.light_theme = self.light_theme.clone();
        a.dark_theme = self.dark_theme.clone();
        a.font_family = self.font_family.family();
        a.font_size = font_size;
        a.table_font_size = table_font_size;
        a.date_format = date_format;
        a.timestamp_format = timestamp_format;
        config.data.memory_budget_mib = memory;
        config.new_files = NewFiles::from_settings(&new_files);
        Ok(config)
    }
}

/// Font sizes Settings takes.
const MIN_FONT_SIZE: f32 = 6.0;
const MAX_FONT_SIZE: f32 = 48.0;

/// A font size typed in Settings: empty for the default, else 6 to 48
/// (with a point or a comma before decimals).
fn parse_font_size(text: &str) -> Result<Option<f32>, String> {
    match text.trim() {
        "" => Ok(None),
        s => {
            let size: f32 = s
                .replace(',', ".")
                .parse()
                .map_err(|_| tr_with("ST_SETTINGS_FONT_SIZE_NOT_NUMBER", &[("value", &s)]))?;
            if !(MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&size) {
                return Err(tr("ST_SETTINGS_FONT_SIZE_RANGE"));
            }
            Ok(Some(size))
        }
    }
}

#[cfg(test)]
mod tests;
