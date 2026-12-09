//! Each step as an [`Op`]: what a front end shows in its step list and a
//! recipe saves, one kind per [`DataFrame`] method, with the method's
//! settings. Formulas and filters are formula text (decision 95), types
//! their names (`int64`, `timestamp[us]`), values text read back with the
//! column's type.

use std::path::PathBuf;

use arrow::array::{Array, ArrayRef};
use arrow::datatypes::DataType;
use serde::{Deserialize, Serialize};

use super::text::{self, columns_text, path_text, rows_text, type_text};
use crate::display::PathPart;
use crate::error::{Result, invalid};
use crate::expr::{Invalid, parse};
use crate::files::convert::CsvOptions;
use crate::frame::{DataFrame, Fill, Order, ReplaceOptions};
use crate::model::{FileMetadata, WriterSettings};
use crate::ops::{Columns, Keep};
use crate::plan::Rows;
use crate::transforms::cast::CastOptions;
use crate::transforms::split::SplitBy;
use crate::transforms::text::TextOp;

/// One step: the [`DataFrame`] method that adds it and its settings.
/// Written as `{"method": {settings}}` (or `"method"` with none).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    // Sources: what a recipe is applied to, so not in recipes.
    #[serde(skip)]
    ReadParquet {
        path: PathBuf,
    },
    #[serde(skip)]
    ReadCsv {
        path: PathBuf,
        options: CsvOptions,
    },
    #[serde(skip)]
    ReadJson {
        path: PathBuf,
    },
    /// Data given in memory ([`DataFrame::from_batches`]).
    #[serde(skip)]
    Data,

    // Columns.
    KeepColumns {
        #[serde(with = "columns_text")]
        columns: Columns,
    },
    DropColumns {
        #[serde(with = "columns_text")]
        columns: Columns,
    },
    /// Pairs `[from, to]`.
    Rename {
        names: Vec<(String, String)>,
    },
    MoveColumns {
        #[serde(with = "columns_text")]
        columns: Columns,
        at: usize,
    },
    ReorderColumns {
        #[serde(with = "columns_text")]
        columns: Columns,
    },
    InsertColumn {
        name: String,
        #[serde(rename = "type", with = "type_text")]
        data_type: DataType,
        at: usize,
    },
    ApplyFormula {
        name: String,
        formula: String,
        #[serde(default)]
        invalid: Invalid,
    },
    Cast {
        column: String,
        #[serde(rename = "type", with = "type_text")]
        to: DataType,
        #[serde(default)]
        options: CastOptions,
    },
    FillNull {
        column: String,
        with: FillWith,
    },
    Replace {
        column: String,
        /// `None`: nulls.
        #[serde(default)]
        find: Option<String>,
        /// `None`: null.
        #[serde(default)]
        with: Option<String>,
        #[serde(default)]
        whole_cell: bool,
        #[serde(default = "yes")]
        case_sensitive: bool,
    },
    FormatText {
        columns: Vec<String>,
        op: TextOp,
    },
    Split {
        column: String,
        by: SplitBy,
        /// Only this part (from 1).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keep: Option<usize>,
    },
    MergeColumns {
        columns: Vec<String>,
        separator: String,
        name: String,
    },
    /// The columns become the fields of struct column `name`.
    CombineColumns {
        columns: Vec<String>,
        name: String,
    },
    Unnest {
        column: String,
    },
    UnnestAll {
        column: String,
    },
    Explode {
        column: String,
    },
    AddField {
        column: String,
        /// Field names, `[]` for list items and `{}` for map values, from
        /// the column down to the struct.
        #[serde(default, skip_serializing_if = "Vec::is_empty", with = "path_text")]
        path: Vec<PathPart>,
        name: String,
        #[serde(rename = "type", with = "type_text")]
        data_type: DataType,
    },
    RemoveField {
        column: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty", with = "path_text")]
        path: Vec<PathPart>,
        name: String,
    },
    Shift {
        column: String,
        rows: i64,
    },
    ShiftAll {
        rows: i64,
    },

    // Rows.
    Filter {
        condition: String,
    },
    /// Pairs `[column, "asc" or "desc"]`.
    Sort {
        keys: Vec<(String, Order)>,
        #[serde(default)]
        nulls_first: bool,
    },
    Reverse,
    Sample {
        fraction: f64,
        seed: u64,
    },
    InsertRows {
        at: usize,
        count: usize,
    },
    KeepRows {
        #[serde(with = "rows_text")]
        rows: Rows,
    },
    DropRows {
        #[serde(with = "rows_text")]
        rows: Rows,
    },
    DropNulls {
        #[serde(with = "columns_text")]
        columns: Columns,
    },
    Unique {
        #[serde(with = "columns_text")]
        columns: Columns,
        keep: Keep,
    },
    Buffer,
    Implode {
        keys: Vec<String>,
        columns: Vec<String>,
    },
    /// Cell edits ([`DataFrame::set`]), in the order made.
    Set {
        cells: Vec<Cell>,
    },

    // Files.
    SetMetadata {
        metadata: FileMetadata,
    },
    SetWriterSettings {
        settings: WriterSettings,
    },
}

/// What [`Op::FillNull`] fills with: `{"value": "0"}`, `"down"` or `"up"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillWith {
    /// The value as text (`None`: null).
    Value(Option<String>),
    Down,
    Up,
}

/// One cell edit; the value as text (`None`: null).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cell {
    pub row: usize,
    pub column: String,
    #[serde(default)]
    pub value: Option<String>,
}

fn yes() -> bool {
    true
}

impl Op {
    /// Whether it reads data and replaces what came before.
    pub fn is_source(&self) -> bool {
        matches!(
            self,
            Op::ReadParquet { .. } | Op::ReadCsv { .. } | Op::ReadJson { .. } | Op::Data
        )
    }

    /// `df` with this step added, through its method.
    pub fn apply(&self, df: &DataFrame) -> Result<DataFrame> {
        let schema = df.schema();
        let type_of = |column: &str| -> Result<DataType> {
            let field = schema
                .field_with_name(column)
                .map_err(|_| invalid!(ColumnNotFound, column = column))?;
            Ok(field.data_type().clone())
        };
        match self {
            Op::ReadParquet { path } => df.read_parquet(path, df.is_lazy()),
            Op::ReadCsv { path, options } => df.read_csv(path, options.clone()),
            Op::ReadJson { path } => df.read_json(path),
            Op::Data => Err(invalid!(DataNotSaved)),
            Op::KeepColumns { columns } => df.keep_columns(columns.clone()),
            Op::DropColumns { columns } => df.drop_columns(columns.clone()),
            Op::Rename { names } => df.rename(names.clone()),
            Op::MoveColumns { columns, at } => df.move_columns(columns.clone(), *at),
            Op::ReorderColumns { columns } => df.reorder_columns(columns.clone()),
            Op::InsertColumn {
                name,
                data_type,
                at,
            } => df.insert_column(name, data_type.clone(), *at),
            Op::ApplyFormula {
                name,
                formula,
                invalid,
            } => df.apply_formula(name, parse(formula, &schema)?, *invalid),
            Op::Cast {
                column,
                to,
                options,
            } => df.cast(column, to.clone(), options.clone()),
            Op::FillNull { column, with } => df.fill_null(
                column,
                match with {
                    FillWith::Value(value) => {
                        Fill::Value(text::value(value.as_deref(), &type_of(column)?)?)
                    }
                    FillWith::Down => Fill::Down,
                    FillWith::Up => Fill::Up,
                },
            ),
            Op::Replace {
                column,
                find,
                with,
                whole_cell,
                case_sensitive,
            } => df.replace(
                column,
                find.clone(),
                with.clone(),
                ReplaceOptions {
                    whole_cell: *whole_cell,
                    case_sensitive: *case_sensitive,
                },
            ),
            Op::FormatText { columns, op } => df.format_text(columns.clone(), *op),
            Op::Split {
                column,
                by,
                keep: None,
            } => df.split(column, by.clone()),
            Op::Split {
                column,
                by,
                keep: Some(part),
            } => df.split_part(column, by.clone(), *part),
            Op::MergeColumns {
                columns,
                separator,
                name,
            } => df.merge_columns(columns.clone(), separator, name),
            Op::CombineColumns { columns, name } => df.combine_columns(columns.clone(), name),
            Op::Unnest { column } => df.unnest(column),
            Op::UnnestAll { column } => df.unnest_all(column),
            Op::Explode { column } => df.explode(column),
            Op::AddField {
                column,
                path,
                name,
                data_type,
            } => df.add_field(column, path, name, data_type.clone()),
            Op::RemoveField { column, path, name } => df.remove_field(column, path, name),
            Op::Shift { column, rows } => df.shift(column, *rows),
            Op::ShiftAll { rows } => df.shift_all(*rows),
            Op::Filter { condition } => df.filter(parse(condition, &schema)?),
            Op::Sort { keys, nulls_first } => df.sort(keys.clone(), *nulls_first),
            Op::Reverse => df.reverse(),
            Op::Sample { fraction, seed } => df.sample(*fraction, *seed),
            Op::InsertRows { at, count } => df.insert_rows(*at, *count),
            Op::KeepRows { rows } => df.keep_rows(rows.clone()),
            Op::DropRows { rows } => df.drop_rows(rows.clone()),
            Op::DropNulls { columns } => df.drop_nulls(columns.clone()),
            Op::Unique { columns, keep } => df.unique(columns.clone(), *keep),
            Op::Buffer => df.buffer(),
            Op::Implode { keys, columns } => df.implode(keys.clone(), columns.clone()),
            Op::Set { cells } => {
                let mut df = df.clone();
                for cell in cells {
                    let value = text::value(cell.value.as_deref(), &type_of(&cell.column)?)?;
                    df = df.set(cell.row, cell.column.as_str(), value)?;
                }
                Ok(df)
            }
            Op::SetMetadata { metadata } => df.set_metadata(metadata.clone()),
            Op::SetWriterSettings { settings } => df.set_writer_settings(settings.clone()),
        }
    }
}

/// `value` (one value) as text; `None` for null.
pub(crate) fn value_text(value: &ArrayRef) -> Result<Option<String>> {
    match value.is_null(0) {
        true => Ok(None),
        false => Ok(Some(arrow::util::display::array_value_to_string(value, 0)?)),
    }
}
