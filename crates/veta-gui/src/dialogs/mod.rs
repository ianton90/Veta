//! Dialogs, one per file: column commands (add or rename a column, choose
//! columns, change type, replace values, format text, split, merge, custom
//! columns), nested values (collect into lists, combine into a struct),
//! rows (insert, remove, keep), filters, sorts, writer settings, metadata,
//! CSV import / export and confirmations. This file holds the widgets they
//! share and the StepDialog trait.

use crate::document::{Command, Condition, Filter, FilterOp};
use crate::fonts::{checkbox, pick_list, text, text_input};
use crate::i18n::errors::error_text;
use crate::i18n::model::Labeled;
use crate::i18n::{tr, tr_with};
use iced::widget::{Space, button, container, row, scrollable};
use iced::{Alignment, Border, Element, Length, Theme};
use veta_core::arrow::array::ArrayRef;
use veta_core::arrow::datatypes::SchemaRef;
use veta_core::arrow::datatypes::{DataType, TimeUnit};
use veta_core::convert::{
    CsvExportOptions, CsvOptions, CsvPreview, ExportFormat, TextEncoding, preview_csv,
};
use veta_core::display::type_name;
use veta_core::io::ARROW_SCHEMA_KEY;
use veta_core::model::KeyValue;
use veta_core::recipe::Op;
use veta_core::transforms::cast::{Cast, CastOptions, CastPreview, OnError};
use veta_core::transforms::split::{Merge, Split, count_parts};
use veta_core::transforms::text::Replace;
use veta_core::values::is_text;
use veta_core::{
    ColumnSettings, Compression, Encoding, FormatVersion, Invalid, Order, SplitBy, StatisticsLevel,
    TextOp, WriterSettings,
};

use crate::settings::theme::Tokens;

mod cast;
mod choose;
mod collect;
mod column;
mod combine;
mod confirm;
mod custom;
mod export;
mod filter;
mod format;
mod import;
mod merge;
mod metadata;
mod replace;
mod rows;
mod shortcuts;
mod sort;
mod split;
mod summary;
mod writer;

pub use cast::*;
pub use choose::*;
pub use collect::*;
pub use column::*;
pub use combine::*;
pub use confirm::*;
pub use custom::*;
pub use export::*;
pub use filter::*;
pub use format::*;
pub use import::*;
pub use merge::*;
pub use metadata::*;
pub use replace::*;
pub use rows::*;
pub use shortcuts::*;
pub use sort::*;
pub use split::*;
pub use summary::*;
pub use writer::*;

/// A dialog that adds a step, or edits an existing one. The app keeps it as
/// `Dialog::Step` and sends it [`StepMessage`]s; whatever the dialog, the
/// steps it returns are added (or replace the edited one) the same way.
pub trait StepDialog: std::fmt::Debug {
    /// Handles `message`; returns the steps once the user submits (one when
    /// editing a step).
    fn update(&mut self, message: StepMessage) -> Option<Vec<Op>>;
    /// Whether `message` is this dialog's Cancel button.
    fn cancels(&self, message: &StepMessage) -> bool;
    fn view(&self, tokens: Tokens) -> Element<'_, StepMessage>;
    /// Shows an error from adding the step; the dialog stays open. Dialogs
    /// without an error line hand it back, for the error bar.
    fn set_error(&mut self, error: String) -> Option<String> {
        Some(error)
    }
    /// A formula preview to compute, once asked for (#236).
    fn preview_job(&mut self) -> Option<crate::panes::PreviewJob> {
        None
    }
    /// The preview `generation` computed `outcome`.
    fn preview_done(&mut self, _generation: u64, _outcome: crate::panes::Outcome) {}
    /// The dialog itself, for tests that look inside it.
    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any;
}

/// Messages of the step dialogs, by dialog.
#[derive(Debug, Clone)]
pub enum StepMessage {
    Column(ColumnMessage),
    Filter(FilterMessage),
    Sort(SortMessage),
    Cast(CastMessage),
    Replace(ReplaceMessage),
    Format(FormatMessage),
    Split(SplitMessage),
    Merge(MergeMessage),
    Combine(CombineMessage),
    Collect(CollectMessage),
    Custom(CustomMessage),
}

pub(crate) fn card<'a, Message: 'a>(
    content: Element<'a, Message>,
    tokens: Tokens,
    width: f32,
) -> Element<'a, Message> {
    let card = container(content)
        .padding(24)
        .width(width)
        .style(move |_theme: &Theme| {
            container::Style::default()
                .background(tokens.background)
                .color(tokens.text)
                .border(Border {
                    color: tokens.border,
                    width: 1.0,
                    radius: 8.0.into(),
                })
        });
    raised(card.into(), 8.0)
}

/// Room [`raised`] takes around its content on every side.
pub(crate) const RAISE: f32 = 6.0;

/// `content` (with corners of `radius`) over a soft shadow: rings of
/// fading borders. Not iced's `Shadow`: the software renderer draws it
/// outside the area being redrawn, so it piles up until the box is black
/// (#237).
pub(crate) fn raised<'a, Message: 'a>(
    content: Element<'a, Message>,
    radius: f32,
) -> Element<'a, Message> {
    const RINGS: [f32; 3] = [0.07, 0.04, 0.02];
    let step = RAISE / RINGS.len() as f32;
    RINGS.iter().enumerate().fold(content, |inner, (i, alpha)| {
        let alpha = *alpha;
        let ring_radius = radius + step * (i + 1) as f32;
        container(inner)
            .padding(step)
            .style(move |_theme: &Theme| {
                container::Style::default().border(Border {
                    color: iced::Color::from_rgba(0.0, 0.0, 0.0, alpha),
                    width: step,
                    radius: ring_radius.into(),
                })
            })
            .into()
    })
}

/// Cancel and the dialog's action; `action` is the tag of its label.
fn buttons<'a, M: Clone + 'a>(action: &str, cancel: M, submit: M) -> Element<'a, M> {
    row![
        Space::new().width(Length::Fill),
        button(text(tr("ST_COMMON_CANCEL")))
            .style(button::secondary)
            .on_press(cancel),
        button(text(tr(action))).on_press(submit),
    ]
    .spacing(8)
    .into()
}
