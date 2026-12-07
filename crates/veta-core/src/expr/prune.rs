//! Which row groups of a file a condition can hold in, from their
//! statistics (each column's lowest and highest value, nulls and NaNs), so
//! a filter skips reading the others (#207).
//!
//! Each operation that can answer says so in [`Function::bound`]; any other
//! operation, and any statistic a file doesn't have, means "may hold". A
//! group is only ruled out when no row in it can make the condition true.

use std::collections::HashMap;
use std::ops::Range;

use arrow::array::{Array, ArrayRef, BooleanArray, Scalar, StringArray, UInt64Array};
use arrow::compute::kernels::cmp;
use arrow::datatypes::DataType;

use super::types::{compared, to};
use super::{Expr, Kind};

/// What a file's statistics say about one column, one value per row group
/// (null where the file doesn't say).
#[derive(Debug, Clone)]
pub struct ColumnStats {
    /// The lowest value of each group (NaN left out), or a value below it.
    pub(crate) min: ArrayRef,
    /// The highest value of each group (NaN left out), or a value above it.
    pub(crate) max: ArrayRef,
    pub(crate) nulls: UInt64Array,
    pub(crate) nans: UInt64Array,
}

/// The groups of rows of the file a step's rows come from (row groups, or
/// pages where the file has a page index): their rows in the file, and the
/// statistics of the columns that have them.
#[derive(Debug, Clone, Default)]
pub struct Groups {
    pub(crate) rows: Vec<Range<usize>>,
    pub(crate) columns: HashMap<String, ColumnStats>,
    /// After steps that pick or reorder rows: ranges of the step's rows, in
    /// order, each with the groups its rows come from. `None` while the
    /// rows are where they are in the file.
    pub(crate) moved: Option<Vec<Part>>,
}

/// A range of a step's rows and the file's groups they come from.
pub(crate) type Part = (Range<usize>, Vec<usize>);

/// Rows per part of reordered rows ([`Groups::reordered`]).
const REORDERED: usize = 8 * 1024;

impl Groups {
    /// These groups with the statistics of `names`, each `(as, of)`: column
    /// `of` named `as` (a step that renames or passes columns through).
    pub(crate) fn renamed(self, names: &[(String, String)]) -> Groups {
        let columns = names
            .iter()
            .filter_map(|(to, from)| Some((to.clone(), self.columns.get(from)?.clone())))
            .collect();
        Groups {
            rows: self.rows,
            columns,
            moved: self.moved,
        }
    }

    /// The step's rows in parts, each with the groups they come from.
    pub(crate) fn parts(&self) -> Vec<Part> {
        match &self.moved {
            Some(parts) => parts.clone(),
            None => self
                .rows
                .iter()
                .enumerate()
                .map(|(i, r)| (r.clone(), vec![i]))
                .collect(),
        }
    }

    /// The step's rows.
    pub(crate) fn len(&self) -> usize {
        let last = match &self.moved {
            Some(parts) => parts.last().map(|p| &p.0),
            None => self.rows.last(),
        };
        last.map_or(0, |r| r.end)
    }

    /// After a step that keeps some rows in order: `before(row)` is the
    /// rows kept before input row `row`.
    pub(crate) fn kept(self, before: impl Fn(usize) -> usize) -> Groups {
        let moved = self
            .parts()
            .into_iter()
            .map(|(r, from)| (before(r.start)..before(r.end), from))
            .filter(|(r, _)| !r.is_empty())
            .collect();
        Groups {
            moved: Some(moved),
            ..self
        }
    }

    /// After a step whose row `i` is input row `order[i]`: parts of
    /// [`REORDERED`] rows, each with the groups of all its rows.
    pub(crate) fn reordered(self, order: &[u32]) -> Groups {
        let parts = self.parts();
        let starts: Vec<usize> = parts.iter().map(|p| p.0.start).collect();
        let mut seen = vec![false; parts.len()];
        let mut moved = Vec::with_capacity(order.len().div_ceil(REORDERED));
        for (n, rows) in order.chunks(REORDERED).enumerate() {
            let mut touched: Vec<usize> = Vec::new();
            let mut last = usize::MAX;
            for &row in rows {
                let row = row as usize;
                // Neighbouring rows often come from the same part.
                if last < parts.len() && parts[last].0.contains(&row) {
                    continue;
                }
                last = starts.partition_point(|&s| s <= row).saturating_sub(1);
                if !seen[last] {
                    seen[last] = true;
                    touched.push(last);
                }
            }
            let mut from: Vec<usize> = Vec::new();
            for p in touched {
                seen[p] = false;
                from.extend_from_slice(&parts[p].1);
            }
            from.sort_unstable();
            from.dedup();
            let start = n * REORDERED;
            moved.push((start..start + rows.len(), from));
        }
        Groups {
            moved: Some(moved),
            ..self
        }
    }
}

/// A condition over each row group: whether it may be true in some row,
/// and whether it is surely true in every row.
#[derive(Debug, Clone)]
pub(crate) struct Cond {
    pub(crate) may: Vec<bool>,
    pub(crate) must: Vec<bool>,
}

impl Cond {
    /// Nothing known.
    pub(super) fn unknown(groups: usize) -> Cond {
        Cond {
            may: vec![true; groups],
            must: vec![false; groups],
        }
    }

    fn constant(holds: bool, groups: usize) -> Cond {
        Cond {
            may: vec![holds; groups],
            must: vec![holds; groups],
        }
    }

    pub(super) fn and(self, other: Cond) -> Cond {
        Cond {
            may: zip(&self.may, &other.may, |a, b| a && b),
            must: zip(&self.must, &other.must, |a, b| a && b),
        }
    }

    pub(super) fn or(self, other: Cond) -> Cond {
        Cond {
            may: zip(&self.may, &other.may, |a, b| a || b),
            must: zip(&self.must, &other.must, |a, b| a || b),
        }
    }

    /// `!x` can only be true where `x` isn't true everywhere; whether it is
    /// surely true would need to know `x` is false (not null) everywhere.
    pub(super) fn not(self) -> Cond {
        Cond {
            must: vec![false; self.may.len()],
            may: self.must.iter().map(|m| !m).collect(),
        }
    }

    /// Every condition of `conds` (`all`), or any.
    pub(super) fn fold(all: bool, conds: Vec<Cond>, groups: usize) -> Cond {
        conds
            .into_iter()
            .fold(Cond::constant(all, groups), |acc, c| match all {
                true => acc.and(c),
                false => acc.or(c),
            })
    }
}

fn zip(a: &[bool], b: &[bool], f: impl Fn(bool, bool) -> bool) -> Vec<bool> {
    a.iter().zip(b).map(|(&a, &b)| f(a, b)).collect()
}

/// What an argument of an operation is over the row groups.
pub(crate) enum Bound<'a> {
    Column(&'a ColumnStats),
    Value(&'a ArrayRef),
    Cond(Cond),
    Unknown,
}

impl Bound<'_> {
    /// As a condition; anything else may hold.
    pub(super) fn cond(&self, groups: usize) -> Cond {
        match self {
            Bound::Cond(c) => c.clone(),
            _ => Cond::unknown(groups),
        }
    }
}

/// A comparison, as [`Expr::greater`] and the rest.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Order {
    Equals,
    Greater,
    GreaterEq,
    Less,
    LessEq,
}

impl Order {
    /// The same comparison with its sides swapped (`5 < x` is `x > 5`).
    fn swapped(self) -> Order {
        match self {
            Order::Equals => Order::Equals,
            Order::Greater => Order::Less,
            Order::GreaterEq => Order::LessEq,
            Order::Less => Order::Greater,
            Order::LessEq => Order::GreaterEq,
        }
    }
}

/// `a` compared with `b`, when they are columns or values.
pub(super) fn compare(order: Order, a: &Bound, b: &Bound, groups: usize) -> Option<Cond> {
    match (a, b) {
        (Bound::Column(c), Bound::Value(v)) => compare_value(order, c, v, groups),
        (Bound::Value(v), Bound::Column(c)) => compare_value(order.swapped(), c, v, groups),
        (Bound::Column(a), Bound::Column(b)) => compare_columns(order, a, b, groups),
        _ => None,
    }
}

/// Values compared with NaN, or columns that may hold NaN: NaN is above
/// every number (as the comparisons order it), but the statistics leave
/// it out.
fn is_float(t: &DataType) -> bool {
    matches!(t, DataType::Float16 | DataType::Float32 | DataType::Float64)
}

fn compare_value(order: Order, c: &ColumnStats, v: &ArrayRef, groups: usize) -> Option<Cond> {
    if v.is_null(0) || *v.data_type() == DataType::Null {
        // A comparison with null is null: true nowhere.
        return Some(Cond::constant(false, groups));
    }
    let t = compared(c.min.data_type(), v.data_type())?;
    if is_float(&t) {
        let as_float = to(v, &DataType::Float64).ok()?;
        let value = as_float
            .as_any()
            .downcast_ref::<arrow::array::Float64Array>()?;
        if value.is_null(0) || value.value(0).is_nan() {
            return None;
        }
    }
    let (min, max) = (to(&c.min, &t).ok()?, to(&c.max, &t).ok()?);
    let v = Scalar::new(to(v, &t).ok()?);
    let (may, must) = match order {
        Order::Greater => (cmp::gt(&max, &v), cmp::gt(&min, &v)),
        Order::GreaterEq => (cmp::gt_eq(&max, &v), cmp::gt_eq(&min, &v)),
        Order::Less => (cmp::lt(&min, &v), cmp::lt(&max, &v)),
        Order::LessEq => (cmp::lt_eq(&min, &v), cmp::lt_eq(&max, &v)),
        Order::Equals => {
            let may = arrow::compute::and(&cmp::lt_eq(&min, &v).ok()?, &cmp::gt_eq(&max, &v).ok()?);
            let must = arrow::compute::and(&cmp::eq(&min, &v).ok()?, &cmp::eq(&max, &v).ok()?);
            (may, must)
        }
    };
    let (may, must) = (may.ok()?, must.ok()?);
    let float = is_float(c.min.data_type());
    // NaN is above every number: it makes `>` and `>=` true, the others
    // false.
    let nan_above = matches!(order, Order::Greater | Order::GreaterEq);
    let known = |a: &BooleanArray, i: usize| a.is_valid(i).then(|| a.value(i));
    let count = |a: &UInt64Array, i: usize| a.is_valid(i).then(|| a.value(i));
    let mut cond = Cond::unknown(groups);
    for i in 0..groups.min(may.len()) {
        let no_nans = !float || count(&c.nans, i) == Some(0);
        let no_nulls = count(&c.nulls, i) == Some(0);
        cond.may[i] = known(&may, i).unwrap_or(true) || (nan_above && !no_nans);
        cond.must[i] = known(&must, i).unwrap_or(false) && no_nulls && (no_nans || nan_above);
    }
    Some(cond)
}

/// Column `a` compared with column `b`, row by row: `a > b` may hold where
/// the highest `a` is above the lowest `b`, and holds where the lowest `a`
/// is above the highest `b`.
fn compare_columns(order: Order, a: &ColumnStats, b: &ColumnStats, groups: usize) -> Option<Cond> {
    let t = compared(a.min.data_type(), b.min.data_type())?;
    if t.is_nested() || t == DataType::Null {
        return None;
    }
    let cast = |x: &ArrayRef| to(x, &t).ok();
    let (a_min, a_max) = (cast(&a.min)?, cast(&a.max)?);
    let (b_min, b_max) = (cast(&b.min)?, cast(&b.max)?);
    let (may, must) = match order {
        Order::Greater => (cmp::gt(&a_max, &b_min), cmp::gt(&a_min, &b_max)),
        Order::GreaterEq => (cmp::gt_eq(&a_max, &b_min), cmp::gt_eq(&a_min, &b_max)),
        Order::Less => (cmp::lt(&a_min, &b_max), cmp::lt(&a_max, &b_min)),
        Order::LessEq => (cmp::lt_eq(&a_min, &b_max), cmp::lt_eq(&a_max, &b_min)),
        Order::Equals => {
            let and = |x: BooleanArray, y: BooleanArray| arrow::compute::and(&x, &y).ok();
            let overlap = and(
                cmp::lt_eq(&a_min, &b_max).ok()?,
                cmp::gt_eq(&a_max, &b_min).ok()?,
            )?;
            let one_a = cmp::eq(&a_min, &a_max).ok()?;
            let one_b = cmp::eq(&b_min, &b_max).ok()?;
            let same = and(and(one_a, one_b)?, cmp::eq(&a_min, &b_min).ok()?)?;
            (Ok(overlap), Ok(same))
        }
    };
    let (may, must) = (may.ok()?, must.ok()?);
    let known = |x: &BooleanArray, i: usize| x.is_valid(i).then(|| x.value(i));
    let count = |x: &UInt64Array, i: usize| x.is_valid(i).then(|| x.value(i));
    let no_nans =
        |c: &ColumnStats, i: usize| !is_float(c.min.data_type()) || count(&c.nans, i) == Some(0);
    let mut cond = Cond::unknown(groups);
    for i in 0..groups.min(may.len()) {
        // NaN is above every number but left out of the statistics.
        let no_nans = no_nans(a, i) && no_nans(b, i);
        let no_nulls = count(&a.nulls, i) == Some(0) && count(&b.nulls, i) == Some(0);
        cond.may[i] = known(&may, i).unwrap_or(true) || !no_nans;
        cond.must[i] = known(&must, i).unwrap_or(false) && no_nulls && no_nans;
    }
    Some(cond)
}

/// Text `x` starts with `prefix`: the texts that do lie together in text
/// order, from `prefix` on.
pub(super) fn starts_with(x: &Bound, prefix: &Bound, groups: usize) -> Option<Cond> {
    let (Bound::Column(c), Bound::Value(v)) = (x, prefix) else {
        return None;
    };
    if v.is_null(0) || *v.data_type() == DataType::Null {
        return Some(Cond::constant(false, groups));
    }
    if !matches!(
        c.min.data_type(),
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View
    ) {
        return None;
    }
    let text = |x: &ArrayRef| to(x, &DataType::Utf8).ok();
    let prefix = text(v)?;
    let prefix = prefix.as_any().downcast_ref::<StringArray>()?.value(0);
    let (min, max) = (text(&c.min)?, text(&c.max)?);
    let min = min.as_any().downcast_ref::<StringArray>()?;
    let max = max.as_any().downcast_ref::<StringArray>()?;
    let mut cond = Cond::unknown(groups);
    for i in 0..groups.min(min.len()) {
        let low = min.is_valid(i).then(|| min.value(i));
        let high = max.is_valid(i).then(|| max.value(i));
        let no_nulls = c.nulls.is_valid(i) && c.nulls.value(i) == 0;
        cond.may[i] = high.is_none_or(|h| h >= prefix)
            && low.is_none_or(|l| l < prefix || l.starts_with(prefix));
        cond.must[i] = no_nulls
            && low.is_some_and(|l| l.starts_with(prefix))
            && high.is_some_and(|h| h.starts_with(prefix));
    }
    Some(cond)
}

/// `x` is one of `values`: may hold where one of them may equal it (null
/// values equal nothing).
pub(super) fn is_in(x: &Bound, values: &ArrayRef, groups: usize) -> Option<Cond> {
    const MOST: usize = 256;
    if values.len() > MOST {
        return None;
    }
    let mut conds = Vec::with_capacity(values.len());
    for i in 0..values.len() {
        let value = values.slice(i, 1);
        conds.push(compare(Order::Equals, x, &Bound::Value(&value), groups)?);
    }
    Some(Cond::fold(false, conds, groups))
}

/// `x` is null: may hold where the group has nulls, holds where it has
/// only nulls.
pub(super) fn is_null(x: &Bound, rows: &[Range<usize>]) -> Option<Cond> {
    let Bound::Column(c) = x else {
        return None;
    };
    let count = |i: usize| c.nulls.is_valid(i).then(|| c.nulls.value(i));
    Some(Cond {
        may: (0..rows.len()).map(|i| count(i) != Some(0)).collect(),
        must: rows
            .iter()
            .enumerate()
            .map(|(i, r)| count(i) == Some(r.len() as u64))
            .collect(),
    })
}

impl Expr {
    /// For each of `groups`, whether a row in it may make this condition
    /// true.
    pub(crate) fn may_hold(&self, groups: &Groups) -> Vec<bool> {
        self.bound(groups).cond(groups.rows.len()).may
    }

    /// The rows of the step `groups` describe where no row can make this
    /// condition true, neighbouring ones as one range.
    pub(crate) fn ruled_out(&self, groups: &Groups) -> Vec<Range<usize>> {
        let may = self.may_hold(groups);
        let mut out: Vec<Range<usize>> = Vec::new();
        for (rows, from) in groups.parts() {
            if from.iter().any(|&g| may.get(g).copied().unwrap_or(true)) {
                continue;
            }
            match out.last_mut() {
                Some(last) if last.end == rows.start => last.end = rows.end,
                _ => out.push(rows),
            }
        }
        out
    }

    fn bound<'a>(&'a self, groups: &'a Groups) -> Bound<'a> {
        match &self.0 {
            Kind::Column(name) => groups
                .columns
                .get(name)
                .map_or(Bound::Unknown, Bound::Column),
            Kind::Value(value) => Bound::Value(value),
            Kind::Formula(_, expr) => expr.bound(groups),
            // Totals and ranks depend on rows outside the group.
            Kind::Call(function, _) if function.whole_column() => Bound::Unknown,
            Kind::Call(function, args) => {
                let args: Vec<Bound> = args.iter().map(|a| a.bound(groups)).collect();
                function
                    .bound(&args, &groups.rows)
                    .map_or(Bound::Unknown, Bound::Cond)
            }
        }
    }
}
