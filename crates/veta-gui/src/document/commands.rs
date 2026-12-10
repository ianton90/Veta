//! [`Command`]: every change the app makes to a document, turned into
//! frame methods. Each is one change to undo.

use veta_core::display::PathPart;
use veta_core::error::ErrorCode;
use veta_core::model::FileMetadata;
use veta_core::recipe::{Op, apply_steps};
use veta_core::{DataFrame, Result, WriterSettings};

use super::{Document, invalid};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Command {
    /// Replaces the file's metadata (a step). Keys must be unique and not
    /// empty.
    SetMetadata(FileMetadata),
    /// Replaces the settings used when saving (a step).
    SetWriterSettings(WriterSettings),
    /// Sets a cell from text, read as the column's type. `None`, or blank
    /// text in a non-text column, sets null.
    SetCell {
        row: usize,
        column: String,
        value: Option<String>,
    },
    /// Sets a block of cells from text, from `row` and the column at index
    /// `column`. Rows are added at the end if the block reaches past the
    /// last row.
    PasteCells {
        row: usize,
        column: usize,
        values: Vec<Vec<Option<String>>>,
    },
    /// Like [`Command::PasteCells`], into columns or fields of struct
    /// columns: value `j` of each line goes to `targets[j]`, a column index
    /// and the field names down to the field (empty for the column).
    PasteFields {
        row: usize,
        targets: Vec<(usize, Vec<String>)>,
        values: Vec<Vec<Option<String>>>,
    },
    /// Sets the value at `path` inside a nested cell from text. A list index
    /// equal to the list's length appends; missing struct fields are made.
    SetValue {
        row: usize,
        column: String,
        path: Vec<PathPart>,
        value: Option<String>,
    },
    /// Inserts an item at `index` in the list or map at `path` in a cell
    /// (empty: the cell is it). A map entry needs `key`.
    InsertItem {
        row: usize,
        column: String,
        path: Vec<PathPart>,
        index: usize,
        key: Option<String>,
    },
    /// Removes item `index` of the list or map at `path` in a cell.
    RemoveItem {
        row: usize,
        column: String,
        path: Vec<PathPart>,
        index: usize,
    },
    /// Renames the key of entry `index` of the map at `path` in a cell.
    SetKey {
        row: usize,
        column: String,
        path: Vec<PathPart>,
        index: usize,
        key: String,
    },
    /// Adds a step at the end.
    AddStep(Op),
    /// Adds steps (a recipe's) at the end.
    AppendSteps(Vec<Op>),
    /// Replaces every step (with a recipe's).
    ReplaceSteps(Vec<Op>),
    /// Removes step `index`; later steps may become broken.
    RemoveStep { index: usize },
    /// Moves step `from` to position `to`.
    MoveStep { from: usize, to: usize },
    /// Replaces step `index` (after editing its settings).
    ReplaceStep { index: usize, step: Op },
}

/// Whether a step refers to rows by position, so changing an earlier step
/// can make it apply to other rows.
pub(crate) fn is_positional(op: &Op) -> bool {
    matches!(
        op,
        Op::InsertRows { .. } | Op::KeepRows { .. } | Op::DropRows { .. } | Op::Set { .. }
    )
}

impl Document {
    /// Applies `command`; on error the document is left as it was. While a
    /// step computes, only removing a step is allowed.
    pub(crate) fn execute(&mut self, command: Command) -> Result<()> {
        let computing = matches!(self.status(), super::Status::Computing { .. });
        if computing && !matches!(command, Command::RemoveStep { .. }) {
            return Err(invalid(ErrorCode::StepsComputing, vec![]));
        }
        let frame = self.planned(command)?;
        self.set_frame(frame);
        Ok(())
    }

    /// The frame after `command`.
    fn planned(&self, command: Command) -> Result<DataFrame> {
        let frame = &self.frame;
        match command {
            Command::SetMetadata(metadata) => frame.set_metadata(metadata),
            Command::SetWriterSettings(settings) => frame.set_writer_settings(settings),
            Command::SetCell { row, column, value } => {
                frame.set_text(row, &column, value.as_deref())
            }
            Command::PasteCells {
                row,
                column,
                values,
            } => frame.paste(row, column, &values),
            Command::PasteFields {
                row,
                targets,
                values,
            } => frame.paste_fields(row, &targets, &values),
            Command::SetValue {
                row,
                column,
                path,
                value,
            } => frame.set_at(row, &column, &path, value.as_deref()),
            Command::InsertItem {
                row,
                column,
                path,
                index,
                key,
            } => frame.insert_item(row, &column, &path, index, key.as_deref()),
            Command::RemoveItem {
                row,
                column,
                path,
                index,
            } => frame.remove_item(row, &column, &path, index),
            Command::SetKey {
                row,
                column,
                path,
                index,
                key,
            } => frame.set_key(row, &column, &path, index, &key),
            Command::AddStep(op) => op.apply(frame),
            Command::AppendSteps(ops) => frame.change(|f| apply_steps(f, &ops)),
            Command::ReplaceSteps(ops) => {
                let base = self.frame_at_base();
                frame.change(|_| apply_steps(&base, &ops))
            }
            Command::RemoveStep { index } => frame.remove_step(self.frame_step(index)),
            Command::MoveStep { from, to } => {
                frame.move_step(self.frame_step(from), self.frame_step(to))
            }
            Command::ReplaceStep { index, step } => {
                frame.edit_step(self.frame_step(index), |before| step.apply(before))
            }
        }
    }

    /// The frame before the first shown step.
    fn frame_at_base(&self) -> DataFrame {
        match self.base {
            0 => DataFrame::new().lazy(),
            n => self
                .frame
                .at_step(n - 1)
                .unwrap_or_else(|_| DataFrame::new().lazy()),
        }
    }
}
