//! The lists Settings picks from: fonts, date and timestamp formats,
//! languages.

use crate::i18n::{Translations, tr, tr_with};
use iced::Font;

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
    pub(super) fn of(family: Option<&str>) -> Self {
        match family {
            None => Self::Theme,
            Some(f) => {
                crate::fonts::find(f).map_or_else(|| Self::Missing(f.to_owned()), Self::Installed)
            }
        }
    }

    /// The font to draw this entry's name in: the font itself.
    pub(super) fn font(&self, theme_font: Font) -> Font {
        match self {
            Self::Theme => theme_font,
            Self::Installed(name) => Font::with_name(name),
            Self::Missing(_) => crate::fonts::font(),
        }
    }

    pub(super) fn family(&self) -> Option<String> {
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
pub(super) const DATE_PRESETS: [&str; 5] =
    ["%d/%m/%Y", "%m/%d/%Y", "%d.%m.%Y", "%d %b %Y", "%b %d, %Y"];
/// Timestamp formats offered besides ISO 8601.
pub(super) const TIMESTAMP_PRESETS: [&str; 4] = [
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
    pub(super) custom: bool,
    pub(super) timestamp: bool,
}

impl FormatChoice {
    /// ISO, the presets and Custom, for dates or timestamps.
    pub(super) fn all(timestamp: bool) -> Vec<FormatChoice> {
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
    pub(super) fn of(saved: Option<&str>, timestamp: bool) -> (FormatChoice, String) {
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
    pub(super) fn resolve(self, custom: &str) -> Result<Option<String>, String> {
        if !self.custom {
            return Ok(self.format.map(str::to_owned));
        }
        sample(custom, self.timestamp).map(|_| Some(custom.to_owned()))
    }
}

/// 31 January 2024 (09:30:15 for timestamps) written with `format`.
pub(super) fn sample(format: &str, timestamp: bool) -> Result<String, String> {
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

    pub(super) fn of(locale: &str) -> Language {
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
