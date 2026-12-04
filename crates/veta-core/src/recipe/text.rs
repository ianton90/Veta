//! How settings that aren't plain values are written in a recipe: types by
//! name, columns and rows as lists, paths into nested values, values as
//! text.

use arrow::array::ArrayRef;
use arrow::buffer::BooleanBuffer;
use arrow::datatypes::DataType;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::display::{PathPart, parse_type_name, type_name};
use crate::error::Result;
use crate::ops::Columns;
use crate::plan::Rows;
use crate::values::parse_value;

/// `text` (`None`: null) as a value of `data_type`.
pub(super) fn value(text: Option<&str>, data_type: &DataType) -> Result<ArrayRef> {
    parse_value(text, data_type)
}

/// A type as its name (`int64`, `list<utf8>`).
pub(super) mod type_text {
    use super::*;

    pub(crate) fn serialize<S: Serializer>(t: &DataType, s: S) -> Result<S::Ok, S::Error> {
        type_name(t).serialize(s)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DataType, D::Error> {
        let name = String::deserialize(d)?;
        parse_type_name(&name)
            .or_else(|| name.parse().ok())
            .ok_or_else(|| serde::de::Error::custom(format!("unknown type {name:?}")))
    }
}

/// `"all"`, or a list of names, positions (from 0) or `true`/`false`.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum List {
    All(All),
    Names(Vec<String>),
    Positions(Vec<usize>),
    Mask(Vec<bool>),
    Range { from: usize, to: usize },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum All {
    All,
}

pub(super) mod columns_text {
    use super::*;

    pub(crate) fn serialize<S: Serializer>(c: &Columns, s: S) -> Result<S::Ok, S::Error> {
        match c {
            Columns::All => List::All(All::All),
            Columns::Names(v) => List::Names(v.clone()),
            Columns::Positions(v) => List::Positions(v.clone()),
            Columns::Mask(v) => List::Mask(v.clone()),
        }
        .serialize(s)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Columns, D::Error> {
        Ok(match List::deserialize(d)? {
            List::All(_) => Columns::All,
            List::Names(v) => Columns::Names(v),
            List::Positions(v) => Columns::Positions(v),
            List::Mask(v) => Columns::Mask(v),
            List::Range { from, to } => Columns::Positions((from..to).collect()),
        })
    }
}

/// Rows: `"all"`, `{"from": 0, "to": 100}` (the end left out), a list of
/// rows or of `true`/`false`.
pub(super) mod rows_text {
    use super::*;

    pub(crate) fn serialize<S: Serializer>(r: &Rows, s: S) -> Result<S::Ok, S::Error> {
        match r {
            Rows::All => List::All(All::All),
            Rows::Range(r) => List::Range {
                from: r.start,
                to: r.end,
            },
            Rows::List(v) => List::Positions(v.clone()),
            Rows::Mask(m) => List::Mask(m.iter().collect()),
        }
        .serialize(s)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Rows, D::Error> {
        Ok(match List::deserialize(d)? {
            List::All(_) => Rows::All,
            List::Range { from, to } => Rows::Range(from..to),
            // An empty list reads as names: no rows.
            List::Names(v) if v.is_empty() => Rows::List(Vec::new()),
            List::Names(_) => return Err(serde::de::Error::custom("rows are numbers")),
            List::Positions(v) => Rows::List(v),
            List::Mask(v) => Rows::Mask(BooleanBuffer::from(v)),
        })
    }
}

/// A path into a nested value: field names, `[]` for list items, `{}` for
/// map values.
pub(super) mod path_text {
    use super::*;

    pub(crate) fn serialize<S: Serializer>(path: &[PathPart], s: S) -> Result<S::Ok, S::Error> {
        let names: Vec<String> = path
            .iter()
            .map(|part| match part {
                PathPart::Field(name) => name.clone(),
                PathPart::Index(_) => "[]".into(),
                PathPart::Entry(_) => "{}".into(),
            })
            .collect();
        names.serialize(s)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PathPart>, D::Error> {
        Ok(Vec::<String>::deserialize(d)?
            .into_iter()
            .map(|name| match name.as_str() {
                "[]" => PathPart::Index(0),
                "{}" => PathPart::Entry(0),
                _ => PathPart::Field(name),
            })
            .collect())
    }
}
