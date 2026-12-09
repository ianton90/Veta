//! The function library (#74): every formula function, grouped by module
//! in groups that open and close, with its usage, a description and an
//! example from the translations (tags `ST_FN_<MODULE>_<NAME>` and
//! `…_EX`), and a search. A second tab lists the data types (#251).
//! Pressing a function or example asks to insert it into the formula.
//! Shown beside formula boxes.

mod types;

use std::collections::HashSet;

use iced::widget::{button, column, container, row, scrollable};
use iced::{Alignment, Element, Length, Theme};

use crate::fonts::{bold, text, text_input};
use crate::i18n::{Translations, tr};
use crate::platform::icon::Icon;
use crate::settings::theme::Tokens;

/// Indent of a function under its group, and of its texts under it.
const INDENT: f32 = 14.0;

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
    /// Opens or closes a group (by module).
    Toggle(&'static str),
    Tab(PanelTab),
    /// Insert this text, then put the cursor back this many characters.
    Insert(String, usize),
}

/// What the panel lists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PanelTab {
    #[default]
    Functions,
    Types,
}

/// The library's state: the tab, the search and the groups opened.
#[derive(Debug, Clone, Default)]
pub struct Functions {
    search: String,
    tab: PanelTab,
    /// Groups opened by hand (all open while searching).
    open: HashSet<&'static str>,
}

impl Functions {
    pub fn update(&mut self, message: FunctionsMessage) -> Option<(String, usize)> {
        match message {
            FunctionsMessage::Search(search) => {
                self.search = search;
                None
            }
            FunctionsMessage::Toggle(module) => {
                if !self.open.remove(module) {
                    self.open.insert(module);
                }
                None
            }
            FunctionsMessage::Tab(tab) => {
                self.tab = tab;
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

    /// Whether `module`'s functions show: opened, or searching.
    fn is_open(&self, module: &str) -> bool {
        !self.search.trim().is_empty() || self.open.contains(module)
    }

    pub fn view(&self, tokens: Tokens, height: f32) -> Element<'_, FunctionsMessage> {
        let tab = |label: &str, target: PanelTab| {
            let selected = self.tab == target;
            button(text(tr(label)))
                .padding([4, 10])
                .style(move |_theme: &Theme, status| super::tab_button(tokens, selected, status))
                .on_press(FunctionsMessage::Tab(target))
        };
        let tabs = row![
            tab("ST_FN_TAB_FUNCTIONS", PanelTab::Functions),
            tab("ST_FN_TAB_TYPES", PanelTab::Types),
        ]
        .spacing(4);
        let body: Element<'_, FunctionsMessage> = match self.tab {
            PanelTab::Functions => column![
                text_input(&tr("ST_FN_SEARCH"), &self.search).on_input(FunctionsMessage::Search),
                scrollable(
                    self.function_list(tokens)
                        .padding(iced::Padding::ZERO.right(12))
                )
                .height(height),
            ]
            .spacing(8)
            .into(),
            PanelTab::Types => {
                scrollable(types::list(tokens).padding(iced::Padding::ZERO.right(12)))
                    .height(height + 38.0)
                    .into()
            }
        };
        column![tabs, body].spacing(8).width(Length::Fill).into()
    }

    /// The groups, each a header that opens and closes it, with its
    /// functions indented below when open.
    fn function_list(&self, tokens: Tokens) -> iced::widget::Column<'_, FunctionsMessage> {
        let mut list = column![].spacing(2);
        let found = self.found();
        if found.is_empty() {
            return list.push(text(tr("ST_FN_NONE_FOUND")).color(tokens.muted_text));
        }
        let mut start = 0;
        while start < found.len() {
            let module = found[start].0.module;
            let end = found[start..]
                .iter()
                .position(|(e, ..)| e.module != module)
                .map_or(found.len(), |n| start + n);
            let open = self.is_open(module);
            let title = tr(&format!("ST_FN_GROUP_{}", group_tag(module)));
            let chevron = match open {
                true => Icon::ChevronDown,
                false => Icon::ChevronRight,
            };
            list = list.push(
                button(
                    row![
                        super::icon(chevron, 14).color(tokens.muted_text),
                        text(title).font(bold()),
                        text(format!("{}", end - start)).color(tokens.muted_text),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([5, 4])
                .style(move |_theme: &Theme, status| super::subtle_button(tokens, status))
                .on_press(FunctionsMessage::Toggle(module)),
            );
            if open {
                for (entry, description, example) in &found[start..end] {
                    list = list.push(
                        container(entry_button(entry, description, example, tokens))
                            .padding(iced::Padding::ZERO.left(INDENT)),
                    );
                }
            }
            start = end;
        }
        list
    }
}

/// A function: its usage, with its description and example indented below.
fn entry_button<'a>(
    entry: &Entry,
    description: &Option<String>,
    example: &Option<String>,
    tokens: Tokens,
) -> Element<'a, FunctionsMessage> {
    let mut texts = column![].spacing(2);
    if let Some(description) = description {
        texts = texts.push(text(description.clone()).size(12).color(tokens.muted_text));
    }
    if let Some(example) = example {
        texts = texts.push(text(example.clone()).size(12).color(tokens.primary));
    }
    let back = match entry.takes_arguments() {
        true => 1,
        false => 0,
    };
    button(
        column![
            text(entry.usage),
            container(texts).padding(iced::Padding::ZERO.left(INDENT)),
        ]
        .spacing(2),
    )
    .width(Length::Fill)
    .padding([4, 6])
    .style(move |_theme: &Theme, status| super::subtle_button(tokens, status))
    .on_press(FunctionsMessage::Insert(entry.insert(), back))
    .into()
}

#[cfg(test)]
mod tests;
