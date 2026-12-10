//! The `text` module.

use super::*;
use crate::expr::text::*;

fn texts(expr: impl Into<Expr>) -> Vec<Option<String>> {
    eval(expr)
        .as_string::<i32>()
        .iter()
        .map(|s| s.map(str::to_owned))
        .collect()
}

/// The first value, as text.
fn text(expr: impl Into<Expr>) -> Option<String> {
    texts(expr).swap_remove(0)
}

fn some(s: &str) -> Option<String> {
    Some(s.to_owned())
}

#[test]
fn length_case_spaces() {
    assert_eq!(ints(len("añoß")), [Some(4); 4]);
    assert_eq!(ints(len(col("s")))[2], None);
    assert_eq!(text(upper("straße")), some("STRASSE"));
    assert_eq!(text(lower("ÁB")), some("áb"));
    assert_eq!(text(title("hello wORLD-x")), some("Hello World-X"));
    assert_eq!(text(trim("  a b  ")), some("a b"));
    assert_eq!(text(trim_start("  a ")), some("a "));
    assert_eq!(text(trim_end(" a  ")), some(" a"));
    assert_eq!(text(squish("  a   b \t c ")), some("a b c"));
    assert_eq!(code(planned(upper(col("a")))), ErrorCode::FormulaNeedsText);
}

#[test]
fn pieces_from_zero() {
    assert_eq!(text(left("España", 3)), some("Esp"));
    assert_eq!(text(left("España", -2)), some("Espa"));
    assert_eq!(text(left("ab", 5)), some("ab"));
    assert_eq!(text(right("España", 3)), some("aña"));
    assert_eq!(text(right("España", -2)), some("paña"));
    assert_eq!(text(slice("España", 2, 3)), some("pañ"));
    assert_eq!(text(slice("España", -3, 2)), some("añ"));
    assert_eq!(text(slice("España", 10, 2)), some(""));
    assert_eq!(text(slice("España", 0, -1)), None);
    assert_eq!(
        texts(left(col("s"), col("b"))),
        [some("ES"), some("FR"), None, some("PT")]
    );
    assert_eq!(
        code(planned(left("a", 1.5))),
        ErrorCode::FormulaNeedsWholeNumber
    );
}

#[test]
fn search_and_change() {
    assert_eq!(
        bools(contains(col("s"), "S")),
        [Some(true), Some(false), None, Some(false)]
    );
    assert_eq!(bools(starts_with("abc", "ab"))[0], Some(true));
    assert_eq!(bools(ends_with("abc", "B"))[0], Some(false));
    assert_eq!(ints(find("año nuevo", "nu"))[0], Some(4));
    assert_eq!(ints(find("abc", "x"))[0], None);
    assert_eq!(text(replace("a-b-c", "-", "+")), some("a+b+c"));
    assert_eq!(text(replace("abc", "", "+")), some("abc"));
    assert_eq!(text(crate::expr::text::repeat("ab", 3)), some("ababab"));
    assert_eq!(text(crate::expr::text::repeat("ab", -1)), None);
    assert_eq!(text(pad_start("7", 3, "0")), some("007"));
    assert_eq!(text(pad_end("ñ", 3, "*")), some("ñ**"));
    assert_eq!(text(pad_start("1234", 3, "0")), some("1234"));
    // Past 2 GiB a value is null, without trying to make it (#276).
    assert_eq!(text(pad_start("a", 100_000_000_000i64, "x")), None);
    assert_eq!(text(pad_end("a", i64::MAX, "é")), None);
    assert_eq!(text(crate::expr::text::repeat("ab", i64::MAX)), None);
}

#[test]
fn join_and_split() {
    assert_eq!(
        texts(concat([col("s"), col("a").cast(DataType::Utf8)], "-")),
        [some("ES-7"), some("FR--7"), some("0"), some("PT")]
    );
    assert_eq!(text(concat([lit(1), lit(2.5)], "")), some("12.5"));
    assert_eq!(text(concat([lit(None::<i64>)], ",")), None);
    assert_eq!(text(split("a,b,,c", ",", 1)), some("b"));
    assert_eq!(text(split("a,b,,c", ",", 2)), some(""));
    assert_eq!(text(split("a,b,,c", ",", -1)), some("c"));
    assert_eq!(text(split("a,b", ",", 5)), None);
    assert_eq!(text(split("a,b", "", 0)), None);
}

#[test]
fn patterns() {
    assert_eq!(
        bools(matches(col("s"), "^[EP]")),
        [Some(true), Some(false), None, Some(true)]
    );
    assert_eq!(
        text(extract("ref 2024-05", r"(\d{4})-(\d+)", 2)),
        some("05")
    );
    assert_eq!(text(extract("ref 2024-05", r"(\d{4})", 0)), some("2024"));
    assert_eq!(text(extract("none", r"\d", 0)), None);
    assert_eq!(text(replace_pattern("a1b22", r"\d+", "#")), some("a#b#"));
    assert_eq!(
        text(replace_pattern("2024-05", r"(\d+)-(\d+)", "$2/$1")),
        some("05/2024")
    );
    assert_eq!(
        code(planned(matches("a", "("))),
        ErrorCode::FormulaBadPattern
    );
    assert_eq!(
        code(planned(extract("a", "(a)", 2))),
        ErrorCode::FormulaOutOfRange
    );
}

#[test]
fn reading_dates() {
    let days = eval(to_date("31/12/2024", "%d/%m/%Y"));
    assert_eq!(days.data_type(), &DataType::Date32);
    assert_eq!(
        days.as_primitive::<arrow::datatypes::Date32Type>().value(0),
        20088
    );
    assert!(eval(to_date("31/02/2024", "%d/%m/%Y")).is_null(0));
    let at = eval(to_datetime("2024-01-02 03:04", "%Y-%m-%d %H:%M"));
    let micros = at
        .as_primitive::<arrow::datatypes::TimestampMicrosecondType>()
        .value(0);
    assert_eq!(micros, (19724 * 86_400 + 3 * 3600 + 4 * 60) * 1_000_000);
    assert_eq!(
        code(planned(to_date("x", "%Q"))),
        ErrorCode::FormatUnknownCode
    );
    let error = eval_with(to_date("31/02/2024", "%d/%m/%Y"), Invalid::Fail);
    assert_eq!(code(error), ErrorCode::FormulaNoResult);
}
