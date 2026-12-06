//! A formula: a column computed from it, or the condition of a filter
//! step the filter dialog can't show.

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
    /// A filter's condition, not a column: no name, true/false.
    filter: bool,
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

    /// Puts a new column at `at`.
    pub fn with_at(mut self, at: usize) -> Self {
        self.at = Some(at);
        self
    }

    fn step(&self) -> Op {
        if self.filter {
            return Op::Filter {
                condition: self.expression.clone(),
            };
        }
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
            .map(|f| format!("[{}]", f.name()))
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
                text_input(&tr("ST_DLG_CUSTOM_FORMULA_EXAMPLE"), &self.expression)
                    .id(EXPRESSION_ID)
                    .on_input(CustomMessage::Expression)
                    .on_submit(CustomMessage::Apply),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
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

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
