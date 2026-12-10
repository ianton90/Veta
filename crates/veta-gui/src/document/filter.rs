//! [`Filter`]: conditions on columns, as the filter dialog and the quick
//! filters build them, written as a formula (and read back from the
//! formulas they write, to edit the step).

use veta_core::arrow::datatypes::{DataType, Schema};
use veta_core::expr::{Ast, SyntaxNode, column_ref, syntax_tree};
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
        let tree = syntax_tree(text).ok()?;
        let excluded = match &tree.ast {
            Ast::Not(inner) => match &inner.ast {
                Ast::Call(f, args) if f.eq_ignore_ascii_case("fill_null") => match &args[..] {
                    [
                        all,
                        SyntaxNode {
                            ast: Ast::Bool(false),
                            ..
                        },
                    ] => Some(all),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        let (inner, exclude) = match excluded {
            Some(all) => (all, true),
            None => (&tree, false),
        };
        let match_all = !matches!(inner.ast, Ast::Binary("OR", ..));
        let mut parts = Vec::new();
        joined(inner, if match_all { "AND" } else { "OR" }, &mut parts);
        let conditions = parts
            .into_iter()
            .map(|p| condition(p, schema))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            conditions,
            match_all,
            exclude,
        })
    }
}

/// The parts of `node` joined by `op` (`AND` or `OR`), in order.
fn joined<'a>(node: &'a SyntaxNode, op: &str, parts: &mut Vec<&'a SyntaxNode>) {
    match &node.ast {
        Ast::Binary(o, left, right) if *o == op => {
            joined(left, op, parts);
            joined(right, op, parts);
        }
        _ => parts.push(node),
    }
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

/// `[column]`, `lower([column])` or `to_json([column])`: the column and how
/// it is read.
fn column_read(node: &SyntaxNode) -> Option<(String, Read)> {
    match &node.ast {
        Ast::Column(column) => Some((column.clone(), Read::Plain)),
        Ast::Call(f, args) => {
            let read = match f.to_ascii_lowercase().as_str() {
                "lower" => Read::Lower,
                "to_json" => Read::Json,
                _ => return None,
            };
            match &args[..] {
                [
                    SyntaxNode {
                        ast: Ast::Column(column),
                        ..
                    },
                ] => Some((column.clone(), read)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// A value compared with: text, or a number as text.
fn literal(node: &SyntaxNode) -> Option<String> {
    match &node.ast {
        Ast::Text(text) => Some(text.clone()),
        Ast::Int(n) => Some(n.to_string()),
        Ast::Float(x) => Some(x.to_string()),
        Ast::Neg(inner) if matches!(inner.ast, Ast::Int(_) | Ast::Float(_)) => {
            Some(format!("-{}", literal(inner)?))
        }
        _ => None,
    }
}

/// The column of `is_null([column])`.
fn null_test(node: &SyntaxNode) -> Option<String> {
    match &node.ast {
        Ast::Call(f, args) if f.eq_ignore_ascii_case("is_null") => match &args[..] {
            [
                SyntaxNode {
                    ast: Ast::Column(column),
                    ..
                },
            ] => Some(column.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// One condition as [`Condition::formula`] writes it.
fn condition(node: &SyntaxNode, schema: &Schema) -> Option<Condition> {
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
    if let Some(column) = null_test(node) {
        return make(column, FilterOp::IsNull, String::new(), Read::Plain);
    }
    match &node.ast {
        Ast::Not(inner) => {
            if let Some(column) = null_test(inner) {
                return make(column, FilterOp::IsNotNull, String::new(), Read::Plain);
            }
            let c = condition(inner, schema)?;
            (c.op == FilterOp::Contains).then_some(Condition {
                op: FilterOp::NotContains,
                ..c
            })
        }
        Ast::Call(f, args) => {
            let (op, _) = TESTS
                .iter()
                .find(|(_, name)| f.eq_ignore_ascii_case(name))?;
            let [column, value] = &args[..] else {
                return None;
            };
            let (column, read) = column_read(column)?;
            let Ast::Text(value) = &value.ast else {
                return None;
            };
            make(column, *op, value.clone(), read)
        }
        Ast::Binary(symbol, left, right) => {
            let (op, _) = COMPARISONS.iter().find(|(_, s)| s == symbol)?;
            let (column, read) = column_read(left)?;
            if read == Read::Json {
                return None;
            }
            make(column, *op, literal(right)?, read)
        }
        _ => None,
    }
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
