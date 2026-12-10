//! The Settings and About dialogs.

use crate::fonts::{checkbox, pick_list, text, text_input};
use std::path::Path;

use crate::i18n::{tr, tr_with};
use iced::widget::{button, column, container, row, scrollable};
use iced::{Alignment, Element, Length};
use veta_core::{Compression, FormatVersion, StatisticsLevel};

use super::choices::{DATE_PRESETS, TIMESTAMP_PRESETS, sample};
use super::{Draft, FormatChoice, Language, SettingsMessage};
use crate::dialogs::{card, level_picker};
use crate::settings::config::ModePreference;
use crate::settings::theme::{Mode, Tokens, VetaTheme};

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
