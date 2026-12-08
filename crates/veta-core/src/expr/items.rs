//! An expression on each item of a list (#211): `list::map(x,
//! element() * 2)` gives each item's result, `list::filter(x,
//! element().greater(0))` keeps the items where the condition is true.
//!
//! Inside, `element()` is the item; other columns are the row's value,
//! the same for each of its items. Whole-column operations (totals,
//! ranks) can't be used on items. Errors, `row()` and random draws
//! inside name or follow the row the list is in.

use std::sync::Arc;

use arrow::array::{Array, ArrayRef, ListArray, RecordBatch, RecordBatchOptions, UInt32Array};
use arrow::buffer::OffsetBuffer;
use arrow::compute::take;
use arrow::datatypes::{DataType, Field, Schema};

use super::list::{lists, needs_list, range, rebuild};
use super::types::{booleans, nulls_false};
use super::{Eval, Expr, Function, Kind, Prepared, col};
use crate::display::type_name;
use crate::error::{Result, invalid};

/// The name `element()` reads, which no column can have (names can't be
/// empty).
pub(super) const ELEMENT: &str = "";

/// The item, inside [`map`] and [`filter`].
pub fn element() -> Expr {
    col(ELEMENT)
}

/// `body` for each item: a list of the results (a null list stays null).
pub fn map(x: impl Into<Expr>, body: impl Into<Expr>) -> Expr {
    each(x.into(), body.into(), false)
}

/// The items where `condition` is true (null counts as false).
pub fn filter(x: impl Into<Expr>, condition: impl Into<Expr>) -> Expr {
    each(x.into(), condition.into(), true)
}

fn each(x: Expr, body: Expr, filter: bool) -> Expr {
    let outer: Vec<String> = body
        .columns()
        .into_iter()
        .filter(|c| c != ELEMENT)
        .collect();
    let mut args = vec![x];
    args.extend(outer.iter().map(col));
    Expr::call(
        Each {
            body,
            outer,
            filter,
        },
        args,
    )
}

#[derive(Debug)]
struct Each {
    body: Expr,
    /// The other columns the body reads, the call's arguments after the
    /// list.
    outer: Vec<String>,
    filter: bool,
}

impl Each {
    /// The schema the body is evaluated over: the item, then the other
    /// columns.
    fn schema(&self, item: &DataType, outer: &[DataType]) -> Schema {
        let mut fields = vec![Field::new(ELEMENT, item.clone(), true)];
        fields.extend(
            self.outer
                .iter()
                .zip(outer)
                .map(|(name, t)| Field::new(name, t.clone(), true)),
        );
        Schema::new(fields)
    }
}

/// A key for item `place` of the value keyed `key` (SplitMix64's
/// finaliser over both).
fn mix(key: u64, place: u64) -> u64 {
    let mut z = key
        .rotate_left(32)
        .wrapping_add(place)
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The first whole-column operation in `expr`.
fn whole_column(expr: &Expr) -> Option<String> {
    match &expr.0 {
        Kind::Call(function, _) if function.whole_column() => Some(function.name().to_owned()),
        Kind::Call(_, args) => args.iter().find_map(whole_column),
        Kind::Formula(_, expr) => whole_column(expr),
        Kind::Column(_) | Kind::Value(_) => None,
    }
}

impl Function for Each {
    fn formula(&self, args: &[String]) -> Option<String> {
        let body = self.body.to_formula()?;
        Some(super::formula::call(self.name(), &[args[0].clone(), body]))
    }

    fn name(&self) -> &str {
        match self.filter {
            true => "filter",
            false => "map",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        let item = needs_list(self.name(), &args[0])?;
        if let Some(function) = whole_column(&self.body) {
            return Err(invalid!(FormulaWholeColumnOnItems, function = function));
        }
        let t = self
            .body
            .data_type(&self.schema(item.data_type(), &args[1..]))?;
        if !self.filter {
            return Ok(DataType::List(Arc::new(Field::new("item", t, true))));
        }
        if !matches!(t, DataType::Boolean | DataType::Null) {
            return Err(invalid!(
                FormulaNeedsBool,
                what = "filter",
                data_type = type_name(&t)
            ));
        }
        Ok(DataType::List(item))
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let types: Vec<DataType> = args.iter().map(|a| a.data_type().clone()).collect();
        let t = self.data_type(&types)?;
        if args[0].data_type() == &DataType::Null {
            return Ok(arrow::array::new_null_array(&t, at.rows));
        }
        let list = lists(&args[0])?;
        let item = needs_list("list", list.data_type())?;
        // Each item of a list that isn't null, with its value's position
        // and its owner in the step's input (for errors, `row()` and
        // random draws).
        let (mut rows, mut positions, mut owners) = (Vec::new(), Vec::new(), Vec::new());
        for i in (0..at.rows).filter(|&i| list.is_valid(i)) {
            for (place, j) in range(&list, i).enumerate() {
                rows.push(i as u32);
                positions.push(j as u32);
                owners.push((at.row(i), mix(at.key(i), place as u64)));
            }
        }
        let items = take(list.values(), &UInt32Array::from(positions), None)?;
        let rows = UInt32Array::from(rows);
        let mut columns = vec![items.clone()];
        for outer in &args[1..] {
            columns.push(take(outer, &rows, None)?);
        }
        let schema = self.schema(item.data_type(), &types[1..]);
        let options = RecordBatchOptions::new().with_row_count(Some(items.len()));
        let batch = RecordBatch::try_new_with_options(Arc::new(schema), columns, &options)?;
        let result = self.body.eval_at(&Eval {
            batch: &batch,
            rows: batch.num_rows(),
            first_row: 0,
            invalid: at.invalid,
            prepared: &Prepared::default(),
            items: Some(&owners),
        })?;
        let lengths = (0..at.rows).map(|i| match list.is_valid(i) {
            true => range(&list, i).len(),
            false => 0,
        });
        if !self.filter {
            let DataType::List(field) = t else {
                return Err(invalid!(ComputeFirst));
            };
            let offsets = OffsetBuffer::<i32>::from_lengths(lengths);
            let list = ListArray::try_new(field, offsets, result, list.nulls().cloned())?;
            return Ok(Arc::new(list));
        }
        let keep = nulls_false(booleans(&result)?);
        let mut at_item = 0;
        let kept = lengths
            .enumerate()
            .map(|(i, n)| {
                let kept = (at_item..at_item + n).filter(|&k| keep.value(k)).collect();
                at_item += n;
                list.is_valid(i).then_some(kept)
            })
            .collect();
        rebuild(item, &items, kept)
    }
}
