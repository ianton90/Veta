//! Statistics across the values of each row: of several expressions, or
//! of a list column's items. Rolling windows use the same statistics.

use std::sync::Arc;

use arrow::array::{Array, ArrayRef, AsArray, Float64Array, Int64Array, PrimitiveArray};
use arrow::datatypes::{ArrowPrimitiveType, DataType};

use super::super::types::{decimals, is_number, is_whole, needs_number, whole};
use super::super::{Eval, Function};
use crate::error::Result;
use crate::stats::{kurtosis_of, quantile_unsorted, skew_of, variance_of};

/// A statistic of some values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Of {
    Min,
    Max,
    Sum,
    Product,
    Mean,
    Median,
    Std(bool),
    Var(bool),
    Skew(bool),
    Kurtosis(bool),
    Count,
}

impl Of {
    pub(super) fn name(self) -> &'static str {
        match self {
            Of::Min => "min",
            Of::Max => "max",
            Of::Sum => "sum",
            Of::Product => "product",
            Of::Mean => "mean",
            Of::Median => "median",
            Of::Std(_) => "std",
            Of::Var(_) => "var",
            Of::Skew(_) => "skew",
            Of::Kurtosis(_) => "kurtosis",
            Of::Count => "count",
        }
    }

    /// Its result type for values that are all whole numbers or not.
    pub(super) fn data_type(self, whole: bool) -> DataType {
        match self {
            Of::Count => DataType::Int64,
            Of::Min | Of::Max | Of::Sum | Of::Product if whole => DataType::Int64,
            _ => DataType::Float64,
        }
    }

    /// Of whole numbers (min, max, sum, product): null with none, or on
    /// overflow.
    pub(super) fn of_whole(self, values: &[i64]) -> Option<i64> {
        match self {
            Of::Min => values.iter().copied().min(),
            Of::Max => values.iter().copied().max(),
            _ if values.is_empty() => None,
            Of::Sum => values.iter().try_fold(0i64, |a, &v| a.checked_add(v)),
            Of::Product => values.iter().try_fold(1i64, |a, &v| a.checked_mul(v)),
            _ => None,
        }
    }

    /// Of decimals: null with none.
    pub(super) fn of_decimals(self, values: &[f64]) -> Option<f64> {
        if values.is_empty() {
            return None;
        }
        let n = values.len() as u64;
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        let moment = |p: i32| values.iter().map(|v| (v - mean).powi(p)).sum::<f64>();
        match self {
            Of::Min => values.iter().copied().min_by(f64::total_cmp),
            Of::Max => values.iter().copied().max_by(f64::total_cmp),
            Of::Sum => Some(values.iter().sum()),
            Of::Product => Some(values.iter().product()),
            Of::Mean => Some(mean),
            Of::Median => quantile_unsorted(&mut values.to_vec(), 0.5),
            Of::Var(sample) => variance_of(n, moment(2), sample),
            Of::Std(sample) => variance_of(n, moment(2), sample).map(f64::sqrt),
            Of::Skew(sample) => skew_of(n, moment(2), moment(3), sample),
            Of::Kurtosis(sample) => kurtosis_of(n, moment(2), moment(4), sample),
            Of::Count => Some(n as f64),
        }
    }
}

/// A statistic across the values of each row.
#[derive(Debug)]
pub(super) struct Across {
    pub(super) of: Of,
}

/// The type of the values `args` give: a list column's items, or the
/// arguments'.
pub(in crate::expr) fn item_types(args: &[DataType]) -> Vec<DataType> {
    match args {
        [DataType::List(item) | DataType::LargeList(item)] => vec![item.data_type().clone()],
        _ => args.to_vec(),
    }
}

/// Whether the values of `args` (see [`item_types`]) are all numbers (or
/// null); an error naming `function` if not.
pub(in crate::expr) fn all_whole(function: &str, args: &[DataType]) -> Result<bool> {
    let types = item_types(args);
    if let Some(t) = types
        .iter()
        .find(|t| !is_number(t) && **t != DataType::Null)
    {
        return Err(needs_number(function, t));
    }
    Ok(types.iter().all(|t| is_whole(t) || *t == DataType::Null))
}

impl Function for Across {
    fn formula(&self, args: &[String]) -> Option<String> {
        use crate::expr::formula::{boolean, call};
        if args.len() < 2 {
            // One argument would read as the column's statistic.
            return None;
        }
        let mut all = args.to_vec();
        if let Of::Std(s) | Of::Var(s) | Of::Skew(s) | Of::Kurtosis(s) = self.of {
            all.push(boolean(s));
        }
        Some(call(self.name(), &all))
    }

    fn name(&self) -> &str {
        self.of.name()
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        let whole = all_whole(self.of.name(), args)?;
        Ok(self.of.data_type(whole))
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let types: Vec<DataType> = args.iter().map(|a| a.data_type().clone()).collect();
        let result: ArrayRef = match self.data_type(&types)? {
            DataType::Int64 if self.of == Of::Count => {
                let mut out = Vec::with_capacity(at.rows);
                each_row(args, at.rows, decimals, |v| {
                    out.push(v.map(|v| v.len() as i64))
                })?;
                Arc::new(Int64Array::from(out))
            }
            DataType::Int64 => {
                let mut out = Vec::with_capacity(at.rows);
                each_row(args, at.rows, whole, |v| {
                    out.push(v.and_then(|v| self.of.of_whole(v)))
                })?;
                Arc::new(Int64Array::from(out))
            }
            _ => {
                let mut out = Vec::with_capacity(at.rows);
                each_row(args, at.rows, decimals, |v| {
                    out.push(v.and_then(|v| self.of.of_decimals(v)))
                })?;
                Arc::new(Float64Array::from(out))
            }
        };
        at.check(self.of.name(), args, &result)?;
        Ok(result)
    }
}

/// The items of a list column and where each row's start, or `None` if
/// `array` isn't one.
pub(in crate::expr) fn list_parts(array: &ArrayRef) -> Option<(Vec<usize>, ArrayRef)> {
    match array.data_type() {
        DataType::List(_) => {
            let list = array.as_list::<i32>();
            let offsets = list.value_offsets().iter().map(|&o| o as usize).collect();
            Some((offsets, list.values().clone()))
        }
        DataType::LargeList(_) => {
            let list = array.as_list::<i64>();
            let offsets = list.value_offsets().iter().map(|&o| o as usize).collect();
            Some((offsets, list.values().clone()))
        }
        _ => None,
    }
}

/// Calls `f` with each row's values that aren't null, as `T` (converted by
/// `to`): of the list when `args` is one list column (`None` for a null
/// list), else of every argument.
fn each_row<T: ArrowPrimitiveType>(
    args: &[ArrayRef],
    rows: usize,
    to: fn(&ArrayRef) -> Result<PrimitiveArray<T>>,
    mut f: impl FnMut(Option<&[T::Native]>),
) -> Result<()> {
    let mut values = Vec::new();
    if let [list] = args
        && let Some((offsets, items)) = list_parts(list)
    {
        let items = to(&items)?;
        for i in 0..rows {
            if list.is_null(i) {
                f(None);
                continue;
            }
            values.clear();
            values.extend(
                (offsets[i]..offsets[i + 1])
                    .filter(|&j| items.is_valid(j))
                    .map(|j| items.value(j)),
            );
            f(Some(&values));
        }
        return Ok(());
    }
    let columns = args.iter().map(to).collect::<Result<Vec<_>>>()?;
    for i in 0..rows {
        values.clear();
        values.extend(columns.iter().filter(|c| c.is_valid(i)).map(|c| c.value(i)));
        f(Some(&values));
    }
    Ok(())
}
