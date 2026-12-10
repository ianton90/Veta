//! Formula text: parsing, errors with their place, and writing back.

use super::*;
use crate::expr::{date, math, norm, parse, stats, text};

/// `text` parsed over the test batch's columns.
fn f(text: &str) -> Expr {
    parse(text, &batch().schema()).unwrap()
}

/// Both give the same numbers (NaN equal to NaN).
fn same(a: Expr, b: Expr) {
    assert_eq!(format!("{:?}", floats(a)), format!("{:?}", floats(b)));
}

/// The error parsing `text`, and the character (from 1) it points at.
fn error(text: &str) -> (ErrorCode, String) {
    match parse(text, &batch().schema()) {
        Err(Error::Invalid(e)) if e.code == ErrorCode::FormulaAt => {
            let inner = e.cause.as_deref().and_then(Error::code).unwrap();
            (inner, e.arg("at").unwrap().to_owned())
        }
        Err(Error::Invalid(e)) => (e.code, String::new()),
        other => panic!("expected an error for {text}, got {other:?}"),
    }
}

#[test]
fn operators_as_excel() {
    assert_eq!(ints(f("[b] + 1 * 2")), [Some(4), Some(4), Some(2), Some(7)]);
    assert_eq!(
        ints(f("(b + 1) * 2")),
        [Some(6), Some(6), Some(2), Some(12)]
    );
    assert_eq!(floats(f("2 ^ 3 ^ 2")), [Some(512.0); 4]);
    assert_eq!(floats(f("-2 ^ 2")), [Some(4.0); 4]);
    assert_eq!(ints(f("-b % 3")), [Some(1), Some(1), Some(0), Some(1)]);
    let joined = eval(f("s & \"-\" & b"));
    let joined: Vec<_> = joined.as_string::<i32>().iter().collect();
    assert_eq!(
        joined,
        [Some("ES-2"), Some("FR-2"), Some("-0"), Some("PT-5")]
    );
    assert_eq!(
        bools(f("b = 2 AND NOT s = \"FR\"")),
        [Some(true), Some(false), Some(false), Some(false)]
    );
    assert_eq!(bools(f("b <> 2 || !t")), bools(f("b != 2 or not t")));
    assert_eq!(bools(f("1.5e1 >= 15")), [Some(true); 4]);
}

#[test]
fn functions_any_case() {
    assert_eq!(f("SQRT(b)").to_formula().unwrap(), "SQRT(b)");
    same(f("Sqrt([b])"), math::sqrt(col("b")));
    // The test batch starts at row 100.
    assert_eq!(
        ints(f("row()")),
        [Some(101), Some(102), Some(103), Some(104)]
    );
    assert_eq!(
        ints(f("IF(b > 1, b, 0 - b)")),
        [Some(2), Some(2), Some(0), Some(5)]
    );
    assert_eq!(
        eval(f("ifs(b = 0, \"zero\", b < 3, \"small\", \"big\")"))
            .as_string::<i32>()
            .iter()
            .collect::<Vec<_>>(),
        [Some("small"), Some("small"), Some("zero"), Some("big")]
    );
    same(f("round(x)"), math::round(col("x"), 0));
    assert_eq!(floats(f("log(100)")), [Some(2.0); 4]);
    same(f("norm.zscore([b], FALSE)"), norm::zscore(col("b"), false));
    same(
        f("cdf(x, normal(0, 1))"),
        stats::cdf(col("x"), stats::normal(0.0, 1.0)),
    );
    assert_eq!(ints(f("year(date(2024, 2, b + 1))")), [Some(2024); 4]);
    assert_eq!(
        ints(f("diff(date(2024, 1, 1), date(2024, 3, 1), \"month\")")),
        [Some(2); 4]
    );
    assert_eq!(
        bools(f("is_in(s, \"ES\", \"PT\")")),
        [Some(true), Some(false), None, Some(true)]
    );
    assert_eq!(
        ints(f("len(split(s, \"S\"))")),
        ints(crate::expr::list::len(crate::expr::list::split(
            col("s"),
            "S"
        )))
    );
    assert_eq!(
        eval(f("upper(left(s, 1)) & \".\""))
            .as_string::<i32>()
            .value(0),
        "E."
    );
    let _ = (date::today(), text::len(col("s")));
}

#[test]
fn shared_names_pick_by_arguments() {
    // One column: its total; several: across each row.
    assert_eq!(floats(f("mean(b)")), [Some(2.25); 4]);
    same(f("mean(a, b)"), stats::mean([col("a"), col("b")]));
    same(f("std(b)"), col("b").std(true));
    same(f("std(b, FALSE)"), col("b").std(false));
    same(
        f("std(a, b, FALSE)"),
        stats::std([col("a"), col("b")], false),
    );
    assert_eq!(ints(f("diff(b)")), ints(stats::diff(col("b"), 1)));
    assert_eq!(ints(f("len(s)")), ints(text::len(col("s"))));
    same(f("norm.mean(b)"), norm::mean(col("b")));
    same(f("stats.mean(b)"), f("mean(b)"));
}

#[test]
fn errors_point_at_their_place() {
    assert_eq!(error("b + nope").0, ErrorCode::ColumnNotFound);
    assert_eq!(error("b + nope").1, "5");
    assert_eq!(
        error("[b] + (1"),
        (ErrorCode::FormulaMissingParen, "7".into())
    );
    assert_eq!(
        error("sqrt(b"),
        (ErrorCode::FormulaMissingParenAfter, "1".into())
    );
    assert_eq!(error("b +"), (ErrorCode::FormulaIncomplete, "4".into()));
    assert_eq!(error("b b"), (ErrorCode::FormulaTrailing, "3".into()));
    assert_eq!(
        error("1 + frob(b)"),
        (ErrorCode::UnknownFunction, "5".into())
    );
    assert_eq!(
        error("round(b, 1, 2)"),
        (ErrorCode::FormulaUsage, "1".into())
    );
    assert_eq!(error("rolling_mean(b, x)").0, ErrorCode::FormulaUsage);
    assert_eq!(error("cast(b, \"nope\")").0, ErrorCode::FormulaUsage);
    assert_eq!(error("[b").0, ErrorCode::FormulaMissingBracket);
    assert_eq!(error("\"open").0, ErrorCode::FormulaMissingQuote);
    assert_eq!(error("  ").0, ErrorCode::FormulaEmpty);
    assert_eq!(error("b # 2").0, ErrorCode::FormulaUnexpected);
    let deep = format!("{}1{}", "(".repeat(100), ")".repeat(100));
    assert_eq!(error(&deep).0, ErrorCode::FormulaTooDeep);
    // Types are checked when the step is planned, as for any expression.
    assert_eq!(code(planned(f("s * 2"))), ErrorCode::FormulaCantCalculate);
}

#[test]
fn written_back_as_text() {
    // Parsed: the text as written.
    assert_eq!(f("  [b]*2 ").to_formula().unwrap(), "[b]*2");
    // Built in Rust: written from its operations, and read back alike.
    let built = [
        (col("b") + 1) * 2,
        math::round(col("x") / 3, 2),
        col("b").greater(1) & !col("s").equals("F\"R"),
        when(col("b").greater(1), "big").otherwise("small"),
        col("b").std(false) + col("b").quantile(0.25),
        stats::rolling_std(col("b"), 2, true),
        stats::cdf(col("x"), stats::normal(0.0, 1.5)),
        text::concat([col("s"), col("b").cast(DataType::Utf8)], "-"),
        col("s").is_in(["ES", "PT"]),
        col("a") - (-5),
        math::sqrt(col("x")).fill_nan(0.0),
        date::year(date::date(2024, col("b") + 1, 1)),
        crate::expr::list::sort(crate::expr::list::split(col("s"), ""), crate::Order::Desc),
        stats::mean([col("a"), col("b")]),
        crate::expr::list::map(
            crate::expr::list::of([col("a"), col("b")]),
            crate::expr::list::element() * col("b"),
        ),
        crate::expr::list::filter(col("s"), crate::expr::list::element().greater(0)),
        crate::expr::list::difference(col("s"), col("s")),
        text::from_json(
            col("s"),
            crate::display::parse_type_name("struct<x: int64>").unwrap(),
        ),
    ];
    for expr in built {
        let text = expr.to_formula().unwrap();
        let again = f(&text);
        assert_eq!(
            format!("{:?}", expr),
            format!("{:?}", again.inner()),
            "{text}"
        );
    }
    assert_eq!(((col("b") + 1) * 2).to_formula().unwrap(), "(b + 1) * 2");
    assert_eq!(col("unit price").to_formula().unwrap(), "[unit price]");
    assert_eq!(col("price [EUR]").to_formula().unwrap(), "[price [EUR]]]");
    let map = crate::expr::list::map(col("s"), crate::expr::list::element() * 2);
    assert_eq!(map.to_formula().unwrap(), "map(s, element() * 2)");
    // Settings a formula can't write yet.
    assert_eq!(norm::rank_normal(col("b")).to_formula(), None);
    assert_eq!(stats::mean([col("b")]).to_formula(), None);
}

#[test]
fn brackets_in_column_names_are_doubled() {
    use arrow::datatypes::{DataType, Field, Schema};
    let schema = Schema::new(vec![
        Field::new("price [EUR]", DataType::Int64, true),
        Field::new("]", DataType::Int64, true),
    ]);
    let expr = parse("[price [EUR]]] + []]]", &schema).unwrap();
    assert_eq!(expr.columns(), ["price [EUR]", "]"]);
    assert_eq!(crate::expr::column_ref("price [EUR]"), "[price [EUR]]]");
    // One `]` too few: the bracket is still open.
    let error = parse("[price [EUR]] + 1", &schema).unwrap_err();
    assert!(
        format!("{error:?}").contains("FormulaMissingBracket"),
        "{error:?}"
    );
}

#[test]
fn syntax_trees_without_a_schema() {
    use crate::expr::{Ast, syntax_tree};
    let tree = syntax_tree("not([a]]] != -2) && f(x)").unwrap();
    let Ast::Binary("AND", left, right) = tree.ast else {
        panic!("{tree:?}")
    };
    let Ast::Not(compare) = left.ast else {
        panic!("{left:?}")
    };
    let Ast::Binary("<>", column, value) = compare.ast else {
        panic!("{compare:?}")
    };
    assert_eq!(column.ast, Ast::Column("a]".into()));
    assert!(matches!(value.ast, Ast::Neg(ref n) if n.ast == Ast::Int(2)));
    assert!(matches!(right.ast, Ast::Call(ref f, ref args) if f == "f" && args.len() == 1));
    assert_eq!(right.at, 20);
    assert!(syntax_tree("[a").is_err());
}
