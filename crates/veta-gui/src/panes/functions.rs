//! The function library (#74): every formula function, grouped by module,
//! with its usage, a description and an example from the translations
//! (tags `ST_FN_<MODULE>_<NAME>` and `…_EX`), and a search. Pressing one
//! asks to insert it into the formula. Shown beside formula boxes.

use iced::widget::{button, column, container, scrollable};
use iced::{Element, Length, Theme};

use crate::fonts::{bold, text, text_input};
use crate::i18n::{Translations, tr};
use crate::settings::theme::Tokens;

/// The modules in the order shown; the formula language's functions with
/// no module are "general".
const GROUPS: [&str; 8] = [
    "", "math", "text", "date", "stats", "norm", "list", "structs",
];

/// One function as the library shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub module: &'static str,
    pub name: &'static str,
    pub usage: &'static str,
}

impl Entry {
    /// Tag of its description; its example's adds `_EX`.
    pub fn tag(&self) -> String {
        format!(
            "ST_FN_{}_{}",
            group_tag(self.module),
            self.name.to_ascii_uppercase()
        )
    }

    /// Its description and example in the current language, when written.
    pub fn texts(&self) -> (Option<String>, Option<String>) {
        let translations = Translations::global();
        let tag = self.tag();
        let get = |tag: &str| {
            translations
                .has(tag)
                .then(|| translations.get(tag).to_owned())
        };
        (get(&tag), get(&format!("{tag}_EX")))
    }

    /// What pressing it inserts: its name and brackets.
    fn insert(&self) -> String {
        format!("{}()", self.name)
    }

    /// Whether it takes arguments (the cursor goes between the brackets).
    fn takes_arguments(&self) -> bool {
        !self.usage.starts_with(&format!("{}()", self.name))
    }
}

/// The module's part of a tag: `MATH`, or `GENERAL` for no module.
fn group_tag(module: &str) -> String {
    match module {
        "" => "GENERAL".into(),
        m => m.to_ascii_uppercase(),
    }
}

/// Every function, by group in [`GROUPS`] order.
pub fn entries() -> Vec<Entry> {
    let mut all: Vec<Entry> = veta_core::expr::functions()
        .map(|(module, name, usage)| Entry {
            module,
            name,
            usage,
        })
        .collect();
    let rank = |m: &str| GROUPS.iter().position(|g| *g == m).unwrap_or(GROUPS.len());
    all.sort_by_key(|e| rank(e.module));
    all
}

#[derive(Debug, Clone)]
pub enum FunctionsMessage {
    Search(String),
    /// Insert this text, then put the cursor back this many characters.
    Insert(String, usize),
}

/// The library's state: the search.
#[derive(Debug, Clone, Default)]
pub struct Functions {
    search: String,
}

impl Functions {
    pub fn update(&mut self, message: FunctionsMessage) -> Option<(String, usize)> {
        match message {
            FunctionsMessage::Search(search) => {
                self.search = search;
                None
            }
            FunctionsMessage::Insert(text, back) => Some((text, back)),
        }
    }

    /// The entries the search finds (in name, usage, description or
    /// group), with their description and example.
    fn found(&self) -> Vec<(Entry, Option<String>, Option<String>)> {
        let words: Vec<String> = self
            .search
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        entries()
            .into_iter()
            .filter_map(|entry| {
                let (description, example) = entry.texts();
                let haystack = format!(
                    "{} {} {} {}",
                    entry.usage,
                    description.as_deref().unwrap_or_default(),
                    tr(&format!("ST_FN_GROUP_{}", group_tag(entry.module))),
                    entry.module,
                )
                .to_lowercase();
                words
                    .iter()
                    .all(|w| haystack.contains(w.as_str()))
                    .then_some((entry, description, example))
            })
            .collect()
    }

    pub fn view(&self, tokens: Tokens, height: f32) -> Element<'_, FunctionsMessage> {
        let mut list = column![].spacing(2);
        let mut group = None;
        let found = self.found();
        if found.is_empty() {
            list = list.push(text(tr("ST_FN_NONE_FOUND")).color(tokens.muted_text));
        }
        for (entry, description, example) in found {
            if group != Some(entry.module) {
                group = Some(entry.module);
                let title = tr(&format!("ST_FN_GROUP_{}", group_tag(entry.module)));
                list = list.push(container(text(title).font(bold())).padding([6, 4]));
            }
            let mut lines = column![text(entry.usage)].spacing(2);
            if let Some(description) = description {
                lines = lines.push(text(description).size(12).color(tokens.muted_text));
            }
            if let Some(example) = example {
                lines = lines.push(text(example).size(12).color(tokens.primary));
            }
            let back = match entry.takes_arguments() {
                true => 1,
                false => 0,
            };
            list = list.push(
                button(lines)
                    .width(Length::Fill)
                    .padding([4, 6])
                    .style(move |_theme: &Theme, status| super::subtle_button(tokens, status))
                    .on_press(FunctionsMessage::Insert(entry.insert(), back)),
            );
        }
        column![
            text_input(&tr("ST_FN_SEARCH"), &self.search).on_input(FunctionsMessage::Search),
            scrollable(list.padding(iced::Padding::ZERO.right(12))).height(height),
        ]
        .spacing(8)
        .width(Length::Fill)
        .into()
    }
}

#[cfg(test)]
mod tests;
