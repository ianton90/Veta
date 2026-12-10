//! A formula: a column computed from it, or the condition of a filter
//! step the filter dialog can't show.

use std::sync::Arc;

use super::*;
use crate::panes::{Functions, FunctionsMessage, Preview};
use iced::widget::text_editor::{self, Action, Binding, Edit, Motion};
use iced::widget::{column, text_editor as editor};

/// Add a column computed from a formula (or replace the column of its
/// name).
#[derive(Debug, Clone)]
pub struct CustomDialog {
    /// The input of the new column's step.
    schema: SchemaRef,
    name: String,
    /// The formula, edited where the cursor is (the function library
    /// inserts there).
    expression: text_editor::Content,
    functions: Functions,
    /// Its values for a few rows, as it is typed.
    preview: Preview,
    /// What values it can't compute become; kept from an edited step.
    invalid: Invalid,
    /// Where a new column goes (otherwise at the end).
    at: Option<usize>,
    /// A filter's condition, not a column: no name, true/false.
    filter: bool,
    /// Type of the expression, or why it is invalid.
    check: Result<String, String>,
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum CustomMessage {
    Name(String),
    /// The whole formula (tests type it at once).
    #[cfg(test)]
    Expression(String),
    Edit(Action),
    Functions(FunctionsMessage),
    Apply,
    Cancel,
}

/// Id of the expression editor.
pub const EXPRESSION_ID: iced::widget::Id = iced::widget::Id::new("expression");

impl CustomDialog {
    /// A dialog for column `name` computed from `formula`.
    pub fn new(schema: SchemaRef, name: String, formula: String, invalid: Invalid) -> Self {
        let mut expression = text_editor::Content::with_text(&formula);
        expression.perform(Action::Move(Motion::DocumentEnd));
        let mut dialog = Self {
            schema,
            name,
            expression,
            functions: Functions::default(),
            preview: Preview::default(),
            invalid,
            at: None,
            filter: false,
            check: Ok(String::new()),
            error: None,
        };
        dialog.recheck();
        dialog
    }

    /// A filter step keeping the rows where `condition` is true.
    pub fn filter(schema: SchemaRef, condition: String) -> Self {
        let mut dialog = Self::new(schema, String::new(), condition, Invalid::default());
        dialog.filter = true;
        dialog.recheck();
        dialog
    }

    /// Previews the formula on rows of `frame` (its step's input) from
    /// `first_row`; `in_sight`: those the grid shows.
    pub fn with_preview(
        mut self,
        frame: veta_core::DataFrame,
        first_row: usize,
        in_sight: bool,
    ) -> Self {
        let preview = Preview::new(frame, first_row, in_sight);
        self.preview = match self.filter {
            true => preview.for_filter(),
            false => preview,
        };
        self.recheck();
        self
    }

    /// Puts a new column at `at`.
    pub fn with_at(mut self, at: usize) -> Self {
        self.at = Some(at);
        self
    }

    /// The formula's text, its lines as one.
    fn formula(&self) -> String {
        self.expression.text().trim_end_matches('\n').to_owned()
    }

    fn step(&self) -> Op {
        if self.filter {
            return Op::Filter {
                condition: self.formula(),
            };
        }
        Op::ApplyFormula {
            name: self.name.trim().to_owned(),
            formula: self.formula(),
            invalid: self.invalid,
        }
    }

    fn recheck(&mut self) {
        let formula = self.formula();
        self.check = if formula.trim().is_empty() {
            Err(String::new())
        } else {
            veta_core::expr::parse(&formula, &self.schema)
                .and_then(|e| e.data_type(&self.schema))
                .map_err(|e| error_text(&e))
                .and_then(|t| match self.filter {
                    true if t != DataType::Boolean => Err(tr_with(
                        "ST_DLG_FILTER_FORMULA_NOT_BOOL",
                        &[("type", &type_name(&t))],
                    )),
                    true => Ok(tr("ST_DLG_FILTER_FORMULA_KEEPS")),
                    false => Ok(tr_with("ST_DLG_CUSTOM_RESULT", &[("type", &type_name(&t))])),
                })
        };
        self.preview.request(&formula, self.check.is_ok());
    }

    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }

    pub fn update(&mut self, message: CustomMessage) -> Option<Op> {
        self.error = None;
        match message {
            CustomMessage::Name(n) => self.name = n,
            #[cfg(test)]
            CustomMessage::Expression(e) => {
                self.expression = text_editor::Content::with_text(&e);
                self.recheck();
            }
            CustomMessage::Edit(action) => {
                let edits = action.is_edit();
                self.expression.perform(action);
                if edits {
                    self.recheck();
                }
            }
            CustomMessage::Functions(message) => {
                if let Some((text, back)) = self.functions.update(message) {
                    self.expression
                        .perform(Action::Edit(Edit::Paste(Arc::new(text))));
                    for _ in 0..back {
                        self.expression.perform(Action::Move(Motion::Left));
                    }
                    self.recheck();
                }
            }
            CustomMessage::Cancel => {}
            // The core would take a condition that isn't true/false.
            CustomMessage::Apply => match &self.check {
                Err(e) if self.filter && !e.is_empty() => self.error = Some(e.clone()),
                _ => return Some(self.step()),
            },
        }
        None
    }

    pub fn view(&self, tokens: Tokens) -> Element<'_, CustomMessage> {
        let status: Element<'_, CustomMessage> = match &self.check {
            Ok(t) => text(t).color(tokens.muted_text).into(),
            Err(e) if e.is_empty() => text("").into(),
            Err(e) => text(e).style(iced::widget::text::danger).into(),
        };
        let columns: Vec<String> = self
            .schema
            .fields()
            .iter()
            .map(|f| veta_core::expr::column_ref(f.name()))
            .collect();
        let title = match self.filter {
            true => tr("ST_DLG_FILTER_FORMULA_TITLE"),
            false => tr("ST_DLG_CUSTOM_TITLE"),
        };
        let mut body = column![text(title).size(20)].spacing(12);
        if !self.filter {
            body = body.push(
                row![
                    text(tr("ST_DLG_COLUMN_NAME")).width(90),
                    text_input(&tr("ST_DLG_COLUMN_NAME_PLACEHOLDER"), &self.name)
                        .id(NAME_ID)
                        .on_input(CustomMessage::Name)
                        .on_submit(CustomMessage::Apply),
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            );
        }
        body = body.extend([
            row![
                text(tr("ST_DLG_CUSTOM_FORMULA")).width(90),
                editor(&self.expression)
                    .id(EXPRESSION_ID)
                    .placeholder(tr("ST_DLG_CUSTOM_FORMULA_EXAMPLE"))
                    .font(crate::fonts::font())
                    .size(crate::fonts::size())
                    .min_height(32)
                    .on_action(CustomMessage::Edit)
                    .key_binding(enter_applies),
            ]
            .spacing(12)
            .into(),
            status,
            text(tr_with(
                "ST_DLG_CUSTOM_COLUMNS",
                &[("columns", &columns.join(", "))],
            ))
            .size(12)
            .color(tokens.muted_text)
            .into(),
            text(crate::i18n::model::formula_help())
                .size(12)
                .color(tokens.muted_text)
                .into(),
        ]);
        if let Some(error) = &self.error {
            body = body.push(text(error).style(iced::widget::text::danger));
        }
        body = body.push(self.preview.view(tokens));
        body = body.push(buttons(
            "ST_COMMON_OK",
            CustomMessage::Cancel,
            CustomMessage::Apply,
        ));
        let functions = container(
            self.functions
                .view(tokens, 420.0)
                .map(CustomMessage::Functions),
        )
        .width(320);
        let content = row![body.width(Length::Fill), functions].spacing(24);
        card(content.into(), tokens, 980.0)
    }
}

/// Enter applies the dialog (Shift+Enter breaks the line); other keys as
/// usual.
fn enter_applies(key: text_editor::KeyPress) -> Option<Binding<CustomMessage>> {
    use iced::keyboard::{Key, key::Named};
    match key.key {
        Key::Named(Named::Enter) if !key.modifiers.shift() => {
            Some(Binding::Custom(CustomMessage::Apply))
        }
        _ => Binding::from_key_press(key),
    }
}

impl StepDialog for CustomDialog {
    fn update(&mut self, message: StepMessage) -> Option<Vec<Op>> {
        let StepMessage::Custom(message) = message else {
            return None;
        };
        let step = CustomDialog::update(self, message)?;
        let mut steps = vec![step];
        let name = self.name.trim();
        if self.filter {
            return Some(steps);
        }
        if let Some(at) = self.at
            && self.schema.index_of(name).is_err()
            && at < self.schema.fields().len()
        {
            steps.push(Op::MoveColumns {
                columns: veta_core::Columns::Names(vec![name.to_owned()]),
                at,
            });
        }
        Some(steps)
    }

    fn cancels(&self, message: &StepMessage) -> bool {
        matches!(message, StepMessage::Custom(CustomMessage::Cancel))
    }

    fn view(&self, tokens: Tokens) -> Element<'_, StepMessage> {
        CustomDialog::view(self, tokens).map(StepMessage::Custom)
    }

    fn set_error(&mut self, error: String) -> Option<String> {
        CustomDialog::set_error(self, error);
        None
    }

    fn preview_job(&mut self) -> Option<crate::panes::PreviewJob> {
        self.preview.job()
    }

    fn preview_done(&mut self, generation: u64, outcome: crate::panes::Outcome) {
        self.preview.done(generation, outcome);
    }

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
