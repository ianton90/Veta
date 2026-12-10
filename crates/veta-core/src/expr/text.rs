//! Text functions (decisions 84, 85): length, case, spaces, pieces,
//! search, changes, joining and splitting, patterns, reading dates, and
//! values as JSON.
//!
//! ```no_run
//! # use veta_core::expr::{col, text};
//! let code = text::upper(text::left(col("country"), 2));
//! let domain = text::split(col("email"), "@", 1);
//! let label = text::concat([col("first"), col("last")], " ");
//! let year = text::extract(col("ref"), r"(\d{4})-", 1);
//! ```
//!
//! Positions and lengths count characters, from 0; a negative position
//! counts from the end. Search is literal and case-sensitive; the pattern
//! functions (`matches`, `extract`, `replace_pattern`) take regular
//! expressions. A null argument gives null.

use std::ops::Range;
use std::sync::{Arc, OnceLock};

use arrow::array::{Array, ArrayRef, AsArray, BooleanArray, Int64Array, StringArray};
use arrow::datatypes::{DataType, TimeUnit};
// Decision 85: regular expressions for the pattern functions.
use regex::Regex;

use super::prune::{Bound, Cond};
use super::types::{needs_text_or_null, to, whole};
use super::{Eval, Expr, Function};
use crate::display::type_name;
use crate::error::{Result, invalid};
use crate::transforms::cast::{Cast, CastOptions, check_format};
use crate::transforms::text::title_case;

/// What an argument of a text function is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Whole,
}

/// A row's argument.
#[derive(Debug, Clone, Copy)]
enum V<'a> {
    T(&'a str),
    W(i64),
}

impl<'a> V<'a> {
    fn s(self) -> &'a str {
        match self {
            V::T(s) => s,
            V::W(_) => "",
        }
    }

    fn n(self) -> i64 {
        match self {
            V::W(n) => n,
            V::T(_) => 0,
        }
    }
}

/// A row's result.
enum R {
    T(String),
    W(i64),
    B(bool),
}

/// A text function of fixed arguments, row by row.
#[derive(Debug)]
struct TextFn {
    name: &'static str,
    args: &'static [Kind],
    /// Utf8, Int64 or Boolean.
    out: DataType,
    f: fn(&[V]) -> Option<R>,
    /// For functions that can make long text, the bytes a row's result
    /// takes, worked out before making it (#276).
    size: Option<fn(&[V]) -> usize>,
}

/// The most text Arrow holds in one value, and in one batch.
const MAX_TEXT: usize = i32::MAX as usize;

const T: Kind = Kind::Text;
const W: Kind = Kind::Whole;

/// Checks `args` against `kinds`.
fn check(name: &str, kinds: &[Kind], args: &[DataType]) -> Result<()> {
    for (kind, t) in kinds.iter().zip(args) {
        match kind {
            Kind::Text => needs_text_or_null(name, t)?,
            Kind::Whole => {
                if !super::types::is_whole(t) && *t != DataType::Null {
                    return Err(invalid!(
                        FormulaNeedsWholeNumber,
                        what = name,
                        data_type = type_name(t)
                    ));
                }
            }
        }
    }
    Ok(())
}

/// The arguments as arrays of their kind.
enum Column {
    T(StringArray),
    W(Int64Array),
}

fn columns(kinds: &[Kind], args: &[ArrayRef]) -> Result<Vec<Column>> {
    kinds
        .iter()
        .zip(args)
        .map(|(kind, a)| {
            Ok(match kind {
                Kind::Text => Column::T(strings(a)?),
                Kind::Whole => Column::W(whole(a)?),
            })
        })
        .collect()
}

/// `array` as text.
fn strings(array: &ArrayRef) -> Result<StringArray> {
    Ok(to(array, &DataType::Utf8)?.as_string::<i32>().clone())
}

impl Function for TextFn {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        self.name
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        check(self.name, self.args, args)?;
        Ok(self.out.clone())
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let columns = columns(self.args, args)?;
        let mut row: Vec<V> = Vec::with_capacity(columns.len());
        let mut results = Vec::with_capacity(at.rows);
        let mut made = 0usize;
        for i in 0..at.rows {
            row.clear();
            for c in &columns {
                match c {
                    Column::T(s) if s.is_valid(i) => row.push(V::T(s.value(i))),
                    Column::W(w) if w.is_valid(i) => row.push(V::W(w.value(i))),
                    _ => break,
                }
            }
            if row.len() < columns.len() {
                results.push(None);
                continue;
            }
            // A value past Arrow's limit is null; a batch past it fails,
            // checked before making the text when its size is known.
            let size = self.size.map_or(0, |size| size(&row));
            if size > MAX_TEXT {
                results.push(None);
                continue;
            }
            let too_long = || invalid!(FormulaTextTooLong, what = self.name);
            if made + size > MAX_TEXT {
                return Err(too_long());
            }
            let result = (self.f)(&row);
            if let Some(R::T(s)) = &result {
                made += s.len();
                if made > MAX_TEXT {
                    return Err(too_long());
                }
            }
            results.push(result);
        }
        let result: ArrayRef = match self.out {
            DataType::Int64 => Arc::new(
                results
                    .into_iter()
                    .map(|r| match r {
                        Some(R::W(n)) => Some(n),
                        _ => None,
                    })
                    .collect::<Int64Array>(),
            ),
            DataType::Boolean => Arc::new(
                results
                    .into_iter()
                    .map(|r| match r {
                        Some(R::B(b)) => Some(b),
                        _ => None,
                    })
                    .collect::<BooleanArray>(),
            ),
            _ => Arc::new(
                results
                    .into_iter()
                    .map(|r| match r {
                        Some(R::T(s)) => Some(s),
                        _ => None,
                    })
                    .collect::<StringArray>(),
            ),
        };
        at.check(self.name, args, &result)?;
        Ok(result)
    }

    fn bound(&self, args: &[Bound], rows: &[Range<usize>]) -> Option<Cond> {
        match self.name {
            "starts_with" => super::prune::starts_with(&args[0], &args[1], rows.len()),
            _ => None,
        }
    }
}

fn call(
    name: &'static str,
    kinds: &'static [Kind],
    out: DataType,
    f: fn(&[V]) -> Option<R>,
    args: Vec<Expr>,
) -> Expr {
    Expr::call(
        TextFn {
            name,
            args: kinds,
            out,
            f,
            size: None,
        },
        args,
    )
}

/// A text function whose result can be long: `size` gives its bytes.
fn growing(
    name: &'static str,
    kinds: &'static [Kind],
    f: fn(&[V]) -> Option<R>,
    size: fn(&[V]) -> usize,
    args: Vec<Expr>,
) -> Expr {
    Expr::call(
        TextFn {
            name,
            args: kinds,
            out: DataType::Utf8,
            f,
            size: Some(size),
        },
        args,
    )
}

fn text1(name: &'static str, f: fn(&[V]) -> Option<R>, x: impl Into<Expr>) -> Expr {
    call(name, &[T], DataType::Utf8, f, vec![x.into()])
}

fn test2(
    name: &'static str,
    f: fn(&[V]) -> Option<R>,
    x: impl Into<Expr>,
    y: impl Into<Expr>,
) -> Expr {
    call(
        name,
        &[T, T],
        DataType::Boolean,
        f,
        vec![x.into(), y.into()],
    )
}

/// `n` characters of `s` from character `start`.
fn chars(s: &str, start: usize, n: usize) -> String {
    s.chars().skip(start).take(n).collect()
}

/// A position from 0, or from the end when negative, within `len`.
fn position(at: i64, len: usize) -> usize {
    match at < 0 {
        true => len.saturating_sub(at.unsigned_abs() as usize),
        false => (at as usize).min(len),
    }
}

// Length and case.

/// The number of characters.
pub fn len(x: impl Into<Expr>) -> Expr {
    call(
        "len",
        &[T],
        DataType::Int64,
        |v| Some(R::W(v[0].s().chars().count() as i64)),
        vec![x.into()],
    )
}

/// In capitals.
pub fn upper(x: impl Into<Expr>) -> Expr {
    text1("upper", |v| Some(R::T(v[0].s().to_uppercase())), x)
}

/// In small letters.
pub fn lower(x: impl Into<Expr>) -> Expr {
    text1("lower", |v| Some(R::T(v[0].s().to_lowercase())), x)
}

/// Each word with a capital first letter, the rest small.
pub fn title(x: impl Into<Expr>) -> Expr {
    text1(
        "title",
        |v| {
            let mut out = String::with_capacity(v[0].s().len());
            title_case(v[0].s(), &mut out);
            Some(R::T(out))
        },
        x,
    )
}

// Spaces.

/// Without spaces at the start and end.
pub fn trim(x: impl Into<Expr>) -> Expr {
    text1("trim", |v| Some(R::T(v[0].s().trim().to_owned())), x)
}

/// Without spaces at the start.
pub fn trim_start(x: impl Into<Expr>) -> Expr {
    text1(
        "trim_start",
        |v| Some(R::T(v[0].s().trim_start().to_owned())),
        x,
    )
}

/// Without spaces at the end.
pub fn trim_end(x: impl Into<Expr>) -> Expr {
    text1(
        "trim_end",
        |v| Some(R::T(v[0].s().trim_end().to_owned())),
        x,
    )
}

/// Trimmed, with each run of spaces inside made one space (Excel's
/// `TRIM`).
pub fn squish(x: impl Into<Expr>) -> Expr {
    text1(
        "squish",
        |v| {
            Some(R::T(
                v[0].s().split_whitespace().collect::<Vec<_>>().join(" "),
            ))
        },
        x,
    )
}

// Pieces.

/// The first `n` characters (all but the last −n when negative).
pub fn left(x: impl Into<Expr>, n: impl Into<Expr>) -> Expr {
    call(
        "left",
        &[T, W],
        DataType::Utf8,
        |v| {
            let len = v[0].s().chars().count();
            Some(R::T(chars(v[0].s(), 0, position(v[1].n(), len))))
        },
        vec![x.into(), n.into()],
    )
}

/// The last `n` characters (all but the first −n when negative).
pub fn right(x: impl Into<Expr>, n: impl Into<Expr>) -> Expr {
    call(
        "right",
        &[T, W],
        DataType::Utf8,
        |v| {
            let len = v[0].s().chars().count();
            let start = match v[1].n() < 0 {
                true => position(-v[1].n(), len),
                false => len - position(v[1].n(), len),
            };
            Some(R::T(chars(v[0].s(), start, len)))
        },
        vec![x.into(), n.into()],
    )
}

/// `n` characters from position `start` (from 0; from the end when
/// negative). Null when `n` is negative.
pub fn slice(x: impl Into<Expr>, start: impl Into<Expr>, n: impl Into<Expr>) -> Expr {
    call(
        "slice",
        &[T, W, W],
        DataType::Utf8,
        |v| {
            let len = v[0].s().chars().count();
            let n = usize::try_from(v[2].n()).ok()?;
            Some(R::T(chars(v[0].s(), position(v[1].n(), len), n)))
        },
        vec![x.into(), start.into(), n.into()],
    )
}

// Search.

/// Whether `x` has `find` in it.
pub fn contains(x: impl Into<Expr>, find: impl Into<Expr>) -> Expr {
    test2(
        "contains",
        |v| Some(R::B(v[0].s().contains(v[1].s()))),
        x,
        find,
    )
}

/// Whether `x` starts with `find`.
pub fn starts_with(x: impl Into<Expr>, find: impl Into<Expr>) -> Expr {
    test2(
        "starts_with",
        |v| Some(R::B(v[0].s().starts_with(v[1].s()))),
        x,
        find,
    )
}

/// Whether `x` ends with `find`.
pub fn ends_with(x: impl Into<Expr>, find: impl Into<Expr>) -> Expr {
    test2(
        "ends_with",
        |v| Some(R::B(v[0].s().ends_with(v[1].s()))),
        x,
        find,
    )
}

/// The position (from 0) of the first `find` in `x`, or null.
pub fn find(x: impl Into<Expr>, find: impl Into<Expr>) -> Expr {
    call(
        "find",
        &[T, T],
        DataType::Int64,
        |v| {
            let at = v[0].s().find(v[1].s())?;
            Some(R::W(v[0].s()[..at].chars().count() as i64))
        },
        vec![x.into(), find.into()],
    )
}

// Changes.

/// `x` with every `find` replaced by `with` (unchanged when `find` is
/// empty).
pub fn replace(x: impl Into<Expr>, find: impl Into<Expr>, with: impl Into<Expr>) -> Expr {
    call(
        "replace",
        &[T, T, T],
        DataType::Utf8,
        |v| {
            Some(R::T(match v[1].s().is_empty() {
                true => v[0].s().to_owned(),
                false => v[0].s().replace(v[1].s(), v[2].s()),
            }))
        },
        vec![x.into(), find.into(), with.into()],
    )
}

/// `x` written `n` times (null when `n` is negative, or past 2 GiB).
pub fn repeat(x: impl Into<Expr>, n: impl Into<Expr>) -> Expr {
    growing(
        "repeat",
        &[T, W],
        |v| Some(R::T(v[0].s().repeat(usize::try_from(v[1].n()).ok()?))),
        |v| {
            let n = usize::try_from(v[1].n()).unwrap_or(0);
            v[0].s().len().saturating_mul(n)
        },
        vec![x.into(), n.into()],
    )
}

/// `x` made `width` characters long by putting the first character of
/// `fill` before it (unchanged when already as long; null past 2 GiB).
pub fn pad_start(x: impl Into<Expr>, width: impl Into<Expr>, fill: impl Into<Expr>) -> Expr {
    growing(
        "pad_start",
        &[T, W, T],
        |v| Some(R::T(pad(v, true))),
        padded_size,
        vec![x.into(), width.into(), fill.into()],
    )
}

/// `x` made `width` characters long by putting `fill` after it.
pub fn pad_end(x: impl Into<Expr>, width: impl Into<Expr>, fill: impl Into<Expr>) -> Expr {
    growing(
        "pad_end",
        &[T, W, T],
        |v| Some(R::T(pad(v, false))),
        padded_size,
        vec![x.into(), width.into(), fill.into()],
    )
}

/// The bytes [`pad`] makes.
fn padded_size(v: &[V]) -> usize {
    let (s, width) = (v[0].s(), usize::try_from(v[1].n()).unwrap_or(0));
    let fill = v[2].s().chars().next().map_or(0, char::len_utf8);
    let missing = width.saturating_sub(s.chars().count());
    s.len().saturating_add(missing.saturating_mul(fill))
}

fn pad(v: &[V], start: bool) -> String {
    let (s, width) = (v[0].s(), usize::try_from(v[1].n()).unwrap_or(0));
    let (len, fill) = (s.chars().count(), v[2].s().chars().next());
    let Some(fill) = fill.filter(|_| width > len) else {
        return s.to_owned();
    };
    let padding: String = std::iter::repeat_n(fill, width - len).collect();
    match start {
        true => padding + s,
        false => s.to_owned() + &padding,
    }
}

// Joining and splitting.

/// The values (of any type, as text) joined with `separator` between
/// them; nulls are left out, and a row of nulls is null.
pub fn concat(
    values: impl IntoIterator<Item = impl Into<Expr>>,
    separator: impl Into<Expr>,
) -> Expr {
    let mut args: Vec<Expr> = values.into_iter().map(Into::into).collect();
    args.push(separator.into());
    Expr::call(Concat, args)
}

#[derive(Debug)]
struct Concat;

impl Function for Concat {
    fn formula(&self, args: &[String]) -> Option<String> {
        let (separator, values) = args.split_last()?;
        let mut all = vec![separator.clone()];
        all.extend(values.iter().cloned());
        Some(super::formula::call("concat_with", &all))
    }

    fn name(&self) -> &str {
        "concat"
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        if let Some(t) = args.last() {
            needs_text_or_null("concat", t)?;
        }
        Ok(DataType::Utf8)
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let Some((separator, values)) = args.split_last() else {
            return Ok(Arc::new(StringArray::new_null(at.rows)));
        };
        let separator = strings(separator)?;
        let values = values.iter().map(strings).collect::<Result<Vec<_>>>()?;
        let mut out = Vec::with_capacity(at.rows);
        let mut row = String::new();
        for i in 0..at.rows {
            row.clear();
            let mut any = false;
            for v in values.iter().filter(|v| v.is_valid(i)) {
                if any && separator.is_valid(i) {
                    row.push_str(separator.value(i));
                }
                row.push_str(v.value(i));
                any = true;
            }
            out.push(any.then(|| row.clone()));
        }
        Ok(Arc::new(StringArray::from(out)))
    }
}

/// The `n`th piece (from 0; from the end when negative) of `x` cut at
/// each `separator`, or null if there is none.
pub fn split(x: impl Into<Expr>, separator: impl Into<Expr>, n: impl Into<Expr>) -> Expr {
    call(
        "split",
        &[T, T, W],
        DataType::Utf8,
        |v| {
            if v[1].s().is_empty() {
                return None;
            }
            let pieces: Vec<&str> = v[0].s().split(v[1].s()).collect();
            let n = v[2].n();
            let at = match n < 0 {
                true => pieces.len().checked_sub(n.unsigned_abs() as usize)?,
                false => n as usize,
            };
            pieces.get(at).map(|p| R::T((*p).to_owned()))
        },
        vec![x.into(), separator.into(), n.into()],
    )
}

// Patterns.

/// What a pattern function gives.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Use {
    Matches,
    Extract(usize),
    Replace,
}

#[derive(Debug)]
struct Pattern {
    pattern: String,
    regex: OnceLock<std::result::Result<Regex, String>>,
    used: Use,
}

impl Pattern {
    fn new(pattern: &str, used: Use) -> Self {
        Pattern {
            pattern: pattern.to_owned(),
            regex: OnceLock::new(),
            used,
        }
    }

    fn regex(&self) -> Result<&Regex> {
        self.regex
            .get_or_init(|| Regex::new(&self.pattern).map_err(|e| e.to_string()))
            .as_ref()
            .map_err(|cause| invalid!(FormulaBadPattern, pattern = self.pattern, cause = cause))
    }
}

/// Whether `x` has a match of the regular expression `pattern`.
pub fn matches(x: impl Into<Expr>, pattern: &str) -> Expr {
    Expr::call(Pattern::new(pattern, Use::Matches), vec![x.into()])
}

/// Group `group` of the first match of `pattern` in `x` (0: the whole
/// match), or null.
pub fn extract(x: impl Into<Expr>, pattern: &str, group: usize) -> Expr {
    Expr::call(Pattern::new(pattern, Use::Extract(group)), vec![x.into()])
}

/// `x` with every match of `pattern` replaced by `with`, where `$1` is the
/// first group.
pub fn replace_pattern(x: impl Into<Expr>, pattern: &str, with: impl Into<Expr>) -> Expr {
    Expr::call(
        Pattern::new(pattern, Use::Replace),
        vec![x.into(), with.into()],
    )
}

impl Function for Pattern {
    fn formula(&self, args: &[String]) -> Option<String> {
        let mut all = vec![args[0].clone(), super::formula::quoted(&self.pattern)];
        all.extend(args[1..].iter().cloned());
        if let Use::Extract(group) = self.used {
            all.push(group.to_string());
        }
        Some(super::formula::call(self.name(), &all))
    }

    fn name(&self) -> &str {
        match self.used {
            Use::Matches => "matches",
            Use::Extract(_) => "extract",
            Use::Replace => "replace_pattern",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        for t in args {
            needs_text_or_null(self.name(), t)?;
        }
        let regex = self.regex()?;
        if let Use::Extract(group) = self.used
            && group >= regex.captures_len()
        {
            return Err(invalid!(
                FormulaOutOfRange,
                what = "group",
                low = 0,
                high = regex.captures_len() - 1,
                value = group
            ));
        }
        Ok(match self.used {
            Use::Matches => DataType::Boolean,
            _ => DataType::Utf8,
        })
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let regex = self.regex()?;
        let x = strings(&args[0])?;
        let result: ArrayRef = match self.used {
            Use::Matches => Arc::new(
                x.iter()
                    .map(|s| s.map(|s| regex.is_match(s)))
                    .collect::<BooleanArray>(),
            ),
            Use::Extract(group) => Arc::new(
                x.iter()
                    .map(|s| Some(regex.captures(s?)?.get(group)?.as_str()))
                    .collect::<StringArray>(),
            ),
            Use::Replace => {
                let with = strings(&args[1])?;
                Arc::new(
                    x.iter()
                        .zip(with.iter())
                        .map(|(s, w)| Some(regex.replace_all(s?, w?).into_owned()))
                        .collect::<StringArray>(),
                )
            }
        };
        // No match is an answer (null), not a failure.
        if self.used == Use::Replace {
            at.check(self.name(), args, &result)?;
        }
        Ok(result)
    }
}

// Reading dates.

/// `x` read as a date written as `format` says (`%d/%m/%Y`; codes `%Y`
/// `%y` `%m` `%d` `%b` `%B`), null where it doesn't fit.
pub fn to_date(x: impl Into<Expr>, format: &str) -> Expr {
    Expr::call(
        ToDate {
            format: format.to_owned(),
            to: DataType::Date32,
        },
        vec![x.into()],
    )
}

/// `x` read as a date and time written as `format` says (also `%H` `%I`
/// `%p` `%M` `%S` `%f`), in microseconds.
pub fn to_datetime(x: impl Into<Expr>, format: &str) -> Expr {
    Expr::call(
        ToDate {
            format: format.to_owned(),
            to: DataType::Timestamp(TimeUnit::Microsecond, None),
        },
        vec![x.into()],
    )
}

/// `x` written as JSON text: `{"x": 1}` for a struct, `[1, 2]` for a list,
/// `"a"` for text; null stays null. Text tests then search nested values
/// (`contains(to_json([point]), "\"x\": 1")`).
pub fn to_json(x: impl Into<Expr>) -> Expr {
    Expr::call(ToJson, vec![x.into()])
}

#[derive(Debug)]
struct ToJson;

/// JSON text read as a value of type `to` (a struct, list or map; `{"x":
/// 1}` for a struct with field `x`); text that isn't one gives null, or
/// stops the step with [`Invalid::Fail`](crate::Invalid::Fail). The
/// same as `x.cast(to)`.
pub fn from_json(x: impl Into<Expr>, to: DataType) -> Expr {
    x.into().cast(to)
}

impl Function for ToJson {
    fn formula(&self, args: &[String]) -> Option<String> {
        Some(super::formula::call(self.name(), args))
    }

    fn name(&self) -> &str {
        "to_json"
    }

    fn data_type(&self, _args: &[DataType]) -> Result<DataType> {
        Ok(DataType::Utf8)
    }

    fn eval(&self, args: &[ArrayRef], _at: &Eval) -> Result<ArrayRef> {
        let json = crate::display::values_json(args[0].as_ref())?;
        Ok(Arc::new(StringArray::from(json)))
    }
}

#[derive(Debug)]
struct ToDate {
    format: String,
    to: DataType,
}

impl Function for ToDate {
    fn formula(&self, args: &[String]) -> Option<String> {
        let format = super::formula::quoted(&self.format);
        Some(super::formula::call(
            self.name(),
            &[args[0].clone(), format],
        ))
    }

    fn name(&self) -> &str {
        match self.to {
            DataType::Date32 => "to_date",
            _ => "to_datetime",
        }
    }

    fn data_type(&self, args: &[DataType]) -> Result<DataType> {
        needs_text_or_null(self.name(), &args[0])?;
        check_format(&self.format)?;
        Ok(self.to.clone())
    }

    fn eval(&self, args: &[ArrayRef], at: &Eval) -> Result<ArrayRef> {
        let cast = Cast {
            column: String::new(),
            to: self.to.clone(),
            options: CastOptions {
                format: Some(self.format.clone()),
                ..CastOptions::default()
            },
        };
        let x: ArrayRef = Arc::new(strings(&args[0])?);
        let result = cast.convert(&x)?;
        at.check(self.name(), args, &result)?;
        Ok(result)
    }
}
