//! Cell edits from text, as a front end makes them: setting a cell, pasting
//! a block of cells or struct fields, and setting, adding and removing
//! values inside struct, list and map cells. Each is one step.

use arrow::datatypes::DataType;

use super::DataFrame;
use crate::display::{PathPart, field_type, map_key_type, type_at, value_json};
use crate::error::{Error, Result, invalid};
use crate::values::{ListEdit, MapEdit, edit_list, edit_map, fill_null_list, parse_value};

impl DataFrame {
    /// `row` of `column` set from text, read as the column's type: `None`,
    /// or blank text in a non-text column, sets null.
    pub fn set_text(&self, row: usize, column: &str, text: Option<&str>) -> Result<Self> {
        let data_type = self.column_type(column)?;
        self.set(row, column, parse_value(text, &data_type)?)
    }

    /// A block of cells set from text, from `row` and the column at index
    /// `column` (one line of `values` per row). Rows are added at the end
    /// if the block reaches past the last row.
    pub fn paste(&self, row: usize, column: usize, values: &[Vec<Option<String>>]) -> Result<Self> {
        let width = paste_width(values)?;
        let columns = self.num_columns();
        if column + width > columns {
            return Err(invalid!(
                PasteTooWide,
                width = width,
                fit = columns.saturating_sub(column),
                column = column + 1
            ));
        }
        let targets: Vec<_> = (column..column + width).map(|c| (c, Vec::new())).collect();
        self.change(|f| f.paste_into(row, &targets, values))
    }

    /// Like [`Self::paste`], into columns or fields of struct columns: value
    /// `j` of each line goes to `targets[j]`, a column index and the field
    /// names down to the field (empty for the column).
    pub fn paste_fields(
        &self,
        row: usize,
        targets: &[(usize, Vec<String>)],
        values: &[Vec<Option<String>>],
    ) -> Result<Self> {
        let width = paste_width(values)?;
        if width > targets.len() {
            return Err(invalid!(
                PasteTooWideThere,
                width = width,
                fit = targets.len()
            ));
        }
        self.change(|f| f.paste_into(row, targets, values))
    }

    /// The value at `path` (not empty) in a struct, list or map cell set
    /// from text. A list index one past the end adds an item.
    pub fn set_at(
        &self,
        row: usize,
        column: &str,
        path: &[PathPart],
        text: Option<&str>,
    ) -> Result<Self> {
        if path.is_empty() {
            return Err(invalid!(NoPathInCell));
        }
        let column_type = self.column_type(column)?;
        let no_value = || invalid!(NoValueAt, column = column, path = describe(path));
        let leaf = type_at(&column_type, path).ok_or_else(no_value)?.clone();
        let (parent, last) = path.split_at(path.len() - 1);
        // A list index at the end may append; a null fixed-size list is filled
        // with nulls first.
        if let PathPart::Index(index) = last[0] {
            let edit = ListEdit::Set {
                index,
                text,
                item_type: &leaf,
            };
            let fixed = match type_at(&column_type, parent) {
                Some(DataType::FixedSizeList(_, n)) => Some(*n as usize),
                _ => None,
            };
            if fixed.is_some_and(|n| index >= n) {
                return Err(no_value());
            }
            return self.edit_cell(row, column, |json| {
                let json = match fixed {
                    Some(n) => fill_null_list(json, parent, n)?,
                    None => json.to_owned(),
                };
                edit_list(&json, parent, &edit)
            });
        }
        self.edit_cell(row, column, |json| {
            crate::values::set_nested(json, path, text, &leaf)
        })
    }

    /// An item added at `index` of the list or map at `path` in a cell (a
    /// map entry with `key`, needed there).
    pub fn insert_item(
        &self,
        row: usize,
        column: &str,
        path: &[PathPart],
        index: usize,
        key: Option<&str>,
    ) -> Result<Self> {
        match self.container(column, path)? {
            Container::List => self.edit_cell(row, column, |json| {
                edit_list(json, path, &ListEdit::Insert(index))
            }),
            Container::Map(key_type) => {
                let key = key.ok_or_else(|| invalid!(EntryNeedsKey))?;
                let edit = MapEdit::Insert {
                    index,
                    key,
                    key_type: &key_type,
                };
                self.edit_cell(row, column, |json| edit_map(json, path, &edit))
            }
            Container::Fixed => Err(invalid!(FixedListGrow)),
        }
    }

    /// Item `index` removed from the list or map at `path` in a cell.
    pub fn remove_item(
        &self,
        row: usize,
        column: &str,
        path: &[PathPart],
        index: usize,
    ) -> Result<Self> {
        match self.container(column, path)? {
            Container::List => self.edit_cell(row, column, |json| {
                edit_list(json, path, &ListEdit::Remove(index))
            }),
            Container::Map(_) => self.edit_cell(row, column, |json| {
                edit_map(json, path, &MapEdit::Remove(index))
            }),
            Container::Fixed => Err(invalid!(FixedListShrink)),
        }
    }

    /// The key of entry `index` of the map at `path` in a cell set from
    /// text.
    pub fn set_key(
        &self,
        row: usize,
        column: &str,
        path: &[PathPart],
        index: usize,
        key: &str,
    ) -> Result<Self> {
        match self.container(column, path)? {
            Container::Map(key_type) => {
                let edit = MapEdit::SetKey {
                    index,
                    key,
                    key_type: &key_type,
                };
                self.edit_cell(row, column, |json| edit_map(json, path, &edit))
            }
            _ => Err(invalid!(NoMapAt, column = column, path = describe(path))),
        }
    }

    fn column_type(&self, column: &str) -> Result<DataType> {
        Ok(self
            .schema_ref()
            .field_with_name(column)
            .map_err(|_| invalid!(ColumnNotFound, column = column))?
            .data_type()
            .clone())
    }

    /// Pastes `values` from `row` down into `targets` (a column index and
    /// the field names down to a field, empty for the whole column), adding
    /// rows past the end.
    fn paste_into(
        &self,
        row: usize,
        targets: &[(usize, Vec<String>)],
        values: &[Vec<Option<String>>],
    ) -> Result<DataFrame> {
        let schema = self.schema();
        let rows = self.num_rows()?;
        let end = row + values.len();
        let mut frame = match end > rows {
            true => self.insert_rows(rows, end - rows)?,
            false => self.clone(),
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
                let field = schema
                    .fields()
                    .get(*c)
                    .ok_or_else(|| invalid!(NoColumnAt, column = c + 1))?;
                let name = field.name();
                let leaf = field_type(field.data_type(), path)
                    .ok_or_else(|| invalid!(FieldNotFound, at = name, field = path.join(".")))?;
                if path.is_empty() {
                    let value =
                        parse_value(value.as_deref(), leaf).map_err(|e| at_cell(r, name, e))?;
                    if value.null_count() > 0 && !field.is_nullable() {
                        return Err(invalid!(NotNullableRow, column = name, row = r + 1));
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
                let json = crate::values::set_nested(&json, &pointer, value.as_deref(), leaf)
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

    /// The list or map at `path` in `column`.
    fn container(&self, column: &str, path: &[PathPart]) -> Result<Container> {
        let column_type = self.column_type(column)?;
        match type_at(&column_type, path) {
            Some(DataType::List(_) | DataType::LargeList(_)) => Ok(Container::List),
            Some(DataType::FixedSizeList(..)) => Ok(Container::Fixed),
            Some(t @ DataType::Map(..)) => Ok(Container::Map(
                map_key_type(t).cloned().unwrap_or(DataType::Utf8),
            )),
            _ if path.is_empty() => Err(invalid!(NotListOrMapColumn, column = column)),
            _ => Err(invalid!(
                NotListOrMapAt,
                column = column,
                path = describe(path)
            )),
        }
    }

    /// The cell at `row`, `column` set to its JSON changed by `change`.
    fn edit_cell(
        &self,
        row: usize,
        column: &str,
        change: impl FnOnce(&str) -> Result<String>,
    ) -> Result<DataFrame> {
        let data_type = self.column_type(column)?;
        let current = self.value(row, column)?;
        let json = value_json(current.as_ref(), 0)?.unwrap_or_else(|| "null".into());
        let value = parse_value(Some(&change(&json)?), &data_type)?;
        self.set(row, column, value)
    }
}

/// A list or map that items are added to or removed from.
enum Container {
    List,
    /// A map, and its key type.
    Map(DataType),
    /// A fixed-size list: items can only be set.
    Fixed,
}

/// The widest line of pasted `values`; an error if there is nothing.
fn paste_width(values: &[Vec<Option<String>>]) -> Result<usize> {
    match values.iter().map(Vec::len).max().unwrap_or(0) {
        0 => Err(invalid!(NothingToPaste)),
        width => Ok(width),
    }
}

/// An error about row `row` (0-based) of `column`.
fn at_cell(row: usize, column: &str, cause: Error) -> Error {
    invalid!(RowColumn, row = row + 1, column = column; cause = cause)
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
