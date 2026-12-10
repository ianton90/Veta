//! Settings and About dialogs, the persisted config and themes.

pub mod config;
pub mod theme;

use crate::fonts::{checkbox, pick_list, text, text_input};
use std::path::Path;

use crate::i18n::{Translations, tr, tr_with};
use iced::widget::{button, column, container, row, scrollable};
use iced::{Alignment, Element, Font, Length};
use veta_core::{Compression, FormatVersion, StatisticsLevel, WriterSettings};

use crate::dialogs::{Level, card, level_picker};
use crate::settings::config::{Config, ModePreference, NewFiles};
use crate::settings::theme::{Mode, Tokens, VetaTheme};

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

/// An entry of the font list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontChoice {
    /// The theme's font (the platform's when the theme names none).
    Theme,
    Installed(&'static str),
    /// A saved font that isn't installed; kept until another is chosen.
    Missing(String),
}

impl FontChoice {
    fn of(family: Option<&str>) -> Self {
        match family {
            None => Self::Theme,
            Some(f) => {
                crate::fonts::find(f).map_or_else(|| Self::Missing(f.to_owned()), Self::Installed)
            }
        }
    }

    /// The font to draw this entry's name in: the font itself.
    fn font(&self, theme_font: Font) -> Font {
        match self {
            Self::Theme => theme_font,
            Self::Installed(name) => Font::with_name(name),
            Self::Missing(_) => crate::fonts::font(),
        }
    }

    fn family(&self) -> Option<String> {
        match self {
            Self::Theme => None,
            Self::Installed(f) => Some((*f).to_owned()),
            Self::Missing(f) => Some(f.clone()),
        }
    }
}

impl std::fmt::Display for FontChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Theme => f.write_str(&tr("ST_SETTINGS_THEME_DEFAULT")),
            Self::Installed(name) => f.write_str(name),
            Self::Missing(name) => {
                f.write_str(&tr_with("ST_SETTINGS_FONT_MISSING", &[("font", name)]))
            }
        }
    }
}

/// Date formats offered besides ISO 8601 (chrono patterns).
const DATE_PRESETS: [&str; 5] = ["%d/%m/%Y", "%m/%d/%Y", "%d.%m.%Y", "%d %b %Y", "%b %d, %Y"];
/// Timestamp formats offered besides ISO 8601.
const TIMESTAMP_PRESETS: [&str; 4] = [
    "%Y-%m-%d %H:%M:%S",
    "%d/%m/%Y %H:%M:%S",
    "%m/%d/%Y %I:%M:%S %p",
    "%d %b %Y %H:%M",
];

/// An entry of a date or timestamp format list: ISO 8601 (`format` and
/// `custom` unset), a preset, or a pattern typed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatChoice {
    format: Option<&'static str>,
    custom: bool,
    timestamp: bool,
}

impl FormatChoice {
    /// ISO, the presets and Custom, for dates or timestamps.
    fn all(timestamp: bool) -> Vec<FormatChoice> {
        let presets: &[&'static str] = match timestamp {
            true => &TIMESTAMP_PRESETS,
            false => &DATE_PRESETS,
        };
        let choice = |format, custom| FormatChoice {
            format,
            custom,
            timestamp,
        };
        std::iter::once(choice(None, false))
            .chain(presets.iter().map(|f| choice(Some(*f), false)))
            .chain(std::iter::once(choice(None, true)))
            .collect()
    }

    /// The choice for a saved format, and the text of a custom one.
    fn of(saved: Option<&str>, timestamp: bool) -> (FormatChoice, String) {
        let all = Self::all(timestamp);
        match saved {
            None => (all[0], String::new()),
            Some(f) => match all.iter().find(|c| c.format == Some(f)) {
                Some(preset) => (*preset, String::new()),
                None => (all[all.len() - 1], f.to_owned()),
            },
        }
    }

    /// The format to save: none for ISO, the preset or the typed pattern
    /// (an error if it can't be used).
    fn resolve(self, custom: &str) -> Result<Option<String>, String> {
        if !self.custom {
            return Ok(self.format.map(str::to_owned));
        }
        sample(custom, self.timestamp).map(|_| Some(custom.to_owned()))
    }
}

/// 31 January 2024 (09:30:15 for timestamps) written with `format`.
fn sample(format: &str, timestamp: bool) -> Result<String, String> {
    use veta_core::display::DateFormats;
    let written = match timestamp {
        true => DateFormats::sample_timestamp(format),
        false => DateFormats::sample_date(format),
    };
    written.map_err(|e| crate::i18n::errors::error_text(&e))
}

impl std::fmt::Display for FormatChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.custom, self.format) {
            (true, _) => f.write_str(&tr("ST_SETTINGS_FORMAT_CUSTOM")),
            (false, None) => {
                let iso = match self.timestamp {
                    true => "2024-01-31T09:30:15",
                    false => "2024-01-31",
                };
                f.write_str(&tr_with("ST_SETTINGS_FORMAT_ISO", &[("sample", &iso)]))
            }
            (false, Some(format)) => {
                f.write_str(&sample(format, self.timestamp).unwrap_or_default())
            }
        }
    }
}

/// A language in the picker: its locale, shown by its own name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Language {
    pub locale: &'static str,
    name: String,
}

impl Language {
    pub fn all() -> Vec<Language> {
        Translations::global()
            .languages()
            .into_iter()
            .map(|(locale, name)| Language { locale, name })
            .collect()
    }

    fn of(locale: &str) -> Language {
        let all = Language::all();
        let found = all.iter().find(|l| l.locale == locale).cloned();
        found.unwrap_or_else(|| all[0].clone())
    }
}

impl std::fmt::Display for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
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

pub fn view<'a>(
    draft: &'a Draft,
    themes: &'a [VetaTheme],
    themes_dir: Option<&'a Path>,
    tokens: Tokens,
) -> Element<'a, SettingsMessage> {
    let names = |mode: Mode| -> Vec<String> {
        themes
            .iter()
            .filter(|t| t.mode == mode)
            .map(|t| t.name.clone())
            .collect()
    };

    let label = |s: String| text(s).width(160);
    let field_row = |l: String, input: Element<'a, SettingsMessage>| {
        row![label(l), input].spacing(12).align_y(Alignment::Center)
    };
    let note = |s: String| text(s).color(tokens.muted_text);
    let chosen_font = draft.font_family.font(draft.theme_font);
    let (interface_size, table_size) = draft.sample_sizes();
    // Sample text in the chosen font at a size, under its field, or why
    // what is typed isn't a size.
    let sample = move |size: Result<f32, String>| -> Element<'a, SettingsMessage> {
        let shown: Element<'a, SettingsMessage> = match size {
            Ok(size) => text(tr("ST_SETTINGS_FONT_SAMPLE"))
                .font(chosen_font)
                .size(size)
                .into(),
            Err(why) => text(why).color(tokens.danger).into(),
        };
        row![iced::widget::Space::new().width(160), shown]
            .spacing(12)
            .into()
    };

    let appearance = column![
        section(tr("ST_SETTINGS_SECTION_APPEARANCE")),
        field_row(
            tr("ST_SETTINGS_LANGUAGE"),
            pick_list(
                Language::all(),
                Some(draft.language.clone()),
                SettingsMessage::Language
            )
            .width(220)
            .into()
        ),
        field_row(
            tr("ST_SETTINGS_MODE"),
            pick_list(ModePreference::ALL, Some(draft.mode), SettingsMessage::Mode)
                .width(220)
                .into()
        ),
        field_row(
            tr("ST_SETTINGS_LIGHT_THEME"),
            pick_list(
                names(Mode::Light),
                Some(draft.light_theme.clone()),
                SettingsMessage::LightTheme
            )
            .width(220)
            .into()
        ),
        field_row(
            tr("ST_SETTINGS_DARK_THEME"),
            pick_list(
                names(Mode::Dark),
                Some(draft.dark_theme.clone()),
                SettingsMessage::DarkTheme
            )
            .width(220)
            .into()
        ),
        field_row(tr("ST_SETTINGS_FONT_FAMILY"), font_list(draft, tokens)),
        field_row(
            tr("ST_SETTINGS_FONT_SIZE"),
            size_field(
                text_input(&tr("ST_SETTINGS_THEME_DEFAULT"), &draft.font_size)
                    .on_input(SettingsMessage::FontSize),
                false
            )
        ),
        sample(interface_size),
        field_row(
            tr("ST_SETTINGS_TABLE_FONT_SIZE"),
            size_field(
                text_input(&tr("ST_SETTINGS_TABLE_SAME"), &draft.table_font_size)
                    .on_input(SettingsMessage::TableFontSize),
                true
            )
        ),
        sample(table_size),
        note(tr("ST_SETTINGS_ZOOM_NOTE")),
        date_field(
            tr("ST_SETTINGS_DATE_FORMAT"),
            draft.date_format,
            &draft.date_custom,
            SettingsMessage::DateFormat,
            SettingsMessage::DateCustom,
            tokens,
        ),
        date_field(
            tr("ST_SETTINGS_TIMESTAMP_FORMAT"),
            draft.timestamp_format,
            &draft.timestamp_custom,
            SettingsMessage::TimestampFormat,
            SettingsMessage::TimestampCustom,
            tokens,
        ),
        note(tr("ST_SETTINGS_FORMAT_NOTE")),
        note(match themes_dir {
            Some(dir) => tr_with("ST_SETTINGS_THEMES_DIR", &[("dir", &dir.display())]),
            None => tr("ST_SETTINGS_THEMES_NO_DIR"),
        }),
    ]
    .spacing(10);

    let data = column![
        section(tr("ST_SETTINGS_SECTION_DATA")),
        field_row(
            tr("ST_SETTINGS_MEMORY"),
            text_input(&draft.memory_placeholder, &draft.memory_mib)
                .on_input(SettingsMessage::Memory)
                .width(220)
                .into()
        ),
        note(tr("ST_SETTINGS_MEMORY_NOTE")),
    ]
    .spacing(10);

    let d = &draft.new_files.default_column;
    let new_files = column![
        section(tr("ST_SETTINGS_SECTION_NEW_FILES")),
        field_row(
            tr("ST_SETTINGS_COMPRESSION"),
            row![
                pick_list(
                    Compression::CHOICES,
                    Some(d.compression.without_level()),
                    SettingsMessage::Compression
                )
                .width(130),
                level_picker(d.compression, 82.0, SettingsMessage::Level),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        ),
        field_row(
            tr("ST_SETTINGS_STATISTICS"),
            pick_list(
                StatisticsLevel::ALL,
                Some(d.statistics),
                SettingsMessage::Statistics
            )
            .width(220)
            .into()
        ),
        field_row(
            tr("ST_SETTINGS_FORMAT_VERSION"),
            pick_list(
                FormatVersion::ALL,
                Some(draft.new_files.format_version),
                SettingsMessage::Version
            )
            .width(220)
            .into()
        ),
        field_row(
            tr("ST_SETTINGS_ROW_GROUP"),
            text_input("1048576", &draft.row_group)
                .on_input(SettingsMessage::RowGroup)
                .width(220)
                .into()
        ),
        field_row(
            tr("ST_SETTINGS_DICTIONARY"),
            checkbox(d.dictionary)
                .on_toggle(SettingsMessage::Dictionary)
                .into()
        ),
        note(tr("ST_SETTINGS_NEW_FILES_NOTE")),
    ]
    .spacing(10);

    let mut body = column![
        text(tr("ST_SETTINGS_TITLE")).size(20),
        iced::widget::scrollable(
            column![appearance, data, new_files]
                .spacing(22)
                .padding(iced::Padding::ZERO.right(18))
        )
        .height(Length::Fixed(520.0)),
    ]
    .spacing(22);
    if let Some(error) = &draft.error {
        body = body.push(text(error).style(iced::widget::text::danger));
    }
    body = body.push(
        row![
            iced::widget::Space::new().width(Length::Fill),
            button(text(tr("ST_COMMON_CANCEL")))
                .style(button::secondary)
                .on_press(SettingsMessage::Cancel),
            button(text(tr("ST_COMMON_SAVE"))).on_press(SettingsMessage::Save),
        ]
        .spacing(8),
    );

    card(body.into(), tokens, 520.0)
}

pub fn about<'a, Message: Clone + 'a>(close: Message, tokens: Tokens) -> Element<'a, Message> {
    let body = column![
        text("Veta").size(22),
        text(tr_with(
            "ST_ABOUT_VERSION",
            &[("version", &veta_core::version::LONG)]
        )),
        text(tr("ST_ABOUT_TAGLINE")),
        text(tr("ST_ABOUT_LICENSE")).color(tokens.muted_text),
        row![
            iced::widget::Space::new().width(Length::Fill),
            button(text(tr("ST_COMMON_CLOSE"))).on_press(close),
        ],
    ]
    .spacing(12);
    card(body.into(), tokens, 380.0)
}

/// Font sizes Settings takes.
const MIN_FONT_SIZE: f32 = 6.0;
const MAX_FONT_SIZE: f32 = 48.0;

/// A font size field with − and + beside it, together as wide as the
/// other fields.
fn size_field<'a>(
    input: iced::widget::TextInput<'a, SettingsMessage>,
    table: bool,
) -> Element<'a, SettingsMessage> {
    let step = |label: &'static str, by: f32| {
        button(text(label).center().width(Length::Fill))
            .width(32)
            .style(button::secondary)
            .on_press(SettingsMessage::StepFontSize { table, by })
    };
    row![step("−", -1.0), input.width(Length::Fill), step("+", 1.0)]
        .spacing(4)
        .width(220)
        .align_y(Alignment::Center)
        .into()
}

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

/// A date or timestamp format: the list, and for Custom the pattern with
/// what it gives (or why it can't be used).
fn date_field<'a>(
    label: String,
    choice: FormatChoice,
    custom: &str,
    on_choice: fn(FormatChoice) -> SettingsMessage,
    on_custom: fn(String) -> SettingsMessage,
    tokens: Tokens,
) -> Element<'a, SettingsMessage> {
    let list = pick_list(FormatChoice::all(choice.timestamp), Some(choice), on_choice).width(220);
    let mut field = column![
        row![text(label).width(160), list]
            .spacing(12)
            .align_y(Alignment::Center)
    ]
    .spacing(6);
    if choice.custom {
        let placeholder = match choice.timestamp {
            true => TIMESTAMP_PRESETS[0],
            false => DATE_PRESETS[0],
        };
        let result = match custom.trim() {
            "" => text(""),
            _ => match sample(custom, choice.timestamp) {
                Ok(sample) => text(sample).color(tokens.muted_text),
                Err(e) => text(e).style(iced::widget::text::danger),
            },
        };
        let indent = || iced::widget::Space::new().width(160);
        field = field.push(
            row![
                indent(),
                text_input(placeholder, custom)
                    .on_input(on_custom)
                    .width(220),
            ]
            .spacing(12),
        );
        field = field.push(row![indent(), result].spacing(12));
    }
    field.into()
}

/// The font families matching the search, each drawn in its own font.
fn font_list(draft: &Draft, tokens: Tokens) -> Element<'_, SettingsMessage> {
    let search = draft.font_search.trim().to_lowercase();
    let mut list = column![].spacing(1);
    for choice in draft
        .fonts
        .iter()
        .filter(|c| search.is_empty() || c.to_string().to_lowercase().contains(&search))
    {
        let chosen = *choice == draft.font_family;
        list = list.push(
            button(text(choice.to_string()).font(choice.font(draft.theme_font)))
                .width(Length::Fill)
                .padding([3, 8])
                .style(move |_theme: &iced::Theme, status| {
                    if chosen {
                        button::primary(_theme, status)
                    } else {
                        crate::panes::subtle_button(tokens, status)
                    }
                })
                .on_press(SettingsMessage::FontFamily(choice.clone())),
        );
    }
    column![
        text_input(&tr("ST_SETTINGS_FONT_SEARCH"), &draft.font_search)
            .on_input(SettingsMessage::FontSearch),
        container(scrollable(list).height(Length::Fixed(170.0)))
            .padding(2)
            .style(move |_theme: &iced::Theme| container::Style {
                border: iced::Border {
                    color: tokens.border,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..Default::default()
            }),
    ]
    .spacing(4)
    .width(220)
    .into()
}

fn section<'a, Message: 'a>(title: String) -> Element<'a, Message> {
    text(title).size(15).font(crate::fonts::bold()).into()
}

#[cfg(test)]
mod tests {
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
}
