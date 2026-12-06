//! Which types go together in expressions, and converting values to them.
//!
//! Whole numbers of any width compute as `Int64`, decimals (floats and
//! fixed decimals) as `Float64`, text as `Utf8`. Null fits any type.

use std::collections::HashMap;

use arrow::array::{
    Array, ArrayRef, AsArray, BooleanArray, Float64Array, Int64Array, new_null_array,
};
use arrow::compute::{cast, prep_null_mask_filter};
use arrow::datatypes::DataType;
use arrow::util::display::{ArrayFormatter, FormatOptions};

use crate::display::type_name;
use crate::error::{Error, Result, invalid};
use crate::values::is_text;

pub(super) fn is_whole(t: &DataType) -> bool {
    t.is_integer()
}

pub(super) fn is_decimal(t: &DataType) -> bool {
    t.is_floating() || matches!(t, DataType::Decimal128(..) | DataType::Decimal256(..))
}

/// A number, or null.
pub(super) fn is_number(t: &DataType) -> bool {
    is_whole(t) || is_decimal(t) || *t == DataType::Null
}

/// A boolean, or null.
pub(super) fn is_bool(t: &DataType) -> bool {
    matches!(t, DataType::Boolean | DataType::Null)
}

/// What two numbers compute as: `Int64` if both are whole (or null),
/// `Float64` otherwise.
pub(super) fn number_type(a: &DataType, b: &DataType) -> DataType {
    match is_decimal(a) || is_decimal(b) {
        true => DataType::Float64,
        false => DataType::Int64,
    }
}

/// The type two values are compared or chosen between as, if any: numbers
/// as [`number_type`], text as `Utf8`, a date with a time as the time;
/// otherwise only the same type.
pub(super) fn common(a: &DataType, b: &DataType) -> Option<DataType> {
    use DataType::*;
    Some(match (a, b) {
        (Null, t) | (t, Null) => t.clone(),
        (a, b) if is_number(a) && is_number(b) => number_type(a, b),
        (a, b) if is_text(a) && is_text(b) => Utf8,
        (Date32 | Date64, t @ Timestamp(..)) | (t @ Timestamp(..), Date32 | Date64) => t.clone(),
        (a, b) if a == b => a.clone(),
        _ => return None,
    })
}

/// The type `a` and `b` are compared as: their common type, or a date,
/// time or true/false type when the other is text, read as that type
/// (`[day] = "2024-01-31"`); a struct, list or map with text reads the
/// text as JSON (`[point] = "{\"x\": 1}"`).
pub(super) fn compared(a: &DataType, b: &DataType) -> Option<DataType> {
    common(a, b).or_else(|| match (a, b) {
        (t, u) | (u, t)
            if is_text(u) && (t.is_temporal() || t.is_nested() || *t == DataType::Boolean) =>
        {
            Some(t.clone())
        }
        _ => None,
    })
}

/// The type values of type `t` compute as.
pub(super) fn computed(t: &DataType) -> DataType {
    match t {
        t if is_whole(t) => DataType::Int64,
        t if is_decimal(t) => DataType::Float64,
        t if is_text(t) => DataType::Utf8,
        t => t.clone(),
    }
}

/// `array` as type `t` (values that don't convert become null). Text
/// becomes a struct, list or map read as JSON.
pub(super) fn to(array: &ArrayRef, t: &DataType) -> Result<ArrayRef> {
    match array.data_type() == t {
        true => Ok(array.clone()),
        false if t.is_nested() && is_text(array.data_type()) => from_json(array, t),
        false => Ok(cast(array, t)?),
    }
}

/// Text read as JSON values of type `t`, each different text once.
fn from_json(array: &ArrayRef, t: &DataType) -> Result<ArrayRef> {
    let text = cast(array, &DataType::Utf8)?;
    let text = text.as_string::<i32>();
    let mut seen: HashMap<&str, usize> = HashMap::new();
    // Slot 0 is null: text that is null or isn't a value of `t`.
    let mut values = vec![new_null_array(t, 1)];
    let mut slots = Vec::with_capacity(text.len());
    for value in text.iter() {
        let slot = match value {
            None => 0,
            Some(v) => {
                *seen
                    .entry(v)
                    .or_insert_with(|| match crate::values::parse_value(Some(v), t) {
                        Ok(parsed) => {
                            values.push(parsed);
                            values.len() - 1
                        }
                        Err(_) => 0,
                    })
            }
        };
        slots.push((slot, 0));
    }
    let values: Vec<&dyn Array> = values.iter().map(|v| v.as_ref()).collect();
    Ok(arrow::compute::interleave(&values, &slots)?)
}

pub(super) fn whole(array: &ArrayRef) -> Result<Int64Array> {
    Ok(to(array, &DataType::Int64)?
        .as_any()
        .downcast_ref::<Int64Array>()
        .ok_or_else(|| invalid!(ExpectedWholeNumber))?
        .clone())
}

pub(super) fn decimals(array: &ArrayRef) -> Result<Float64Array> {
    Ok(to(array, &DataType::Float64)?
        .as_any()
        .downcast_ref::<Float64Array>()
        .ok_or_else(|| invalid!(ExpectedNumber))?
        .clone())
}

pub(crate) fn booleans(array: &ArrayRef) -> Result<BooleanArray> {
    Ok(to(array, &DataType::Boolean)?
        .as_any()
        .downcast_ref::<BooleanArray>()
        .ok_or_else(|| invalid!(ExpectedBool))?
        .clone())
}

/// `mask` with nulls as false.
pub(crate) fn nulls_false(mask: BooleanArray) -> BooleanArray {
    match mask.null_count() {
        0 => mask,
        _ => prep_null_mask_filter(&mask),
    }
}

/// Row `i` of `array` as text.
pub(super) fn text_of(array: &dyn Array, i: usize) -> String {
    ArrayFormatter::try_new(array, &FormatOptions::default())
        .map(|f| f.value(i).to_string())
        .unwrap_or_default()
}

/// `function` needs a number; it got `t`.
pub(super) fn needs_number(function: &str, t: &DataType) -> Error {
    invalid!(
        FormulaNeedsNumber,
        what = function,
        data_type = type_name(t)
    )
}

/// `function` needs true/false; it got `t`.
/// An error unless `t` is text (or null).
pub(super) fn needs_text_or_null(function: &str, t: &DataType) -> Result<()> {
    match is_text(t) || *t == DataType::Null {
        true => Ok(()),
        false => Err(invalid!(
            FormulaNeedsText,
            what = function,
            data_type = type_name(t)
        )),
    }
}

pub(super) fn needs_bool(function: &str, t: &DataType) -> Error {
    invalid!(FormulaNeedsBool, what = function, data_type = type_name(t))
}

/// `a` and `b` can't be compared.
pub(super) fn cant_compare(a: &DataType, b: &DataType) -> Error {
    invalid!(FormulaCantCompare, a = type_name(a), b = type_name(b))
}
