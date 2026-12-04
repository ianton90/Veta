//! [`Command`]: every change the app makes to a document, turned into
//! frame methods. Each is one change to undo.

use veta_core::DataFrame;
use veta_core::arrow::datatypes::DataType;
use veta_core::display::{PathPart, field_type, map_key_type, type_at, value_json};
use veta_core::error::ErrorCode;
use veta_core::model::{FileMetadata, KeyValue};
use veta_core::recipe::Op;
use veta_core::values::{ListEdit, MapEdit, edit_list, edit_map, fill_null_list, parse_value};
use veta_core::{Error, Result, WriterSettings};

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
            Command::SetMetadata(metadata) => {
                check_keys(&metadata.key_value)?;
                for (column, entries) in &metadata.columns {
                    if frame.schema().field_with_name(column).is_err() {
                        return Err(invalid(
                            ErrorCode::ColumnNotFound,
                            vec![("column", column.clone())],
                        ));
                    }
                    check_keys(entries)?;
                }
                frame.set_metadata(metadata)
            }
            Command::SetWriterSettings(settings) => {
                if settings.max_row_group_rows == 0 {
                    return Err(invalid(ErrorCode::RowGroupSize, vec![]));
                }
                frame.set_writer_settings(settings)
            }
            Command::SetCell { row, column, value } => {
                let data_type = column_type(frame, &column)?;
                frame.set(
                    row,
                    column.as_str(),
                    parse_value(value.as_deref(), &data_type)?,
                )
            }
            Command::PasteCells {
                row,
                column,
                values,
            } => {
                let width = paste_width(&values)?;
                let columns = frame.num_columns();
                if column + width > columns {
                    return Err(invalid(
                        ErrorCode::PasteTooWide,
                        vec![
                            ("width", width.to_string()),
                            ("fit", columns.saturating_sub(column).to_string()),
                            ("column", (column + 1).to_string()),
                        ],
                    ));
                }
                let targets: Vec<_> = (column..column + width).map(|c| (c, Vec::new())).collect();
                frame.change(|f| paste(f, row, &targets, &values))
            }
            Command::PasteFields {
                row,
                targets,
                values,
            } => {
                let width = paste_width(&values)?;
                if width > targets.len() {
                    return Err(invalid(
                        ErrorCode::PasteTooWideThere,
                        vec![
                            ("width", width.to_string()),
                            ("fit", targets.len().to_string()),
                        ],
                    ));
                }
                frame.change(|f| paste(f, row, &targets, &values))
            }
            Command::SetValue {
                row,
                column,
                path,
                value,
            } => set_value(frame, row, &column, &path, value.as_deref()),
            Command::InsertItem {
                row,
                column,
                path,
                index,
                key,
            } => match container(frame, &column, &path)? {
                Container::List => edit_cell(frame, row, &column, |json| {
                    edit_list(json, &path, &ListEdit::Insert(index))
                }),
                Container::Map(key_type) => {
                    let key = key.ok_or_else(|| invalid(ErrorCode::EntryNeedsKey, vec![]))?;
                    let edit = MapEdit::Insert {
                        index,
                        key: &key,
                        key_type: &key_type,
                    };
                    edit_cell(frame, row, &column, |json| edit_map(json, &path, &edit))
                }
                Container::Fixed => Err(invalid(ErrorCode::FixedListGrow, vec![])),
            },
            Command::RemoveItem {
                row,
                column,
                path,
                index,
            } => match container(frame, &column, &path)? {
                Container::List => edit_cell(frame, row, &column, |json| {
                    edit_list(json, &path, &ListEdit::Remove(index))
                }),
                Container::Map(_) => edit_cell(frame, row, &column, |json| {
                    edit_map(json, &path, &MapEdit::Remove(index))
                }),
                Container::Fixed => Err(invalid(ErrorCode::FixedListShrink, vec![])),
            },
            Command::SetKey {
                row,
                column,
                path,
                index,
                key,
            } => match container(frame, &column, &path)? {
                Container::Map(key_type) => {
                    let edit = MapEdit::SetKey {
                        index,
                        key: &key,
                        key_type: &key_type,
                    };
                    edit_cell(frame, row, &column, |json| edit_map(json, &path, &edit))
                }
                _ => Err(invalid(
                    ErrorCode::NoMapAt,
                    vec![("column", column), ("path", describe(&path))],
                )),
            },
            Command::AddStep(op) => op.apply(frame),
            Command::AppendSteps(ops) => frame.change(|f| apply_all(f, &ops)),
            Command::ReplaceSteps(ops) => {
                let base = self.frame_at_base();
                frame.change(|_| apply_all(&base, &ops))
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

/// `frame` with `ops` added; the first that doesn't apply gives its error,
/// with its number.
fn apply_all(frame: &DataFrame, ops: &[Op]) -> Result<DataFrame> {
    let mut frame = frame.clone();
    for (i, op) in ops.iter().enumerate() {
        frame = op.apply(&frame).map_err(|e| {
            Error::Invalid(veta_core::error::Invalid {
                code: ErrorCode::RecipeStep,
                args: vec![("step", (i + 1).to_string())],
                cause: Some(std::sync::Arc::new(e)),
            })
        })?;
    }
    Ok(frame)
}

fn check_keys(entries: &[KeyValue]) -> Result<()> {
    for (i, kv) in entries.iter().enumerate() {
        if kv.key.trim().is_empty() {
            return Err(invalid(ErrorCode::MetadataKeyEmpty, vec![]));
        }
        if entries[..i].iter().any(|other| other.key == kv.key) {
            return Err(invalid(
                ErrorCode::MetadataKeyTwice,
                vec![("key", kv.key.clone())],
            ));
        }
    }
    Ok(())
}

fn column_type(frame: &DataFrame, column: &str) -> Result<DataType> {
    Ok(frame
        .schema()
        .field_with_name(column)
        .map_err(|_| {
            invalid(
                ErrorCode::ColumnNotFound,
                vec![("column", column.to_owned())],
            )
        })?
        .data_type()
        .clone())
}

/// The widest line of pasted `values`; an error if there is nothing.
fn paste_width(values: &[Vec<Option<String>>]) -> Result<usize> {
    match values.iter().map(Vec::len).max().unwrap_or(0) {
        0 => Err(invalid(ErrorCode::NothingToPaste, vec![])),
        width => Ok(width),
    }
}

/// An error about row `row` (0-based) of `column`.
fn at_cell(row: usize, column: &str, cause: Error) -> Error {
    Error::Invalid(veta_core::error::Invalid {
        code: ErrorCode::RowColumn,
        args: vec![
            ("row", (row + 1).to_string()),
            ("column", column.to_owned()),
        ],
        cause: Some(std::sync::Arc::new(cause)),
    })
}

/// Pastes `values` from `row` down into `targets` (a column index and the
/// field names down to a field, empty for the whole column), adding rows
/// past the end.
fn paste(
    frame: &DataFrame,
    row: usize,
    targets: &[(usize, Vec<String>)],
    values: &[Vec<Option<String>>],
) -> Result<DataFrame> {
    let schema = frame.schema();
    let rows = frame.num_rows()?;
    let end = row + values.len();
    let mut frame = match end > rows {
        true => frame.insert_rows(rows, end - rows)?,
        false => frame.clone(),
    };
    // Fields are set into the struct values already there.
    let nested = targets.iter().any(|(_, path)| !path.is_empty());
    let current = match nested && row < rows {
        true => Some(frame.rows(row..end.min(rows))?),
        false => None,
    };
    for (i, line) in values.iter().enumerate() {
        let r = row + i;
        // Fields of one struct cell are set one after the other.
        let mut cells: Vec<(usize, String)> = Vec::new();
        for (j, value) in line.iter().enumerate() {
            let (c, path) = &targets[j];
            let field = schema.fields().get(*c).ok_or_else(|| {
                invalid(ErrorCode::NoColumnAt, vec![("column", (c + 1).to_string())])
            })?;
            let name = field.name();
            let leaf = field_type(field.data_type(), path).ok_or_else(|| {
                invalid(
                    ErrorCode::FieldNotFound,
                    vec![("at", name.clone()), ("field", path.join("."))],
                )
            })?;
            if path.is_empty() {
                let value = parse_value(value.as_deref(), leaf).map_err(|e| at_cell(r, name, e))?;
                if value.null_count() > 0 && !field.is_nullable() {
                    return Err(invalid(
                        ErrorCode::NotNullableRow,
                        vec![("column", name.clone()), ("row", (r + 1).to_string())],
                    ));
                }
                cells.retain(|(cc, _)| cc != c);
                frame = frame.set(r, *c, value)?;
                continue;
            }
            let json = match cells.iter().position(|(cc, _)| cc == c) {
                Some(k) => cells.remove(k).1,
                None => current
                    .as_ref()
                    .filter(|b| i < b.num_rows())
                    .and_then(|b| value_json(b.column(*c).as_ref(), i).ok().flatten())
                    .unwrap_or_else(|| "null".into()),
            };
            let pointer: Vec<_> = path.iter().cloned().map(PathPart::Field).collect();
            let json = veta_core::values::set_nested(&json, &pointer, value.as_deref(), leaf)
                .map_err(|e| at_cell(r, name, e))?;
            cells.push((*c, json));
        }
        for (c, json) in cells {
            let value = parse_value(Some(&json), schema.field(c).data_type())?;
            frame = frame.set(r, c, value)?;
        }
    }
    Ok(frame)
}

/// Sets the value at `path` (not empty) in a cell.
fn set_value(
    frame: &DataFrame,
    row: usize,
    column: &str,
    path: &[PathPart],
    value: Option<&str>,
) -> Result<DataFrame> {
    if path.is_empty() {
        return Err(invalid(ErrorCode::NoPathInCell, vec![]));
    }
    let column_type = column_type(frame, column)?;
    let no_value = || {
        invalid(
            ErrorCode::NoValueAt,
            vec![("column", column.to_owned()), ("path", describe(path))],
        )
    };
    let leaf = type_at(&column_type, path).ok_or_else(no_value)?.clone();
    let (parent, last) = path.split_at(path.len() - 1);
    // A list index at the end may append; a null fixed-size list is filled
    // with nulls first.
    if let PathPart::Index(index) = last[0] {
        let edit = ListEdit::Set {
            index,
            text: value,
            item_type: &leaf,
        };
        let fixed = match type_at(&column_type, parent) {
            Some(DataType::FixedSizeList(_, n)) => Some(*n as usize),
            _ => None,
        };
        if fixed.is_some_and(|n| index >= n) {
            return Err(no_value());
        }
        return edit_cell(frame, row, column, |json| {
            let json = match fixed {
                Some(n) => fill_null_list(json, parent, n)?,
                None => json.to_owned(),
            };
            edit_list(&json, parent, &edit)
        });
    }
    edit_cell(frame, row, column, |json| {
        veta_core::values::set_nested(json, path, value, &leaf)
    })
}

/// A list or map that items are added to or removed from.
enum Container {
    List,
    /// A map, and its key type.
    Map(DataType),
    /// A fixed-size list: items can only be set.
    Fixed,
}

/// The list or map at `path` in `column`.
fn container(frame: &DataFrame, column: &str, path: &[PathPart]) -> Result<Container> {
    let column_type = column_type(frame, column)?;
    match type_at(&column_type, path) {
        Some(DataType::List(_) | DataType::LargeList(_)) => Ok(Container::List),
        Some(DataType::FixedSizeList(..)) => Ok(Container::Fixed),
        Some(t @ DataType::Map(..)) => Ok(Container::Map(
            map_key_type(t).cloned().unwrap_or(DataType::Utf8),
        )),
        _ if path.is_empty() => Err(invalid(
            ErrorCode::NotListOrMapColumn,
            vec![("column", column.to_owned())],
        )),
        _ => Err(invalid(
            ErrorCode::NotListOrMapAt,
            vec![("column", column.to_owned()), ("path", describe(path))],
        )),
    }
}

/// A path as text, e.g. `orders[0].options{1}` (`{1}`: entry 1 of a map).
fn describe(path: &[PathPart]) -> String {
    let mut out = String::new();
    for part in path {
        match part {
            PathPart::Field(name) if out.is_empty() => out.push_str(name),
            PathPart::Field(name) => out.push_str(&format!(".{name}")),
            PathPart::Index(i) => out.push_str(&format!("[{i}]")),
            PathPart::Entry(i) => out.push_str(&format!("{{{i}}}")),
        }
    }
    out
}

/// Sets the cell at `row`, `column` to its JSON changed by `change`.
fn edit_cell(
    frame: &DataFrame,
    row: usize,
    column: &str,
    change: impl FnOnce(&str) -> Result<String>,
) -> Result<DataFrame> {
    let data_type = column_type(frame, column)?;
    let current = frame.value(row, column)?;
    let json = value_json(current.as_ref(), 0)?.unwrap_or_else(|| "null".into());
    let value = parse_value(Some(&change(&json)?), &data_type)?;
    frame.set(row, column, value)
}
