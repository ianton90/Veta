//! Texts for the model's values in the app's language: step names, filter,
//! text and on-error options, value summaries, the import report and the
//! formula help. `veta-core` has no wording of its own (decision 53); the
//! app builds these from the model's data.

use std::fmt;

use crate::document::{Condition, Filter, FilterOp};
use veta_core::arrow::datatypes::Schema;
use veta_core::convert::{ImportReport, TextEncoding};
use veta_core::display::type_name;
use veta_core::recipe::{FillWith, Op};
use veta_core::values::node::{Node, NodeKind};
use veta_core::{Columns, OnError, Order, Rows, SplitBy, TextOp};

use super::{tr, tr_with};

/// A model enum shown by a translated label.
pub trait Label: Copy {
    fn label(self) -> String;
}

/// Shows a model enum by its translated label (pick lists need `Display`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Labeled<T>(pub T);

impl<T: Label> fmt::Display for Labeled<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.label())
    }
}

impl Label for FilterOp {
    fn label(self) -> String {
        tr(match self {
            Self::Equals => "ST_FILTER_OP_EQUALS",
            Self::NotEquals => "ST_FILTER_OP_NOT_EQUALS",
            Self::Less => "ST_FILTER_OP_LESS",
            Self::LessOrEqual => "ST_FILTER_OP_LESS_OR_EQUAL",
            Self::Greater => "ST_FILTER_OP_GREATER",
            Self::GreaterOrEqual => "ST_FILTER_OP_GREATER_OR_EQUAL",
            Self::Contains => "ST_FILTER_OP_CONTAINS",
            Self::NotContains => "ST_FILTER_OP_NOT_CONTAINS",
            Self::StartsWith => "ST_FILTER_OP_STARTS_WITH",
            Self::EndsWith => "ST_FILTER_OP_ENDS_WITH",
            Self::IsNull => "ST_FILTER_OP_IS_NULL",
            Self::IsNotNull => "ST_FILTER_OP_IS_NOT_NULL",
        })
    }
}

impl Label for TextOp {
    fn label(self) -> String {
        tr(match self {
            Self::Trim => "ST_TEXT_OP_TRIM",
            Self::Lower => "ST_TEXT_OP_LOWER",
            Self::Upper => "ST_TEXT_OP_UPPER",
            Self::Title => "ST_TEXT_OP_TITLE",
        })
    }
}

impl Label for OnError {
    fn label(self) -> String {
        tr(match self {
            Self::Null => "ST_ON_ERROR_NULL",
            Self::Fail => "ST_ON_ERROR_FAIL",
            Self::ErrorColumn => "ST_ON_ERROR_COLUMN",
        })
    }
}

impl Label for TextEncoding {
    fn label(self) -> String {
        tr(match self {
            Self::Utf8 => "ST_ENCODING_UTF8",
            Self::Latin1 => "ST_ENCODING_LATIN1",
            Self::Windows1252 => "ST_ENCODING_WINDOWS_1252",
            Self::Utf16Le => "ST_ENCODING_UTF16_LE",
            Self::Utf16Be => "ST_ENCODING_UTF16_BE",
        })
    }
}

/// One of two tags by count: `one` (for 1) or `many` (with `{n}`).
fn count(n: usize, one: &str, many: &str) -> String {
    match n {
        1 => tr(one),
        n => tr_with(many, &[("n", &n)]),
    }
}

/// How many columns `columns` names, as text: one by name.
fn columns_text(columns: &Columns) -> String {
    match columns {
        Columns::All => tr("ST_STEP_ALL_COLUMNS"),
        Columns::Names(names) if names.len() == 1 => {
            tr_with("ST_STEP_COLUMN_NAMED", &[("name", &names[0])])
        }
        Columns::Names(names) => count(names.len(), "ST_STEP_ONE_COLUMN", "ST_STEP_N_COLUMNS"),
        Columns::Positions(p) => count(p.len(), "ST_STEP_ONE_COLUMN", "ST_STEP_N_COLUMNS"),
        Columns::Mask(m) => count(
            m.iter().filter(|&&b| b).count(),
            "ST_STEP_ONE_COLUMN",
            "ST_STEP_N_COLUMNS",
        ),
    }
}

/// How many rows `rows` names (`None`: all of them).
fn rows_count(rows: &Rows) -> Option<usize> {
    match rows {
        Rows::All => None,
        Rows::Range(range) => Some(range.len()),
        Rows::List(list) => Some(list.len()),
        Rows::Mask(mask) => Some(mask.count_set_bits()),
    }
}

/// A step's name in the applied steps list.
pub fn step_name(step: &Op) -> String {
    let field = |column: &str, path: &[veta_core::PathPart], name: &str| {
        let path: String = path
            .iter()
            .map(|part| match part {
                veta_core::PathPart::Field(name) => format!(".{name}"),
                veta_core::PathPart::Index(_) => "[]".into(),
                veta_core::PathPart::Entry(_) => "{}".into(),
            })
            .collect();
        format!("{column}{path}.{name}")
    };
    match step {
        Op::ReadParquet { path } | Op::ReadCsv { path, .. } | Op::ReadJson { path } => tr_with(
            "ST_STEP_READ",
            &[(
                "file",
                &path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )],
        ),
        Op::Data => tr("ST_STEP_DATA"),
        Op::Set { cells } => count(cells.len(), "ST_STEP_EDIT_CELL", "ST_STEP_EDIT_CELLS"),
        Op::InsertRows { count: n, .. } => count(*n, "ST_STEP_INSERT_ROW", "ST_STEP_INSERT_ROWS"),
        Op::DropRows { rows } => match rows_count(rows) {
            Some(n) => count(n, "ST_STEP_DELETE_ROW", "ST_STEP_DELETE_ROWS"),
            None => tr("ST_STEP_DELETE_ALL_ROWS"),
        },
        Op::KeepRows { rows } => match rows_count(rows) {
            Some(n) => count(n, "ST_STEP_KEEP_ROW", "ST_STEP_KEEP_ROWS"),
            None => tr("ST_STEP_KEEP_ALL_ROWS"),
        },
        Op::InsertColumn {
            name, data_type, ..
        } => tr_with(
            "ST_STEP_ADD_COLUMN",
            &[("name", name), ("type", &type_name(data_type))],
        ),
        Op::KeepColumns { columns } => tr_with(
            "ST_STEP_KEEP_COLUMNS",
            &[("columns", &columns_text(columns))],
        ),
        Op::DropColumns { columns } => tr_with(
            "ST_STEP_REMOVE_COLUMNS",
            &[("columns", &columns_text(columns))],
        ),
        Op::Rename { names } => match names.as_slice() {
            [(from, to)] => tr_with("ST_STEP_RENAME_COLUMN", &[("from", from), ("to", to)]),
            _ => tr_with("ST_STEP_RENAME_COLUMNS", &[("n", &names.len())]),
        },
        Op::MoveColumns { columns, .. } => tr_with(
            "ST_STEP_MOVE_COLUMNS",
            &[("columns", &columns_text(columns))],
        ),
        Op::ReorderColumns { .. } => tr("ST_STEP_REORDER_COLUMNS"),
        Op::Filter { condition } => tr_with("ST_STEP_FILTER_KEPT", &[("conditions", condition)]),
        Op::Sort { keys, nulls_first } => {
            let keys: Vec<String> = keys
                .iter()
                .map(|(column, order)| {
                    let tag = match order {
                        Order::Asc => "ST_STEP_SORT_ASCENDING",
                        Order::Desc => "ST_STEP_SORT_DESCENDING",
                    };
                    tr_with(tag, &[("column", column)])
                })
                .collect();
            let then = format!(", {} ", tr("ST_STEP_SORT_THEN"));
            let tag = match nulls_first {
                true => "ST_STEP_SORT_NULLS_FIRST",
                false => "ST_STEP_SORT",
            };
            tr_with(tag, &[("keys", &keys.join(&then))])
        }
        Op::Reverse => tr("ST_STEP_REVERSE"),
        Op::Sample { fraction, .. } => tr_with(
            "ST_STEP_SAMPLE",
            &[(
                "percent",
                &format!("{}", (fraction * 1000.0).round() / 10.0),
            )],
        ),
        Op::Cast { column, to, .. } => tr_with(
            "ST_STEP_CAST",
            &[("column", column), ("type", &type_name(to))],
        ),
        Op::Replace {
            column, find, with, ..
        } => {
            let find = match find {
                Some(f) => format!("{f:?}"),
                None => tr("ST_STEP_REPLACE_NULLS"),
            };
            let with = match with {
                Some(w) => format!("{w:?}"),
                None => "null".into(),
            };
            tr_with(
                "ST_STEP_REPLACE",
                &[("find", &find), ("with", &with), ("column", column)],
            )
        }
        Op::FormatText { columns, op } => {
            let (one, many) = match op {
                TextOp::Trim => ("ST_STEP_TRIM_ONE", "ST_STEP_TRIM_MANY"),
                TextOp::Lower => ("ST_STEP_LOWER_ONE", "ST_STEP_LOWER_MANY"),
                TextOp::Upper => ("ST_STEP_UPPER_ONE", "ST_STEP_UPPER_MANY"),
                TextOp::Title => ("ST_STEP_TITLE_ONE", "ST_STEP_TITLE_MANY"),
            };
            match columns.as_slice() {
                [column] => tr_with(one, &[("column", column)]),
                _ => tr_with(many, &[("n", &columns.len())]),
            }
        }
        Op::FillNull { column, with } => match with {
            FillWith::Down => tr_with("ST_STEP_FILL_DOWN_ONE", &[("column", column)]),
            FillWith::Up => tr_with("ST_STEP_FILL_UP_ONE", &[("column", column)]),
            FillWith::Value(value) => tr_with(
                "ST_STEP_FILL_VALUE",
                &[
                    ("column", column),
                    ("value", &value.clone().unwrap_or_else(|| "null".into())),
                ],
            ),
        },
        Op::Split { column, by, keep } => {
            let split = match by {
                SplitBy::Delimiter { delimiter, parts } => tr_with(
                    "ST_STEP_SPLIT_DELIMITER",
                    &[
                        ("column", column),
                        ("delimiter", &format!("{delimiter:?}")),
                        ("n", parts),
                    ],
                ),
                SplitBy::Positions(positions) => {
                    let list: Vec<String> = positions.iter().map(ToString::to_string).collect();
                    tr_with(
                        "ST_STEP_SPLIT_POSITIONS",
                        &[("column", column), ("positions", &list.join(", "))],
                    )
                }
            };
            match keep {
                Some(part) => tr_with("ST_STEP_SPLIT_KEEP", &[("split", &split), ("part", part)]),
                None => split,
            }
        }
        Op::MergeColumns { columns, name, .. } => tr_with(
            "ST_STEP_MERGE",
            &[("columns", &columns.join(", ")), ("name", name)],
        ),
        Op::ApplyFormula { name, formula, .. } => tr_with(
            "ST_STEP_CUSTOM_COLUMN",
            &[("name", name), ("formula", formula)],
        ),
        Op::CombineColumns { columns, name } => tr_with(
            "ST_STEP_COMBINE",
            &[("columns", &columns.join(", ")), ("name", name)],
        ),
        Op::Unnest { column } => tr_with("ST_STEP_EXPAND_STRUCT", &[("column", column)]),
        Op::UnnestAll { column } => tr_with("ST_STEP_EXPAND_ALL", &[("column", column)]),
        Op::Explode { column } => tr_with("ST_STEP_EXPLODE_LIST", &[("column", column)]),
        Op::AddField {
            column,
            path,
            name,
            data_type,
        } => tr_with(
            "ST_STEP_ADD_FIELD",
            &[
                ("field", &field(column, path, name)),
                ("type", &type_name(data_type)),
            ],
        ),
        Op::RemoveField { column, path, name } => tr_with(
            "ST_STEP_REMOVE_FIELD",
            &[("field", &field(column, path, name))],
        ),
        Op::Shift { column, rows } => tr_with("ST_STEP_SHIFT", &[("column", column), ("n", rows)]),
        Op::ShiftAll { rows } => tr_with("ST_STEP_SHIFT_ALL", &[("n", rows)]),
        Op::DropNulls { columns } => {
            tr_with("ST_STEP_DROP_NULLS", &[("columns", &columns_text(columns))])
        }
        Op::Unique { columns, .. } => {
            tr_with("ST_STEP_UNIQUE", &[("columns", &columns_text(columns))])
        }
        Op::Buffer => tr("ST_STEP_BUFFER"),
        Op::Implode { keys, columns } => {
            let what = match columns.as_slice() {
                [one] => one.clone(),
                _ => count(columns.len(), "ST_STEP_ONE_COLUMN", "ST_STEP_N_COLUMNS"),
            };
            match keys.as_slice() {
                [] => tr_with("ST_STEP_COLLECT", &[("what", &what)]),
                _ => tr_with(
                    "ST_STEP_COLLECT_BY",
                    &[("what", &what), ("keys", &keys.join(", "))],
                ),
            }
        }
        Op::SetMetadata { .. } => tr("ST_STEP_METADATA"),
        Op::SetWriterSettings { .. } => tr("ST_STEP_WRITER_SETTINGS"),
    }
}

/// A filter's conditions, joined by "and" or "or".
pub(crate) fn conditions(filter: &Filter) -> String {
    let parts: Vec<String> = filter.conditions.iter().map(condition).collect();
    let join = tr(if filter.match_all {
        "ST_STEP_AND"
    } else {
        "ST_STEP_OR"
    });
    parts.join(&format!(" {join} "))
}

fn condition(c: &Condition) -> String {
    let op = c.op.label();
    match c.op.needs_value() {
        true => format!("{} {op} {:?}", c.column, c.value),
        false => format!("{} {op}", c.column),
    }
}

/// A filter step's name: its conditions when the filter dialog wrote it,
/// else its formula.
pub(crate) fn filter_name(condition: &str, schema: &Schema) -> String {
    match Filter::from_formula(condition, schema) {
        Some(filter) => {
            let tag = match filter.exclude {
                true => "ST_STEP_FILTER_REMOVED",
                false => "ST_STEP_FILTER_KEPT",
            };
            tr_with(tag, &[("conditions", &conditions(&filter))])
        }
        None => tr_with("ST_STEP_FILTER_KEPT", &[("conditions", &condition)]),
    }
}

/// A value as one line: lists and maps by their size (`[2 items]`), other
/// values as their text; `None` for null.
pub fn summary(node: &Node) -> Option<String> {
    if node.is_null() {
        return None;
    }
    Some(match (node.kind(), node.len()) {
        (NodeKind::List, 0) => "[]".into(),
        (NodeKind::List, 1) => tr("ST_VALUE_ONE_ITEM"),
        (NodeKind::List, n) => tr_with("ST_VALUE_ITEMS", &[("n", &n)]),
        (NodeKind::Map, 0) => "{}".into(),
        (NodeKind::Map, 1) => tr("ST_VALUE_ONE_ENTRY"),
        (NodeKind::Map, n) => tr_with("ST_VALUE_ENTRIES", &[("n", &n)]),
        _ => return node.text(),
    })
}

/// What an import couldn't fit, if anything.
pub fn import_report(report: &ImportReport) -> Option<String> {
    if report.failures.is_empty() {
        return None;
    }
    let total: u64 = report.failures.iter().map(|(_, n)| n).sum();
    let columns: Vec<String> = report
        .failures
        .iter()
        .map(|(c, n)| format!("{c} ({n})"))
        .collect();
    let tag = match report.on_error {
        Some(OnError::ErrorColumn) => "ST_IMPORT_REPORT_ERROR_COLUMNS",
        _ => "ST_IMPORT_REPORT_NULL",
    };
    Some(tr_with(
        tag,
        &[("n", &total), ("columns", &columns.join(", "))],
    ))
}

/// How formulas are written: columns and operators (the functions are in
/// the library beside).
pub fn formula_help() -> String {
    tr("ST_FORMULA_HELP")
}
