//! An [`Expr`] as formula text: columns in brackets, values as written,
//! operations as their functions say ([`Function::formula`]).

use arrow::array::{Array, AsArray};
use arrow::datatypes::DataType;

use super::super::types::text_of;
use super::{Expr, Kind};

/// `expr` as text; `top` leaves out the brackets around an operator.
pub(super) fn print(expr: &Expr, top: bool) -> Option<String> {
    match &expr.0 {
        Kind::Formula(text, _) => Some(match top {
            true => text.to_string(),
            false => format!("({text})"),
        }),
        Kind::Column(name) if name.is_empty() => Some("element()".into()),
        Kind::Column(name) => Some(column(name)),
        Kind::Value(value) => value_text(value),
        Kind::Call(function, args) => {
            let args = args
                .iter()
                .map(|a| print(a, false))
                .collect::<Option<Vec<_>>>()?;
            let text = function.formula(&args)?;
            let infix = text.starts_with('(') && text.ends_with(')');
            Some(match (top, infix) {
                (true, true) => text[1..text.len() - 1].to_owned(),
                _ => text,
            })
        }
    }
}

/// A column: bare when the name reads as one, else in brackets.
fn column(name: &str) -> String {
    let bare = name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !["and", "or", "not", "true", "false", "null"]
            .iter()
            .any(|k| k.eq_ignore_ascii_case(name));
    match bare {
        true => name.to_owned(),
        false => super::column_ref(name),
    }
}

/// One value as a formula writes it.
fn value_text(value: &dyn Array) -> Option<String> {
    if value.is_null(0) || *value.data_type() == DataType::Null {
        return Some("NULL".into());
    }
    Some(match value.data_type() {
        DataType::Boolean => match value.as_boolean().value(0) {
            true => "TRUE".into(),
            false => "FALSE".into(),
        },
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => {
            format!("\"{}\"", text_of(value, 0).replace('"', "\"\""))
        }
        DataType::Float64 | DataType::Float32 => {
            let f = arrow::compute::cast(&value.slice(0, 1), &DataType::Float64)
                .ok()?
                .as_primitive::<arrow::datatypes::Float64Type>()
                .value(0);
            if !f.is_finite() {
                return None;
            }
            let text = format!("{f:?}");
            match f < 0.0 {
                true => format!("({text})"),
                false => text,
            }
        }
        t if t.is_integer() => {
            let text = text_of(value, 0);
            match text.starts_with('-') {
                true => format!("({text})"),
                false => text,
            }
        }
        _ => return None,
    })
}

/// Text as a formula writes it, in quotes.
pub(crate) fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// `TRUE` or `FALSE`.
pub(crate) fn boolean(b: bool) -> String {
    match b {
        true => "TRUE".into(),
        false => "FALSE".into(),
    }
}

/// A number as a formula writes it.
pub(crate) fn number(n: impl std::fmt::Display) -> String {
    let text = n.to_string();
    match text.starts_with('-') {
        true => format!("({text})"),
        false => text,
    }
}

/// `name(args)`.
pub(crate) fn call(name: &str, args: &[String]) -> String {
    format!("{name}({})", args.join(", "))
}

/// `(a op b)`.
pub(crate) fn infix(op: &str, args: &[String]) -> String {
    format!("({} {op} {})", args[0], args[1])
}
