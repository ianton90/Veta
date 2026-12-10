//! [`Filter`]: conditions on columns, as the filter dialog and the quick
//! filters build them, written as a formula (and read back from the
//! formulas they write, to edit the step).

use veta_core::arrow::datatypes::{DataType, Schema};
use veta_core::expr::column_ref;
use veta_core::values::is_text;

/// Rows are kept when all (or any) conditions hold.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Filter {
    pub(crate) conditions: Vec<Condition>,
    /// `true`: every condition must hold; `false`: at least one.
    pub(crate) match_all: bool,
    /// Remove the matching rows instead of keeping them.
    pub(crate) exclude: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Condition {
    pub(crate) column: String,
    pub(crate) op: FilterOp,
    /// A number for number columns; text otherwise (read as a date, time or
    /// true/false for those columns).
    pub(crate) value: String,
    /// For text columns.
    pub(crate) case_sensitive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FilterOp {
    Equals,
    NotEquals,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    IsNull,
    IsNotNull,
}

/// Comparisons and their operators.
const COMPARISONS: [(FilterOp, &str); 6] = [
    (FilterOp::Equals, "="),
    (FilterOp::NotEquals, "<>"),
    (FilterOp::LessOrEqual, "<="),
    (FilterOp::GreaterOrEqual, ">="),
    (FilterOp::Less, "<"),
    (FilterOp::Greater, ">"),
];

/// Text tests and their functions.
const TESTS: [(FilterOp, &str); 3] = [
    (FilterOp::Contains, "contains"),
    (FilterOp::StartsWith, "starts_with"),
    (FilterOp::EndsWith, "ends_with"),
];

impl FilterOp {
    pub(crate) const ALL: [FilterOp; 12] = [
        Self::Equals,
        Self::NotEquals,
        Self::Less,
        Self::LessOrEqual,
        Self::Greater,
        Self::GreaterOrEqual,
        Self::Contains,
        Self::NotContains,
        Self::StartsWith,
        Self::EndsWith,
        Self::IsNull,
        Self::IsNotNull,
    ];

    pub(crate) fn needs_value(self) -> bool {
        !matches!(self, Self::IsNull | Self::IsNotNull)
    }
}

/// `text` as a formula's text literal.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

impl Condition {
    /// Whether the case of text is ignored: a text column, not case
    /// sensitive.
    fn ignores_case(&self, schema: &Schema) -> bool {
        !self.case_sensitive && column_type(schema, &self.column).is_some_and(is_text)
    }

    fn formula(&self, schema: &Schema) -> String {
        let column = column_ref(&self.column);
        let ignore = self.ignores_case(schema);
        let nested = column_type(schema, &self.column).is_some_and(DataType::is_nested);
        let (left, value) = match ignore {
            true => (format!("lower({column})"), self.value.to_lowercase()),
            false => (column.clone(), self.value.clone()),
        };
        // Text tests on a struct, list or map search its JSON text; `=`
        // reads the value as JSON.
        let tested = match nested {
            true => format!("to_json({column})"),
            false => left.clone(),
        };
        let number = column_type(schema, &self.column).is_some_and(DataType::is_numeric)
            && value.trim().parse::<f64>().is_ok();
        let literal = match number {
            true => value.trim().to_owned(),
            false => quoted(&value),
        };
        let test = |f: &str| format!("{f}({tested}, {})", quoted(&value));
        match self.op {
            FilterOp::IsNull => format!("is_null({column})"),
            FilterOp::IsNotNull => format!("not(is_null({column}))"),
            FilterOp::NotContains => format!("not({})", test("contains")),
            op => match TESTS.iter().find(|(o, _)| *o == op) {
                Some((_, f)) => test(f),
                None => {
                    let symbol = COMPARISONS
                        .iter()
                        .find(|(o, _)| *o == op)
                        .map_or("=", |(_, s)| s);
                    format!("{left} {symbol} {literal}")
                }
            },
        }
    }
}

fn column_type<'a>(schema: &'a Schema, column: &str) -> Option<&'a DataType> {
    schema.field_with_name(column).ok().map(|f| f.data_type())
}

impl Filter {
    /// The filter as a formula, over `schema`'s columns.
    pub(crate) fn formula(&self, schema: &Schema) -> String {
        let joint = if self.match_all { " AND " } else { " OR " };
        let conditions: Vec<String> = self.conditions.iter().map(|c| c.formula(schema)).collect();
        let all = conditions.join(joint);
        // Rows it can't decide (a null) aren't shown, so are removed by
        // neither.
        match self.exclude {
            true => format!("NOT fill_null({all}, FALSE)"),
            false => all,
        }
    }

    /// The filter a formula written by [`Self::formula`] holds, if it is
    /// one.
    pub(crate) fn from_formula(text: &str, schema: &Schema) -> Option<Self> {
        let text = text.trim();
        let excluded = text
            .strip_prefix("NOT fill_null(")
            .and_then(|t| t.strip_suffix(", FALSE)"));
        let (inner, exclude) = match excluded {
            Some(inner) if balanced(inner) => (inner, true),
            _ => (text, false),
        };
        let (parts, match_all) = match split_top(inner, " AND ") {
            parts if parts.len() > 1 => (parts, true),
            parts => match split_top(inner, " OR ") {
                any if any.len() > 1 => (any, false),
                _ => (parts, true),
            },
        };
        let conditions = parts
            .iter()
            .map(|p| condition(p.trim(), schema))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            conditions,
            match_all,
            exclude,
        })
    }
}

/// Whether brackets, parentheses and quotes in `text` are closed.
fn balanced(text: &str) -> bool {
    let mut depth = 0i32;
    let (mut quote, mut column) = (false, false);
    for c in text.chars() {
        match c {
            '"' if !column => quote = !quote,
            '[' if !quote => column = true,
            ']' if !quote => column = false,
            '(' if !quote && !column => depth += 1,
            ')' if !quote && !column => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0 && !quote && !column
}

/// `text` split at `separator` where it is outside brackets, parentheses
/// and quotes.
fn split_top<'a>(text: &'a str, separator: &str) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0i32;
    let (mut quote, mut column) = (false, false);
    for (i, c) in text.char_indices() {
        match c {
            '"' if !column => quote = !quote,
            '[' if !quote => column = true,
            ']' if !quote => column = false,
            '(' if !quote && !column => depth += 1,
            ')' if !quote && !column => depth -= 1,
            _ if depth == 0
                && !quote
                && !column
                && i >= start
                && text[i..].starts_with(separator) =>
            {
                parts.push(&text[start..i]);
                start = i + separator.len();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// How a condition reads its column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Read {
    /// `[column]`
    Plain,
    /// `lower([column])`: the case is ignored.
    Lower,
    /// `to_json([column])`: a nested column's JSON text.
    Json,
}

/// `[column]`, `lower([column])` or `to_json([column])` at the start of
/// `text`: the column, how it is read, and the rest.
fn column_at(text: &str) -> Option<(String, Read, &str)> {
    let (text, read) = match (text.strip_prefix("lower("), text.strip_prefix("to_json(")) {
        (Some(rest), _) => (rest, Read::Lower),
        (_, Some(rest)) => (rest, Read::Json),
        _ => (text, Read::Plain),
    };
    let mut chars = text.strip_prefix('[')?.char_indices().peekable();
    // `]]` stands for `]` in the name.
    let mut column = String::new();
    let end = loop {
        match chars.next()? {
            (i, ']') if chars.peek().is_none_or(|(_, c)| *c != ']') => break i,
            (_, ']') => {
                chars.next();
                column.push(']');
            }
            (_, c) => column.push(c),
        }
    };
    let rest = &text[1 + end + 1..];
    let rest = match read {
        Read::Plain => rest,
        _ => rest.strip_prefix(')')?,
    };
    Some((column, read, rest))
}

/// A whole text literal: its text.
fn literal(text: &str) -> Option<String> {
    let inner = text.trim().strip_prefix('"')?.strip_suffix('"')?;
    let mut value = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            // Quotes inside are doubled.
            if chars.next() != Some('"') {
                return None;
            }
        }
        value.push(c);
    }
    Some(value)
}

/// One condition as [`Condition::formula`] writes it.
fn condition(text: &str, schema: &Schema) -> Option<Condition> {
    let make = |column: String, op, value: String, read: Read| {
        let text_column = column_type(schema, &column).is_some_and(is_text);
        let nested = column_type(schema, &column).is_some_and(DataType::is_nested);
        // Nested columns are searched as JSON, and only there.
        let test = TESTS.iter().any(|(o, _)| *o == op);
        if (nested && test != (read == Read::Json)) || (!nested && read == Read::Json) {
            return None;
        }
        // Null tests don't compare text.
        let compares = !matches!(op, FilterOp::IsNull | FilterOp::IsNotNull);
        Some(Condition {
            case_sensitive: text_column && read == Read::Plain && compares,
            column,
            op,
            value,
        })
    };
    let nulls = |text: &str| -> Option<String> {
        let (column, read, rest) = column_at(text.strip_prefix("is_null(")?)?;
        (read == Read::Plain && rest == ")").then_some(column)
    };
    if let Some(inner) = text.strip_prefix("not(").and_then(|t| t.strip_suffix(')')) {
        if let Some(column) = nulls(inner) {
            return make(column, FilterOp::IsNotNull, String::new(), Read::Plain);
        }
        let c = condition(inner, schema)?;
        return match c.op {
            FilterOp::Contains => Some(Condition {
                op: FilterOp::NotContains,
                ..c
            }),
            _ => None,
        };
    }
    if let Some(column) = nulls(text) {
        return make(column, FilterOp::IsNull, String::new(), Read::Plain);
    }
    for (op, f) in TESTS {
        if let Some(args) = text
            .strip_prefix(f)
            .and_then(|t| t.strip_prefix('('))
            .and_then(|t| t.strip_suffix(')'))
        {
            let (column, read, rest) = column_at(args)?;
            let value = literal(rest.strip_prefix(", ")?)?;
            return make(column, op, value, read);
        }
    }
    let (column, read, rest) = column_at(text)?;
    if read == Read::Json {
        return None;
    }
    let rest = rest.strip_prefix(' ')?;
    let (op, rest) = COMPARISONS.iter().find_map(|(op, symbol)| {
        let rest = rest.strip_prefix(symbol)?.strip_prefix(' ')?;
        Some((*op, rest))
    })?;
    let value = match literal(rest) {
        Some(value) => value,
        None if rest.trim().parse::<f64>().is_ok() => rest.trim().to_owned(),
        None => return None,
    };
    make(column, op, value, read)
}

#[cfg(test)]
mod tests {
    use super::*;
    use veta_core::arrow::datatypes::Field;

    fn schema() -> Schema {
        Schema::new(vec![
            Field::new("name", DataType::Utf8, true),
            Field::new("score", DataType::Float64, true),
            Field::new("day", DataType::Date32, true),
        ])
    }

    fn c(column: &str, op: FilterOp, value: &str, case_sensitive: bool) -> Condition {
        Condition {
            column: column.into(),
            op,
            value: value.into(),
            case_sensitive,
        }
    }

    #[test]
    fn written_and_read_back() {
        let schema = schema();
        let filter = Filter {
            conditions: vec![
                c("name", FilterOp::Contains, "Ann \"A\"", false),
                c("name", FilterOp::NotContains, "x", true),
                c("score", FilterOp::GreaterOrEqual, "2.5", false),
                c("day", FilterOp::Less, "2024-01-31", false),
                c("name", FilterOp::IsNotNull, "", false),
                c("score", FilterOp::IsNull, "", false),
            ],
            match_all: true,
            exclude: true,
        };
        let text = filter.formula(&schema);
        assert_eq!(
            text,
            "NOT fill_null(contains(lower([name]), \"ann \"\"a\"\"\") AND not(contains([name], \"x\")) \
             AND [score] >= 2.5 AND [day] < \"2024-01-31\" AND not(is_null([name])) \
             AND is_null([score]), FALSE)"
        );
        assert!(veta_core::expr::parse(&text, &schema).is_ok());
        let back = Filter::from_formula(&text, &schema).unwrap();
        // Text is written lower-cased when the case is ignored.
        assert_eq!(back.conditions[0].value, "ann \"a\"");
        assert_eq!(back.conditions[1..], filter.conditions[1..]);
        let any = Filter {
            conditions: vec![
                c("name", FilterOp::Equals, "a OR b", true),
                c("score", FilterOp::NotEquals, "1", false),
            ],
            match_all: false,
            exclude: false,
        };
        assert_eq!(
            Filter::from_formula(&any.formula(&schema), &schema),
            Some(any)
        );
        assert_eq!(Filter::from_formula("[score] * 2 > 1", &schema), None);
    }

    #[test]
    fn brackets_in_column_names() {
        let schema = Schema::new(vec![
            Field::new("price [EUR]", DataType::Float64, true),
            Field::new("tag]", DataType::Utf8, true),
        ]);
        let filter = Filter {
            conditions: vec![
                c("price [EUR]", FilterOp::Greater, "2", false),
                c("tag]", FilterOp::StartsWith, "a]", true),
            ],
            match_all: true,
            exclude: false,
        };
        let text = filter.formula(&schema);
        assert_eq!(text, "[price [EUR]]] > 2 AND starts_with([tag]]], \"a]\")");
        assert!(veta_core::expr::parse(&text, &schema).is_ok());
        assert_eq!(Filter::from_formula(&text, &schema), Some(filter));
    }

    #[test]
    fn nested_columns_compare_json() {
        let point = DataType::Struct(vec![Field::new("x", DataType::Int64, true)].into());
        let schema = Schema::new(vec![
            Field::new("point", point, true),
            Field::new("name", DataType::Utf8, true),
        ]);
        let filter = Filter {
            conditions: vec![
                c("point", FilterOp::Equals, "{\"x\": 1}", false),
                c("point", FilterOp::NotContains, "2", false),
                c("point", FilterOp::StartsWith, "{", false),
            ],
            match_all: false,
            exclude: false,
        };
        let text = filter.formula(&schema);
        assert_eq!(
            text,
            "[point] = \"{\"\"x\"\": 1}\" OR not(contains(to_json([point]), \"2\")) \
             OR starts_with(to_json([point]), \"{\")"
        );
        assert!(veta_core::expr::parse(&text, &schema).is_ok());
        assert_eq!(Filter::from_formula(&text, &schema), Some(filter));
        // JSON text only for nested columns, and only to search it.
        assert_eq!(
            Filter::from_formula("contains(to_json([name]), \"a\")", &schema),
            None
        );
        assert_eq!(
            Filter::from_formula("contains([point], \"a\")", &schema),
            None
        );
    }
}
