//! Keep rows that match conditions.

use super::*;
use iced::widget::column;

/// Id of the first condition's value field, focused when the dialog opens.
pub const FILTER_VALUE_ID: iced::widget::Id = iced::widget::Id::new("filter-value");

/// Operators that apply to nested (struct, list, map) columns: equality
/// with a JSON value, text tests on their JSON text, and null tests.
const NESTED_OPS: [FilterOp; 8] = [
    FilterOp::Equals,
    FilterOp::NotEquals,
    FilterOp::Contains,
    FilterOp::NotContains,
    FilterOp::StartsWith,
    FilterOp::EndsWith,
    FilterOp::IsNull,
    FilterOp::IsNotNull,
];

/// Keep rows that match conditions (Power Query's "Filter Rows").
#[derive(Debug, Clone, PartialEq)]
pub struct FilterDialog {
    /// The columns, to write the formula with.
    schema: SchemaRef,
    columns: Vec<String>,
    /// Columns with nested types.
    nested: Vec<String>,
    conditions: Vec<Condition>,
    matching: Matching,
    /// Kept from an edited step: remove the matching rows.
    exclude: bool,
    error: Option<String>,
}

/// Whether every condition or any of them must hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matching {
    All,
    Any,
}

impl std::fmt::Display for Matching {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&tr(match self {
            Self::All => "ST_DLG_FILTER_ALL",
            Self::Any => "ST_DLG_FILTER_ANY",
        }))
    }
}

#[derive(Debug, Clone)]
pub enum FilterMessage {
    Column(usize, String),
    Op(usize, FilterOp),
    Value(usize, String),
    CaseSensitive(usize, bool),
    Add,
    Remove(usize),
    Matching(Matching),
    Apply,
    Cancel,
}

impl FilterDialog {
    /// A dialog with one condition on `column` (or the first column).
    pub fn new(schema: SchemaRef, column: Option<String>) -> Self {
        let columns: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
        let column = column
            .or_else(|| columns.first().cloned())
            .unwrap_or_default();
        Self {
            schema,
            columns,
            nested: Vec::new(),
            conditions: vec![Condition {
                column,
                op: FilterOp::Equals,
                value: String::new(),
                case_sensitive: false,
            }],
            matching: Matching::All,
            exclude: false,
            error: None,
        }
    }

    /// A dialog editing an existing filter.
    pub fn edit(schema: SchemaRef, filter: &Filter) -> Self {
        let columns: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
        Self {
            schema,
            columns,
            nested: Vec::new(),
            conditions: filter.conditions.clone(),
            matching: if filter.match_all {
                Matching::All
            } else {
                Matching::Any
            },
            exclude: filter.exclude,
            error: None,
        }
    }

    /// Marks the columns with nested types (they offer fewer operators).
    pub fn with_nested(mut self, nested: Vec<String>) -> Self {
        self.nested = nested;
        self
    }

    fn is_nested(&self, column: &str) -> bool {
        self.nested.iter().any(|n| n == column)
    }

    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }

    /// The filter as a step.
    pub fn step(&self, filter: &Filter) -> Op {
        Op::Filter {
            condition: filter.formula(&self.schema),
        }
    }

    /// Handles a message. Returns the filter to apply on submit.
    pub fn update(&mut self, message: FilterMessage) -> Option<Filter> {
        self.error = None;
        match message {
            FilterMessage::Column(i, column) => {
                let nested = self.is_nested(&column);
                self.edit_condition(i, |c| {
                    c.column = column;
                    if nested && !NESTED_OPS.contains(&c.op) {
                        c.op = FilterOp::Equals;
                    }
                });
            }
            FilterMessage::Op(i, op) => self.edit_condition(i, |c| c.op = op),
            FilterMessage::Value(i, value) => self.edit_condition(i, |c| c.value = value),
            FilterMessage::CaseSensitive(i, on) => {
                self.edit_condition(i, |c| c.case_sensitive = on)
            }
            FilterMessage::Add => {
                let column = self.conditions.last().map(|c| c.column.clone());
                let first = Self::new(self.schema.clone(), column).conditions;
                self.conditions.extend(first);
            }
            FilterMessage::Remove(i) => {
                if self.conditions.len() > 1 && i < self.conditions.len() {
                    self.conditions.remove(i);
                }
            }
            FilterMessage::Matching(matching) => self.matching = matching,
            FilterMessage::Cancel => {}
            FilterMessage::Apply => {
                if let Err(error) = self.check_json() {
                    self.error = Some(error);
                    return None;
                }
                return Some(Filter {
                    conditions: self.conditions.clone(),
                    match_all: self.matching == Matching::All,
                    exclude: self.exclude,
                });
            }
        }
        None
    }

    /// Values compared with nested columns must be JSON of their type
    /// (other text would match no row).
    fn check_json(&self) -> Result<(), String> {
        for c in &self.conditions {
            if !self.is_nested(&c.column) || !matches!(c.op, FilterOp::Equals | FilterOp::NotEquals)
            {
                continue;
            }
            if let Ok(field) = self.schema.field_with_name(&c.column) {
                veta_core::values::parse_value(Some(&c.value), field.data_type())
                    .map_err(|e| error_text(&e))?;
            }
        }
        Ok(())
    }

    fn edit_condition(&mut self, i: usize, change: impl FnOnce(&mut Condition)) {
        if let Some(condition) = self.conditions.get_mut(i) {
            change(condition);
        }
    }

    pub fn view(&self, tokens: Tokens) -> Element<'_, FilterMessage> {
        let mut list = column![].spacing(8);
        for (i, c) in self.conditions.iter().enumerate() {
            let nested = self.is_nested(&c.column);
            let placeholder = tr(match nested {
                true => "ST_DLG_FILTER_JSON_VALUE",
                false => "ST_DLG_FILTER_VALUE",
            });
            let mut value = text_input(&placeholder, &c.value).width(Length::Fill);
            if i == 0 {
                value = value.id(FILTER_VALUE_ID);
            }
            let ops: Vec<Labeled<FilterOp>> = if nested {
                NESTED_OPS.map(Labeled).to_vec()
            } else {
                FilterOp::ALL.map(Labeled).to_vec()
            };
            if c.op.needs_value() {
                value = value
                    .on_input(move |v| FilterMessage::Value(i, v))
                    .on_submit(FilterMessage::Apply);
            }
            let mut remove = button(text("✕")).style(button::text);
            if self.conditions.len() > 1 {
                remove = remove.on_press(FilterMessage::Remove(i));
            }
            list = list.push(
                row![
                    pick_list(self.columns.clone(), Some(c.column.clone()), move |col| {
                        FilterMessage::Column(i, col)
                    })
                    .width(160),
                    pick_list(ops, Some(Labeled(c.op)), move |op: Labeled<FilterOp>| {
                        FilterMessage::Op(i, op.0)
                    })
                    .width(190),
                    value,
                    checkbox(c.case_sensitive)
                        .label("Aa")
                        .on_toggle(move |on| FilterMessage::CaseSensitive(i, on)),
                    remove,
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
        let mut body = column![
            text(tr("ST_DLG_FILTER_TITLE")).size(20),
            row![
                text(tr("ST_DLG_FILTER_KEEP_MATCHING")),
                pick_list(
                    [Matching::All, Matching::Any],
                    Some(self.matching),
                    FilterMessage::Matching
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            scrollable(list).height(Length::Shrink),
            button(text(tr("ST_DLG_FILTER_ADD")))
                .style(button::text)
                .on_press(FilterMessage::Add),
            text(tr("ST_DLG_FILTER_NOTE")).color(tokens.muted_text),
        ]
        .spacing(14);
        if let Some(error) = &self.error {
            body = body.push(text(error).style(iced::widget::text::danger));
        }
        body = body.push(buttons(
            "ST_COMMON_OK",
            FilterMessage::Cancel,
            FilterMessage::Apply,
        ));
        card(body.into(), tokens, 720.0)
    }
}

impl StepDialog for FilterDialog {
    fn update(&mut self, message: StepMessage) -> Option<Vec<Op>> {
        let StepMessage::Filter(message) = message else {
            return None;
        };
        FilterDialog::update(self, message).map(|f| vec![self.step(&f)])
    }

    fn cancels(&self, message: &StepMessage) -> bool {
        matches!(message, StepMessage::Filter(FilterMessage::Cancel))
    }

    fn view(&self, tokens: Tokens) -> Element<'_, StepMessage> {
        FilterDialog::view(self, tokens).map(StepMessage::Filter)
    }

    fn set_error(&mut self, error: String) -> Option<String> {
        FilterDialog::set_error(self, error);
        None
    }

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
