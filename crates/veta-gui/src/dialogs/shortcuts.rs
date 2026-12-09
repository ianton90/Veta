//! The list of keyboard shortcuts (F1, View → Keyboard Shortcuts).

use super::*;
use crate::ribbon::{Action, F_KEYS, SHORTCUTS};
use iced::widget::column;

/// A section: its title tag and its rows (keys, description tag).
type Section = (&'static str, &'static [(Keys, &'static str)]);

/// The keys of a row: an action's shortcuts from the ribbon's tables, or
/// keys written out (`ST_KEY_…` tags are translated).
#[derive(Clone, Copy)]
enum Keys {
    Of(Action),
    Text(&'static str),
}

const SECTIONS: &[Section] = &[
    (
        "ST_KEYS_SECTION_GENERAL",
        &[
            (Keys::Of(Action::Shortcuts), "ST_KEYS_SHORTCUTS"),
            (Keys::Of(Action::Settings), "ST_KEYS_SETTINGS"),
            (Keys::Text("Esc"), "ST_KEYS_ESCAPE"),
            (Keys::Text("Tab · Shift+Tab"), "ST_KEYS_TAB"),
        ],
    ),
    (
        "ST_KEYS_SECTION_FILES",
        &[
            (Keys::Of(Action::New), "ST_KEYS_NEW"),
            (Keys::Of(Action::Open), "ST_KEYS_OPEN"),
            (Keys::Of(Action::Save), "ST_KEYS_SAVE"),
            (Keys::Of(Action::SaveAs), "ST_KEYS_SAVE_AS"),
            (Keys::Of(Action::Close), "ST_KEYS_CLOSE"),
        ],
    ),
    (
        "ST_KEYS_SECTION_EDIT",
        &[
            (Keys::Of(Action::Undo), "ST_KEYS_UNDO"),
            (Keys::Of(Action::Redo), "ST_KEYS_REDO"),
            (Keys::Of(Action::Cut), "ST_KEYS_CUT"),
            (Keys::Of(Action::Copy), "ST_KEYS_COPY"),
            (Keys::Of(Action::Paste), "ST_KEYS_PASTE"),
        ],
    ),
    (
        "ST_KEYS_SECTION_TABLE",
        &[
            (Keys::Text("ST_KEY_ARROWS"), "ST_KEYS_MOVE"),
            (Keys::Text("Page Up · Page Down"), "ST_KEYS_PAGE"),
            (Keys::Text("Home · End"), "ST_KEYS_ROW_ENDS"),
            (Keys::Text("Ctrl+Home · Ctrl+End"), "ST_KEYS_TABLE_ENDS"),
            (Keys::Text("Shift+Click"), "ST_KEYS_EXTEND"),
            (Keys::Text("Enter · F2"), "ST_KEYS_EDIT"),
            (Keys::Text("ST_KEY_TYPING"), "ST_KEYS_TYPE_OVER"),
            (Keys::Text("Delete"), "ST_KEYS_CLEAR"),
            (Keys::Text("Space"), "ST_KEYS_TOGGLE"),
            (Keys::Text("Ctrl++"), "ST_KEYS_INSERT_ROWS"),
            (Keys::Text("Ctrl+-"), "ST_KEYS_DELETE_ROWS"),
            (Keys::Text("ST_KEY_CTRL_WHEEL"), "ST_KEYS_ZOOM"),
            (Keys::Of(Action::ZoomReset), "ST_KEYS_ZOOM_RESET"),
        ],
    ),
    (
        "ST_KEYS_SECTION_CELL",
        &[
            (Keys::Text("Enter"), "ST_KEYS_APPLY"),
            (Keys::Text("Esc"), "ST_KEYS_CANCEL"),
            (Keys::Text("Tab · Shift+Tab"), "ST_KEYS_APPLY_SIDEWAYS"),
            (Keys::Text("↑ · ↓"), "ST_KEYS_APPLY_UP_DOWN"),
        ],
    ),
    (
        "ST_KEYS_SECTION_FORMULA",
        &[
            (Keys::Text("Enter"), "ST_KEYS_FORMULA_OK"),
            (Keys::Text("Shift+Enter"), "ST_KEYS_FORMULA_LINE"),
        ],
    ),
];

impl Keys {
    fn label(self) -> String {
        match self {
            Keys::Of(action) => {
                let ctrl = SHORTCUTS
                    .iter()
                    .filter(|(a, ..)| *a == action)
                    .map(|(.., label)| *label);
                let f = F_KEYS
                    .iter()
                    .filter(|(a, ..)| *a == action)
                    .map(|(.., label)| *label);
                f.map(String::from)
                    .chain(ctrl.map(String::from))
                    .collect::<Vec<_>>()
                    .join(" · ")
            }
            Keys::Text(t) if t.starts_with("ST_") => tr(t),
            Keys::Text(t) => t.to_owned(),
        }
    }
}

/// The dialog listing every shortcut.
pub fn shortcuts<'a, Message: Clone + 'a>(close: Message, tokens: Tokens) -> Element<'a, Message> {
    let mut list = column![].spacing(4);
    for (i, (title, rows)) in SECTIONS.iter().enumerate() {
        let title = text(tr(title)).font(crate::fonts::bold());
        list = list.push(if i == 0 {
            container(title)
        } else {
            container(title).padding(iced::Padding::ZERO.top(10))
        });
        for (keys, description) in *rows {
            list = list.push(
                row![
                    text(keys.label()).width(200).color(tokens.primary),
                    text(tr(description)).width(Length::Fill),
                ]
                .spacing(12),
            );
        }
    }
    let body = column![
        text(tr("ST_KEYS_TITLE")).size(20),
        scrollable(list.padding(iced::Padding::ZERO.right(14))).height(Length::Fixed(480.0)),
        row![
            Space::new().width(Length::Fill),
            button(text(tr("ST_COMMON_CLOSE"))).on_press(close),
        ],
    ]
    .spacing(16);
    card(body.into(), tokens, 620.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shortcut_is_listed() {
        let listed: Vec<Action> = SECTIONS
            .iter()
            .flat_map(|(_, rows)| rows.iter())
            .filter_map(|(keys, _)| match keys {
                Keys::Of(action) => Some(*action),
                Keys::Text(_) => None,
            })
            .collect();
        for (action, ..) in SHORTCUTS {
            assert!(listed.contains(action), "{action:?} is not listed");
        }
        for (action, ..) in F_KEYS {
            assert!(listed.contains(action), "{action:?} is not listed");
        }
        assert_eq!(Keys::Of(Action::Redo).label(), "Ctrl+Y · Ctrl+Shift+Z");
        assert_eq!(Keys::Of(Action::Shortcuts).label(), "F1");
    }
}
