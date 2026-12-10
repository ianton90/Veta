//! The table: its events (selecting, editing, menus, moving columns) and
//! the rows it reads.

use super::*;

impl App {
    /// Grid events and rows read for it.
    pub(crate) fn grid_message(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::RowsRead(id, read, result) => {
                self.grid_do(id, |grid, doc| grid.install_read(read, result, doc));
            }
            Message::Grid(id, event)
                if !self.editable(id)
                    && matches!(
                        event,
                        GridEvent::StartEdit { .. }
                            | GridEvent::ClearCell
                            | GridEvent::InsertRows
                            | GridEvent::DeleteRows
                            | GridEvent::MoveColumn { .. }
                    ) =>
            {
                if !matches!(event, GridEvent::StartEdit { .. }) {
                    self.not_editable(id);
                }
            }
            Message::Grid(id, event) => match event {
                GridEvent::Zoom(steps) => self.zoom_by(steps),
                GridEvent::StartEdit { initial } => return self.start_edit(id, initial),
                GridEvent::EditMove(nav) => {
                    if self.commit_edit() {
                        self.grid_do(id, |grid, doc| grid.apply(GridEvent::Navigate(nav), doc));
                        return iced::widget::operation::focus(GRID_ID);
                    }
                }
                GridEvent::InsertRows | GridEvent::DeleteRows
                    if let Some(item) = self.selected_cell_item(id) =>
                {
                    let change = if event == GridEvent::InsertRows {
                        ItemChange::InsertAbove
                    } else {
                        ItemChange::Remove
                    };
                    return self.insert_or_remove_item(id, &item, change);
                }
                GridEvent::InsertRows => self.insert_rows(id, false),
                GridEvent::MoveColumn { from, to } => self.move_column(id, from, to),
                GridEvent::DeleteRows => self.delete_rows(id),
                GridEvent::ContextMenu { target, position } => {
                    self.commit_edit();
                    self.menu = Some(ContextMenu {
                        document: id,
                        target,
                        position,
                    });
                }
                GridEvent::ClearCell => {
                    let on_slot = self
                        .selected_cell_item(id)
                        .is_some_and(|item| item.item.is_slot());
                    if let Some(value) = self.selected_value(id).filter(|_| !on_slot) {
                        match self.set_value(id, &value, None) {
                            Ok(()) => self.refresh(id),
                            Err(e) => self.errors.push(e),
                        }
                    }
                }
                event => {
                    if matches!(
                        event,
                        GridEvent::Select { .. }
                            | GridEvent::SelectItem { .. }
                            | GridEvent::SelectRows { .. }
                            | GridEvent::Navigate(_)
                    ) {
                        self.commit_edit_or_drop();
                    }
                    self.grid_do(id, |grid, doc| grid.apply(event, doc));
                }
            },
            _ => unreachable!("not a table message"),
        }
        Task::none()
    }
}
