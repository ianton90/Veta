//! List functions (decision 87): length, items, pieces, search, order,
//! building and joining. Statistics of a list's items are the `stats`
//! across-values functions (`stats::mean(col("scores"))`).
//!
//! ```no_run
//! # use veta_core::expr::{col, list};
//! # use veta_core::Order;
//! let tags = list::len(col("tags"));
//! let urgent = list::contains(col("tags"), "urgent");
//! let top = list::first(list::sort(col("scores"), Order::Desc));
//! let words = list::split(col("sentence"), " ");
//! ```
//!
//! Positions count from 0; a negative one counts from the end. A null
//! list gives null.

use std::collections::HashSet;
use std::sync::Arc;

use arrow::array::{
    Array, ArrayRef, AsArray, BooleanArray, Int64Array, ListArray, StringArray, UInt64Array,
    new_null_array,
};
use arrow::buffer::{NullBuffer, OffsetBuffer};
use arrow::compute::{SortOptions, cast, concat as concat_arrays, take};
use arrow::datatypes::{DataType, Field, FieldRef};
use arrow::row::{RowConverter, Rows, SortField};

pub use super::items::{element, filter, map};
use super::types::{cant_compare, common, needs_text_or_null, to, whole};
use super::{Eval, Expr, Function};
use crate::Order;
use crate::display::type_name;
use crate::error::{Result, invalid};

/// The item field of list type `t`; `None` if it isn't a list. Null (a
/// value with no type) is a list of nulls.
fn item_field(t: &DataType) -> Option<FieldRef> {
    match t {
        DataType::List(f) | DataType::LargeList(f) | DataType::FixedSizeList(f, _) => {
            Some(f.clone())
        }
        DataType::Null => Some(Arc::new(Field::new("item", DataType::Null, true))),
        _ => None,
    }
}

/// The item field of list type `t`, or an error naming `function`.
pub(super) fn needs_list(function: &str, t: &DataType) -> Result<FieldRef> {
    item_field(t)
        .ok_or_else(|| invalid!(FormulaNeedsList, what = function, data_type = type_name(t)))
}

fn list_type(item: FieldRef) -> DataType {
    DataType::List(item)
}

/// `array` as a list with 32-bit offsets.
pub(super) fn lists(array: &ArrayRef) -> Result<ListArray> {
    let item = needs_list("list", array.data_type())?;
    Ok(to(array, &list_type(item))?.as_list::<i32>().clone())
}

/// Where row `i`'s items are in `list.values()`.
pub(super) fn range(list: &ListArray, i: usize) -> std::ops::Range<usize> {
    let offsets = list.value_offsets();
    offsets[i] as usize..offsets[i + 1] as usize
}

/// A list of `item`s made of `items` taken at each row's positions (`None`:
/// a null row).
pub(super) fn rebuild(
    item: FieldRef,
    items: &ArrayRef,
    rows: Vec<Option<Vec<usize>>>,
) -> Result<ArrayRef> {
    let nulls = NullBuffer::from_iter(rows.iter().map(Option::is_some));
    let lengths = rows.iter().map(|r| r.as_ref().map_or(0, Vec::len));
    let offsets = OffsetBuffer::<i32>::from_lengths(lengths);
    let positions: UInt64Array = rows
        .into_iter()
        .flatten()
        .flatten()
        .map(|p| p as u64)
        .collect();
    let values = take(items, &positions, None)?;
    let nulls = (nulls.null_count() > 0).then_some(nulls);
    Ok(Arc::new(ListArray::try_new(item, offsets, values, nulls)?))
}

/// Items as comparable rows (equal values, equal bytes; ordered as asked).
fn rows_of(items: &ArrayRef, options: SortOptions) -> Result<Rows> {
    let t = items.data_type();
    let converter = RowConverter::new(vec![SortField::new_with_options(t.clone(), options)])
        .map_err(|_| cant_compare(t, t))?;
    Ok(converter.convert_columns(std::slice::from_ref(items))?)
}

/// What a list function does with each row.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Op {
    Len,
    Get,
    Slice,
    Contains,
    Find,
    Sort(Order),
    Reverse,
    Unique,
}

#[derive(Debug)]
struct ListFn(Op);

impl Function for ListFn {
    fn formula(&self, args: &[String]) -> Option<String> {
        use super::formula::{call, quoted};
        match self.0 {
            Op::Sort(order) => {
                let order = match order {
                    Order::Asc => "asc",
                    Order::Desc => "desc",
                };
                Some(call("sort", &[args[0].clone(), quoted(order)]))
            }
            _ => Some(call(self.name(), args)),
        }
    }

    fn name(&self) -> &str {
        match self.0 {
            Op::Len => "len",
            Op::Get => "get",
            Op::Slice => "slice",
            Op::Contains => "contains",
            Op::Find => "find",
            Op::Sort(_) => "sort",
            Op::Reverse => "reverse",
            Op::Unique => "unique",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        let item = needs_list(self.name(), &args[0])?;
        let whole_args = match self.0 {
            Op::Get => &args[1..2],
            Op::Slice => &args[1..3],
            _ => &[],
        };
        for t in whole_args {
            if !super::types::is_whole(t) && *t != DataType::Null {
                return Err(invalid!(
                    FormulaNeedsWholeNumber,
                    what = self.name(),
                    data_type = type_name(t)
                ));
            }
        }
        if matches!(self.0, Op::Contains | Op::Find) {
            common(item.data_type(), &args[1])
                .ok_or_else(|| cant_compare(item.data_type(), &args[1]))?;
        }
        if matches!(self.0, Op::Sort(_) | Op::Unique)
            && !RowConverter::supports_fields(&[SortField::new(item.data_type().clone())])
        {
            return Err(cant_compare(item.data_type(), item.data_type()));
        }
        Ok(match self.0 {
            Op::Len | Op::Find => DataType::Int64,
            Op::Contains => DataType::Boolean,
            Op::Get => item.data_type().clone(),
            _ => list_type(item),
        })
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let types: Vec<DataType> = args.iter().map(|a| a.data_type().clone()).collect();
        let t = self.data_type(&types)?;
        if args[0].data_type() == &DataType::Null {
            return Ok(new_null_array(&t, at.rows));
        }
        let list = lists(&args[0])?;
        let item = needs_list("list", list.data_type())?;
        let items = list.values().clone();
        let valid = |i: usize| list.is_valid(i);
        Ok(match self.0 {
            Op::Len => Arc::new(
                (0..at.rows)
                    .map(|i| valid(i).then(|| range(&list, i).len() as i64))
                    .collect::<Int64Array>(),
            ),
            Op::Get => {
                let index = whole(&args[1])?;
                let positions: UInt64Array = (0..at.rows)
                    .map(|i| {
                        let r = range(&list, i);
                        let p = position(index.is_valid(i).then(|| index.value(i))?, r.len())?;
                        valid(i).then_some((r.start + p) as u64)
                    })
                    .collect();
                take(&items, &positions, None)?
            }
            Op::Slice => {
                let (start, n) = (whole(&args[1])?, whole(&args[2])?);
                let rows = (0..at.rows)
                    .map(|i| {
                        let r = range(&list, i);
                        let start = start.is_valid(i).then(|| start.value(i))?;
                        let n = usize::try_from(n.is_valid(i).then(|| n.value(i))?).ok()?;
                        let from = clamp(start, r.len());
                        valid(i)
                            .then(|| (r.start + from..r.start + (from + n).min(r.len())).collect())
                    })
                    .collect();
                rebuild(item, &items, rows)?
            }
            Op::Contains | Op::Find => {
                let common =
                    common(item.data_type(), args[1].data_type()).unwrap_or(DataType::Null);
                let options = SortOptions::default();
                let item_rows = rows_of(&cast(&items, &common)?, options)?;
                let value_rows = rows_of(&cast(&args[1], &common)?, options)?;
                let found =
                    |i: usize| -> Option<Option<usize>> {
                        if !valid(i) || args[1].is_null(i) {
                            return None;
                        }
                        Some(range(&list, i).position(|j| {
                            items.is_valid(j) && item_rows.row(j) == value_rows.row(i)
                        }))
                    };
                match self.0 {
                    Op::Contains => Arc::new(
                        (0..at.rows)
                            .map(|i| found(i).map(|f| f.is_some()))
                            .collect::<BooleanArray>(),
                    ),
                    _ => Arc::new(
                        (0..at.rows)
                            .map(|i| found(i).flatten().map(|p| p as i64))
                            .collect::<Int64Array>(),
                    ),
                }
            }
            Op::Sort(order) => {
                let options = SortOptions {
                    descending: order == Order::Desc,
                    nulls_first: false,
                };
                let item_rows = rows_of(&items, options)?;
                let rows = (0..at.rows)
                    .map(|i| {
                        let mut r: Vec<usize> = range(&list, i).collect();
                        r.sort_by(|&a, &b| item_rows.row(a).cmp(&item_rows.row(b)));
                        valid(i).then_some(r)
                    })
                    .collect();
                rebuild(item, &items, rows)?
            }
            Op::Reverse => {
                let rows = (0..at.rows)
                    .map(|i| valid(i).then(|| range(&list, i).rev().collect()))
                    .collect();
                rebuild(item, &items, rows)?
            }
            Op::Unique => {
                let item_rows = rows_of(&items, SortOptions::default())?;
                let rows = (0..at.rows)
                    .map(|i| {
                        let mut seen = HashSet::new();
                        let kept = range(&list, i)
                            .filter(|&j| seen.insert(item_rows.row(j)))
                            .collect();
                        valid(i).then_some(kept)
                    })
                    .collect();
                rebuild(item, &items, rows)?
            }
        })
    }
}

/// A position from 0 (negative: from the end) within `len` items.
fn position(at: i64, len: usize) -> Option<usize> {
    let p = match at < 0 {
        true => len.checked_sub(at.unsigned_abs() as usize)?,
        false => at as usize,
    };
    (p < len).then_some(p)
}

/// A start from 0 (negative: from the end), clamped to `len`.
fn clamp(at: i64, len: usize) -> usize {
    match at < 0 {
        true => len.saturating_sub(at.unsigned_abs() as usize),
        false => (at as usize).min(len),
    }
}

fn call(op: Op, args: Vec<Expr>) -> Expr {
    Expr::call(ListFn(op), args)
}

/// The number of items.
pub fn len(x: impl Into<Expr>) -> Expr {
    call(Op::Len, vec![x.into()])
}

/// The item at position `i` (from 0; from the end when negative), or null.
pub fn get(x: impl Into<Expr>, i: impl Into<Expr>) -> Expr {
    call(Op::Get, vec![x.into(), i.into()])
}

/// The first item, or null.
pub fn first(x: impl Into<Expr>) -> Expr {
    get(x, 0)
}

/// The last item, or null.
pub fn last(x: impl Into<Expr>) -> Expr {
    get(x, -1)
}

/// `n` items from position `start` (negative: from the end); null when `n`
/// is negative.
pub fn slice(x: impl Into<Expr>, start: impl Into<Expr>, n: impl Into<Expr>) -> Expr {
    call(Op::Slice, vec![x.into(), start.into(), n.into()])
}

/// Whether an item equals `value`.
pub fn contains(x: impl Into<Expr>, value: impl Into<Expr>) -> Expr {
    call(Op::Contains, vec![x.into(), value.into()])
}

/// The position of the first item equal to `value`, or null.
pub fn find(x: impl Into<Expr>, value: impl Into<Expr>) -> Expr {
    call(Op::Find, vec![x.into(), value.into()])
}

/// The items in `order` (nulls last).
pub fn sort(x: impl Into<Expr>, order: Order) -> Expr {
    call(Op::Sort(order), vec![x.into()])
}

/// The items last first.
pub fn reverse(x: impl Into<Expr>) -> Expr {
    call(Op::Reverse, vec![x.into()])
}

/// Each distinct item once, in the order they first appear.
pub fn unique(x: impl Into<Expr>) -> Expr {
    call(Op::Unique, vec![x.into()])
}

/// The items of `a` then those of `b` (a null list adds none; null when
/// both are).
pub fn concat(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    Expr::call(Concat, vec![a.into(), b.into()])
}

#[derive(Debug)]
struct Concat;

impl Function for Concat {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call("concat", args))
    }

    fn name(&self) -> &str {
        "concat"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        let (a, b) = (
            needs_list("concat", &args[0])?,
            needs_list("concat", &args[1])?,
        );
        let t = common(a.data_type(), b.data_type())
            .ok_or_else(|| cant_compare(a.data_type(), b.data_type()))?;
        Ok(list_type(Arc::new(Field::new("item", t, true))))
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let types: Vec<DataType> = args.iter().map(|a| a.data_type().clone()).collect();
        let t = self.data_type(&types)?;
        let (a, b) = (to(&args[0], &t)?, to(&args[1], &t)?);
        let (a, b) = (a.as_list::<i32>(), b.as_list::<i32>());
        let item = needs_list("concat", &t)?;
        let items = concat_arrays(&[a.values().as_ref(), b.values().as_ref()])?;
        let shift = a.values().len();
        let rows = (0..at.rows)
            .map(|i| {
                if a.is_null(i) && b.is_null(i) {
                    return None;
                }
                let mut r: Vec<usize> = Vec::new();
                if a.is_valid(i) {
                    r.extend(range(a, i));
                }
                if b.is_valid(i) {
                    r.extend(range(b, i).map(|j| j + shift));
                }
                Some(r)
            })
            .collect();
        rebuild(item, &items, rows)
    }
}

/// The distinct items of `a` and `b`, in the order they first appear (a
/// null list adds none; null when both are).
pub fn union(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    Expr::call(Sets(SetOp::Union), vec![a.into(), b.into()])
}

/// The distinct items of `a` that `b` has, in `a`'s order (null when
/// either list is).
pub fn intersection(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    Expr::call(Sets(SetOp::Intersection), vec![a.into(), b.into()])
}

/// The distinct items of `a` that `b` doesn't have, in `a`'s order (null
/// when either list is).
pub fn difference(a: impl Into<Expr>, b: impl Into<Expr>) -> Expr {
    Expr::call(Sets(SetOp::Difference), vec![a.into(), b.into()])
}

#[derive(Debug, Clone, Copy)]
enum SetOp {
    Union,
    Intersection,
    Difference,
}

/// Lists as sets: each item once, equal as [`unique`] counts them (null
/// items equal each other, NaN itself).
#[derive(Debug)]
struct Sets(SetOp);

impl Function for Sets {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        match self.0 {
            SetOp::Union => "union",
            SetOp::Intersection => "intersection",
            SetOp::Difference => "difference",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        let t = Concat.data_type(args)?;
        let item = needs_list(self.name(), &t)?;
        if !RowConverter::supports_fields(&[SortField::new(item.data_type().clone())]) {
            return Err(cant_compare(item.data_type(), item.data_type()));
        }
        Ok(t)
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let types: Vec<DataType> = args.iter().map(|a| a.data_type().clone()).collect();
        let t = self.data_type(&types)?;
        let (a, b) = (to(&args[0], &t)?, to(&args[1], &t)?);
        let (a, b) = (a.as_list::<i32>(), b.as_list::<i32>());
        let item = needs_list(self.name(), &t)?;
        let items = concat_arrays(&[a.values().as_ref(), b.values().as_ref()])?;
        let shift = a.values().len();
        let item_rows = rows_of(&items, SortOptions::default())?;
        let rows = (0..at.rows)
            .map(|i| {
                let (in_a, in_b) = (a.is_valid(i), b.is_valid(i));
                let a_items = || range(a, i).filter(|_| in_a);
                let b_items = || range(b, i).map(|j| j + shift).filter(|_| in_b);
                let mut seen = HashSet::new();
                match self.0 {
                    SetOp::Union => (in_a || in_b).then(|| {
                        a_items()
                            .chain(b_items())
                            .filter(|&j| seen.insert(item_rows.row(j)))
                            .collect()
                    }),
                    SetOp::Intersection | SetOp::Difference => (in_a && in_b).then(|| {
                        let other: HashSet<_> = b_items().map(|j| item_rows.row(j)).collect();
                        let wanted = matches!(self.0, SetOp::Intersection);
                        a_items()
                            .filter(|&j| other.contains(&item_rows.row(j)) == wanted)
                            .filter(|&j| seen.insert(item_rows.row(j)))
                            .collect()
                    }),
                }
            })
            .collect();
        rebuild(item, &items, rows)
    }
}

/// A list of the values in each row (nulls kept as items).
pub fn of(values: impl IntoIterator<Item = impl Into<Expr>>) -> Expr {
    Expr::call(Of, values.into_iter().map(Into::into).collect())
}

#[derive(Debug)]
struct Of;

impl Function for Of {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call("list", args))
    }

    fn name(&self) -> &str {
        "of"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        let mut t = DataType::Null;
        for a in args {
            t = common(&t, a).ok_or_else(|| cant_compare(&t, a))?;
        }
        Ok(list_type(Arc::new(Field::new("item", t, true))))
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let types: Vec<DataType> = args.iter().map(|a| a.data_type().clone()).collect();
        let t = self.data_type(&types)?;
        let item = needs_list("of", &t)?;
        let columns = args
            .iter()
            .map(|a| to(a, item.data_type()))
            .collect::<Result<Vec<_>>>()?;
        if columns.is_empty() {
            return rebuild(
                item,
                &new_null_array(&DataType::Null, 0),
                vec![Some(vec![]); at.rows],
            );
        }
        let refs: Vec<&dyn Array> = columns.iter().map(|c| c.as_ref()).collect();
        let items = concat_arrays(&refs)?;
        let n = columns.len();
        let rows = (0..at.rows)
            .map(|i| Some((0..n).map(|c| c * at.rows + i).collect()))
            .collect();
        rebuild(item, &items, rows)
    }
}

/// `x` cut at each `separator`, as a list of text (null for an empty
/// separator).
pub fn split(x: impl Into<Expr>, separator: impl Into<Expr>) -> Expr {
    Expr::call(Text { join: false }, vec![x.into(), separator.into()])
}

/// The items as text joined with `separator` (null items left out).
pub fn join(x: impl Into<Expr>, separator: impl Into<Expr>) -> Expr {
    Expr::call(Text { join: true }, vec![x.into(), separator.into()])
}

#[derive(Debug)]
struct Text {
    join: bool,
}

impl Function for Text {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        match self.join {
            true => "join",
            false => "split",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        needs_text_or_null(self.name(), &args[1])?;
        match self.join {
            true => {
                needs_list("join", &args[0])?;
                Ok(DataType::Utf8)
            }
            false => {
                needs_text_or_null("split", &args[0])?;
                Ok(list_type(Arc::new(Field::new(
                    "item",
                    DataType::Utf8,
                    true,
                ))))
            }
        }
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let separator = to(&args[1], &DataType::Utf8)?;
        let separator = separator.as_string::<i32>();
        let sep = |i: usize| separator.is_valid(i).then(|| separator.value(i));
        if self.join {
            if args[0].data_type() == &DataType::Null {
                return Ok(new_null_array(&DataType::Utf8, at.rows));
            }
            let list = lists(&args[0])?;
            let items = to(list.values(), &DataType::Utf8)?;
            let items = items.as_string::<i32>();
            let joined: StringArray = (0..at.rows)
                .map(|i| {
                    let sep = sep(i)?;
                    list.is_valid(i).then(|| {
                        range(&list, i)
                            .filter(|&j| items.is_valid(j))
                            .map(|j| items.value(j))
                            .collect::<Vec<_>>()
                            .join(sep)
                    })
                })
                .collect();
            return Ok(Arc::new(joined));
        }
        let x = to(&args[0], &DataType::Utf8)?;
        let x = x.as_string::<i32>();
        let mut pieces: Vec<&str> = Vec::new();
        let rows: Vec<Option<std::ops::Range<usize>>> = (0..at.rows)
            .map(|i| {
                let sep = sep(i).filter(|s| !s.is_empty())?;
                let text = x.is_valid(i).then(|| x.value(i))?;
                let start = pieces.len();
                pieces.extend(text.split(sep));
                Some(start..pieces.len())
            })
            .collect();
        let items: ArrayRef = Arc::new(StringArray::from(pieces));
        let item = Arc::new(Field::new("item", DataType::Utf8, true));
        rebuild(
            item,
            &items,
            rows.into_iter().map(|r| r.map(Iterator::collect)).collect(),
        )
    }
}
