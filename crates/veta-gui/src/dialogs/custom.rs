//! Add a column computed from a formula.

use super::*;
use iced::widget::column;

/// Add a column computed from a formula (or replace the column of its
/// name).
#[derive(Debug, Clone)]
pub struct CustomDialog {
    /// The input of the new column's step.
    schema: SchemaRef,
    name: String,
    expression: String,
    /// What values it can't compute become; kept from an edited step.
    invalid: Invalid,
    /// Where a new column goes (otherwise at the end).
    at: Option<usize>,
    /// Type of the expression, or why it is invalid.
    check: Result<String, String>,
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum CustomMessage {
    Name(String),
    Expression(String),
    Apply,
    Cancel,
}

/// Id of the expression input.
pub const EXPRESSION_ID: iced::widget::Id = iced::widget::Id::new("expression");

impl CustomDialog {
    /// A dialog for column `name` computed from `formula`.
    pub fn new(schema: SchemaRef, name: String, formula: String, invalid: Invalid) -> Self {
        let mut dialog = Self {
            schema,
            name,
            expression: formula,
            invalid,
            at: None,
            check: Ok(String::new()),
            error: None,
        };
        dialog.recheck();
        dialog
    }

    /// Puts a new column at `at`.
    pub fn with_at(mut self, at: usize) -> Self {
        self.at = Some(at);
        self
    }

    fn step(&self) -> Op {
        Op::ApplyFormula {
            name: self.name.trim().to_owned(),
            formula: self.expression.clone(),
            invalid: self.invalid,
        }
    }

    fn recheck(&mut self) {
        self.check = if self.expression.trim().is_empty() {
            Err(String::new())
        } else {
            veta_core::expr::parse(&self.expression, &self.schema)
                .and_then(|e| e.data_type(&self.schema))
                .map(|t| type_name(&t))
                .map_err(|e| error_text(&e))
        };
    }

    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }

    pub fn update(&mut self, message: CustomMessage) -> Option<Op> {
        self.error = None;
        match message {
            CustomMessage::Name(n) => self.name = n,
            CustomMessage::Expression(e) => {
                self.expression = e;
                self.recheck();
            }
            CustomMessage::Cancel => {}
            CustomMessage::Apply => return Some(self.step()),
        }
        None
    }

    pub fn view(&self, tokens: Tokens) -> Element<'_, CustomMessage> {
        let status: Element<'_, CustomMessage> = match &self.check {
            Ok(t) => text(tr_with("ST_DLG_CUSTOM_RESULT", &[("type", &t)]))
                .color(tokens.muted_text)
                .into(),
            Err(e) if e.is_empty() => text("").into(),
            Err(e) => text(e).style(iced::widget::text::danger).into(),
        };
        let columns: Vec<String> = self
            .schema
            .fields()
            .iter()
            .map(|f| format!("[{}]", f.name()))
            .collect();
        let mut body = column![
            text(tr("ST_DLG_CUSTOM_TITLE")).size(20),
            row![
                text(tr("ST_DLG_COLUMN_NAME")).width(90),
                text_input(&tr("ST_DLG_COLUMN_NAME_PLACEHOLDER"), &self.name)
                    .id(NAME_ID)
                    .on_input(CustomMessage::Name)
                    .on_submit(CustomMessage::Apply),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            row![
                text(tr("ST_DLG_CUSTOM_FORMULA")).width(90),
                text_input(&tr("ST_DLG_CUSTOM_FORMULA_EXAMPLE"), &self.expression)
                    .id(EXPRESSION_ID)
                    .on_input(CustomMessage::Expression)
                    .on_submit(CustomMessage::Apply),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            status,
            text(tr_with(
                "ST_DLG_CUSTOM_COLUMNS",
                &[("columns", &columns.join(", "))]
            ))
            .size(12)
            .color(tokens.muted_text),
            text(crate::i18n::model::formula_help())
                .size(12)
                .color(tokens.muted_text),
        ]
        .spacing(12);
        if let Some(error) = &self.error {
            body = body.push(text(error).style(iced::widget::text::danger));
        }
        body = body.push(buttons(
            "ST_COMMON_OK",
            CustomMessage::Cancel,
            CustomMessage::Apply,
        ));
        card(body.into(), tokens, 620.0)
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

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
