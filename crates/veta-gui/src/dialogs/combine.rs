//! Columns → Struct: combine columns into a struct column.

use super::*;
use iced::widget::column;

/// Combine columns into a struct column, placed where the first was.
#[derive(Debug, Clone, PartialEq)]
pub struct CombineDialog {
    columns: Vec<String>,
    name: String,
    /// Position of the first column.
    at: usize,
    /// Names of the other columns.
    taken: Vec<String>,
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum CombineMessage {
    Name(String),
    Apply,
    Cancel,
}

impl CombineDialog {
    /// `taken`: the names of the other columns.
    pub fn new(columns: Vec<String>, name: String, at: usize, taken: Vec<String>) -> Self {
        Self {
            columns,
            name,
            at,
            taken,
            error: None,
        }
    }

    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }

    /// The columns and struct name, on Apply.
    pub fn update(&mut self, message: CombineMessage) -> Option<(Vec<String>, String)> {
        self.error = None;
        match message {
            CombineMessage::Name(n) => self.name = n,
            CombineMessage::Cancel => {}
            CombineMessage::Apply => {
                let name = self.name.trim().to_owned();
                if self.taken.contains(&name) {
                    let error = crate::document::invalid(
                        veta_core::error::ErrorCode::ColumnExists,
                        vec![("column", name)],
                    );
                    self.error = Some(error_text(&error));
                    return None;
                }
                return Some((self.columns.clone(), name));
            }
        }
        None
    }

    pub fn view(&self, tokens: Tokens) -> Element<'_, CombineMessage> {
        let mut body = column![
            text(tr("ST_DLG_COMBINE_TITLE")).size(20),
            text(tr_with(
                "ST_DLG_COMBINE_COLUMNS",
                &[("columns", &self.columns.join(", "))]
            ))
            .color(tokens.muted_text),
            row![
                text(tr("ST_DLG_NEW_COLUMN")).width(90),
                text_input(&tr("ST_DLG_COLUMN_NAME_PLACEHOLDER"), &self.name)
                    .id(NAME_ID)
                    .on_input(CombineMessage::Name)
                    .on_submit(CombineMessage::Apply),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            text(tr("ST_DLG_COMBINE_NOTE")).color(tokens.muted_text),
        ]
        .spacing(14);
        if let Some(error) = &self.error {
            body = body.push(text(error).style(iced::widget::text::danger));
        }
        body = body.push(buttons(
            "ST_COMMON_OK",
            CombineMessage::Cancel,
            CombineMessage::Apply,
        ));
        card(body.into(), tokens, 440.0)
    }
}

impl StepDialog for CombineDialog {
    fn update(&mut self, message: StepMessage) -> Option<Vec<Op>> {
        let StepMessage::Combine(message) = message else {
            return None;
        };
        CombineDialog::update(self, message)
            .map(|(columns, name)| combine_steps(&columns, &name, self.at))
    }

    fn cancels(&self, message: &StepMessage) -> bool {
        matches!(message, StepMessage::Combine(CombineMessage::Cancel))
    }

    fn view(&self, tokens: Tokens) -> Element<'_, StepMessage> {
        CombineDialog::view(self, tokens).map(StepMessage::Combine)
    }

    fn set_error(&mut self, error: String) -> Option<String> {
        CombineDialog::set_error(self, error);
        None
    }

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The steps combining `columns` into struct column `name` at position
/// `at`: a formula making the struct (fields without a `name.` prefix, so
/// it reverses flattening), then removing the columns and moving it.
pub fn combine_steps(columns: &[String], name: &str, at: usize) -> Vec<Op> {
    let prefix = format!("{name}.");
    let fields: Vec<String> = columns
        .iter()
        .map(|c| {
            let field = c.strip_prefix(&prefix).unwrap_or(c);
            format!("{}, [{c}]", formula_text(field))
        })
        .collect();
    let others: Vec<String> = columns.iter().filter(|c| *c != name).cloned().collect();
    vec![
        Op::ApplyFormula {
            name: name.to_owned(),
            formula: format!("struct({})", fields.join(", ")),
            invalid: Invalid::default(),
        },
        Op::DropColumns {
            columns: veta_core::Columns::Names(others),
        },
        Op::MoveColumns {
            columns: veta_core::Columns::Names(vec![name.to_owned()]),
            at,
        },
    ]
}
