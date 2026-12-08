//! The temporary filter view, filter steps and sorting.

use super::*;
use crate::document::{Condition, Filter, FilterOp};
use veta_core::Order;

/// Sort columns and their orders.
type SortKeys = Vec<(String, Order)>;

impl App {
    /// Filter and sort messages.
    pub(crate) fn filter_message(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ClearFilter => {
                if let Some(id) = self.active {
                    self.clear_filter(id);
                }
            }
            _ => unreachable!("not a filter message"),
        }
        Task::none()
    }

    /// Filter and sort ribbon actions.
    pub(crate) fn filter_action(&mut self, action: Action) -> Task<Message> {
        match action {
            Action::FilterRows => {
                if let Some(id) = self.active {
                    return self.open_filter_dialog(id, None);
                }
            }
            Action::CustomSort => {
                if let Some(id) = self.active {
                    return self.open_sort_dialog(id, None);
                }
            }
            Action::SortAscending | Action::SortDescending => {
                if let Some(id) = self.active {
                    self.sort_selected(id, action == Action::SortDescending);
                }
            }
            _ => unreachable!("not a filter action"),
        }
        Task::none()
    }

    /// Opens the filter dialog on the selected column (or the filter
    /// shown), or on the filter step at `index` (given its condition).
    pub(crate) fn open_filter_dialog(
        &mut self,
        id: DocumentId,
        step: Option<(usize, String)>,
    ) -> Task<Message> {
        let Some(doc) = self.workbook.get(id) else {
            return Task::none();
        };
        let Some(schema) = level_schema(doc, step.as_ref().map(|(i, _)| *i)) else {
            return Task::none();
        };
        let (replace, filter) = match step {
            Some((i, condition)) => match Filter::from_formula(&condition, &schema) {
                Some(filter) => (Some(i), Some(filter)),
                // Written by hand (in a recipe): edited as a formula.
                None => {
                    let dialog = CustomDialog::filter(schema, condition);
                    let dialog = self.with_preview(id, dialog, i);
                    self.open_step_dialog(id, dialog, Some(i));
                    return iced::widget::operation::focus(dialogs::EXPRESSION_ID);
                }
            },
            None => (None, self.tab(id).and_then(|t| t.grid.filter().cloned())),
        };
        let nested = nested_columns(&schema);
        let dialog = match filter {
            Some(filter) => FilterDialog::edit(schema, &filter),
            None => {
                let selected = self
                    .selected_columns(id)
                    .and_then(|c| schema.fields().get(c.start).map(|f| f.name().clone()));
                FilterDialog::new(schema, selected)
            }
        }
        .with_nested(nested);
        self.open_step_dialog(id, dialog, replace);
        iced::widget::operation::focus(dialogs::FILTER_VALUE_ID)
    }

    /// Opens the sort dialog on the selected column, or on the sort step at
    /// `index`.
    pub(crate) fn open_sort_dialog(
        &mut self,
        id: DocumentId,
        step: Option<(usize, SortKeys, bool)>,
    ) -> Task<Message> {
        let Some(doc) = self.workbook.get(id) else {
            return Task::none();
        };
        let Some(schema) = level_schema(doc, step.as_ref().map(|(i, ..)| *i)) else {
            return Task::none();
        };
        let columns = column_names(&schema);
        let (replace, keys, nulls_first) = match step {
            Some((i, keys, nulls_first)) => (Some(i), keys, nulls_first),
            None => {
                let column = self
                    .selected_column_names(id)
                    .into_iter()
                    .next()
                    .or_else(|| columns.first().cloned())
                    .unwrap_or_default();
                (None, vec![(column, Order::Asc)], false)
            }
        };
        self.open_step_dialog(id, SortDialog::new(columns, keys, nulls_first), replace);
        Task::none()
    }

    /// Filters the rows shown (not a step) by `condition`. The filter is
    /// computed in the background; the table is read-only until it is
    /// cleared or applied. A condition the filter dialog can't show is
    /// added as a step instead.
    pub(crate) fn set_view_filter(
        &mut self,
        id: DocumentId,
        condition: &str,
    ) -> Result<(), String> {
        let Some(doc) = self.workbook.get(id) else {
            return Ok(());
        };
        if !doc.status().is_ready() {
            return Err(tr("ST_MSG_WAIT_STEPS"));
        }
        let Some(filter) = Filter::from_formula(condition, &doc.schema()) else {
            let step = Op::Filter {
                condition: condition.to_owned(),
            };
            return match self
                .workbook
                .get_mut(id)
                .map(|d| d.execute(Command::AddStep(step)))
            {
                Some(Err(e)) => Err(error_text(&e)),
                _ => {
                    self.refresh(id);
                    Ok(())
                }
            };
        };
        self.show_filter(id, filter)
    }

    /// Shows the rows `filter` keeps.
    fn show_filter(&mut self, id: DocumentId, filter: Filter) -> Result<(), String> {
        let Some(doc) = self.workbook.get(id) else {
            return Ok(());
        };
        let condition = filter.formula(&doc.schema());
        let frame = doc
            .output()
            .and_then(|output| Op::Filter { condition }.apply(&output))
            .map_err(|e| error_text(&e))?;
        self.commit_edit_or_drop();
        self.grid_do(id, |grid, doc| grid.set_filter(Some((filter, frame)), doc));
        Ok(())
    }

    pub(crate) fn clear_filter(&mut self, id: DocumentId) {
        self.grid_do(id, |grid, doc| grid.set_filter(None, doc));
    }

    /// Turns the temporary filter into a step that keeps (or removes) the
    /// rows it shows, and clears it.
    pub(crate) fn apply_filter(&mut self, id: DocumentId, remove: bool) {
        let Some(filter) = self.tab(id).and_then(|t| t.grid.filter().cloned()) else {
            return;
        };
        let Some(schema) = self.workbook.get(id).map(Document::schema) else {
            return;
        };
        self.clear_filter(id);
        let filter = Filter {
            exclude: remove,
            ..filter
        };
        let condition = filter.formula(&schema);
        self.execute(id, Command::AddStep(Op::Filter { condition }));
    }

    /// Sorts by the selected column.
    pub(crate) fn sort_selected(&mut self, id: DocumentId, descending: bool) {
        let column = self
            .selected_columns(id)
            .map(|c| c.start)
            .or_else(|| self.tab(id)?.grid.selected().map(|s| s.1));
        let Some(column) = column.and_then(|c| self.column_names(id, c..c + 1).pop()) else {
            self.errors.push(tr("ST_MSG_SELECT_COLUMN_SORT"));
            return;
        };
        let order = if descending { Order::Desc } else { Order::Asc };
        let sort = Op::Sort {
            keys: vec![(column, order)],
            nulls_first: false,
        };
        self.execute(id, Command::AddStep(sort));
    }

    /// Keeps (or removes) the rows whose value in the selected cell's
    /// column equals that cell's.
    pub(crate) fn quick_filter(&mut self, id: DocumentId, keep: bool) {
        let Some((_, column)) = self.selected_cell(id) else {
            return;
        };
        let Some(value) = self.cell_value(id) else {
            return;
        };
        let op = match (&value, keep) {
            (Some(_), true) => FilterOp::Equals,
            (Some(_), false) => FilterOp::NotEquals,
            (None, true) => FilterOp::IsNull,
            (None, false) => FilterOp::IsNotNull,
        };
        let condition = Condition {
            column,
            op,
            value: value.unwrap_or_default(),
            case_sensitive: true,
        };
        let current = self.tab(id).and_then(|t| t.grid.filter().cloned());
        let filter = match current {
            Some(mut f) if f.match_all => {
                f.conditions.push(condition);
                f
            }
            _ => Filter {
                conditions: vec![condition],
                match_all: true,
                exclude: false,
            },
        };
        if let Err(e) = self.show_filter(id, filter) {
            self.errors.push(e);
        }
    }
}

/// The schema after `level` steps, or the current one.
fn level_schema(
    doc: &Document,
    level: Option<usize>,
) -> Option<veta_core::arrow::datatypes::SchemaRef> {
    match level {
        Some(i) => doc.schema_at(i),
        None => Some(doc.schema()),
    }
}

fn column_names(schema: &veta_core::arrow::datatypes::Schema) -> Vec<String> {
    schema.fields().iter().map(|f| f.name().clone()).collect()
}
