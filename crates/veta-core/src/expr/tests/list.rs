//! The `list` module.

use super::*;
use crate::Order;
use crate::expr::list::{self, *};
use crate::expr::text;

/// Each row's items, as text.
fn items(expr: impl Into<Expr>) -> Vec<Option<Vec<Option<String>>>> {
    let lists = eval(expr);
    let lists = lists.as_list::<i32>();
    (0..lists.len())
        .map(|i| {
            lists.is_valid(i).then(|| {
                let row = arrow::compute::cast(&lists.value(i), &DataType::Utf8).unwrap();
                row.as_string::<i32>()
                    .iter()
                    .map(|s| s.map(str::to_owned))
                    .collect()
            })
        })
        .collect()
}

/// The first row's items.
fn row(expr: impl Into<Expr>) -> Vec<String> {
    items(expr)[0]
        .clone()
        .unwrap()
        .into_iter()
        .map(|s| s.unwrap_or("null".into()))
        .collect()
}

fn ab() -> Expr {
    list::of([col("a"), col("b")])
}

fn letters(text: &str) -> Expr {
    list::split(text, ",")
}

#[test]
fn length_and_items() {
    assert_eq!(ints(len(ab())), [Some(2); 4]);
    assert_eq!(ints(len(list::split(col("s"), "")))[0], None);
    assert_eq!(ints(get(ab(), 1)), [Some(2), Some(2), Some(0), Some(5)]);
    assert_eq!(ints(get(ab(), -2)), [Some(7), Some(-7), Some(0), None]);
    assert_eq!(ints(get(ab(), 5)), [None; 4]);
    assert_eq!(ints(first(ab()))[1], Some(-7));
    assert_eq!(ints(last(ab()))[1], Some(2));
    assert_eq!(row(slice(letters("a,b,c,d"), 1, 2)), ["b", "c"]);
    assert_eq!(row(slice(letters("a,b,c,d"), -2, 5)), ["c", "d"]);
    assert_eq!(items(slice(letters("a"), 0, -1))[0], None);
    // Mixed numbers make decimal items.
    assert_eq!(
        planned(list::of([col("a"), col("x")])).unwrap(),
        DataType::List(Arc::new(Field::new("item", DataType::Float64, true)))
    );
    assert_eq!(code(planned(len(col("a")))), ErrorCode::FormulaNeedsList);
}

#[test]
fn search() {
    assert_eq!(
        bools(contains(ab(), 2)),
        [Some(true), Some(true), Some(false), Some(false)]
    );
    assert_eq!(bools(contains(letters("a,b"), "b"))[0], Some(true));
    assert_eq!(ints(list::find(letters("a,b,c"), "c"))[0], Some(2));
    assert_eq!(ints(list::find(letters("a,b,c"), "z"))[0], None);
    assert_eq!(
        code(planned(contains(ab(), "x"))),
        ErrorCode::FormulaCantCompare
    );
}

#[test]
fn order_and_building() {
    assert_eq!(row(sort(letters("c,a,b"), Order::Desc)), ["c", "b", "a"]);
    // Nulls go last.
    assert_eq!(
        items(sort(ab(), Order::Asc))[3],
        Some(vec![Some("5".into()), None])
    );
    assert_eq!(row(reverse(letters("a,b,c"))), ["c", "b", "a"]);
    assert_eq!(row(unique(letters("a,b,a,c,b"))), ["a", "b", "c"]);
    assert_eq!(
        row(list::concat(letters("a,b"), letters("c"))),
        ["a", "b", "c"]
    );
    assert_eq!(
        row(list::concat(
            letters("a"),
            list::split(lit(None::<&str>), ",")
        )),
        ["a"]
    );
    assert_eq!(texts_of(join(letters("a,b"), "-")), "a-b");
    assert_eq!(texts_of(join(ab(), "+")), "7+2");
    // Statistics of the items are the stats module's.
    let mean = floats(crate::expr::stats::mean(ab()));
    assert_eq!(mean, [Some(4.5), Some(-2.5), Some(0.0), Some(5.0)]);
}

fn texts_of(expr: Expr) -> String {
    eval(expr).as_string::<i32>().value(0).to_owned()
}

#[test]
fn each_item() {
    use crate::expr::list::element;
    let doubled = ints(list::get(list::map(ab(), element() * 2), 0));
    assert_eq!(doubled, [Some(14), Some(-14), Some(0), None]);
    // Other columns are the row's value.
    let plus_b = items(list::map(ab(), element() + col("b")));
    assert_eq!(plus_b[0], Some(vec![Some("9".into()), Some("4".into())]));
    let positive = items(list::filter(ab(), element().greater(0)));
    let texts = |v: &[&str]| Some(v.iter().map(|s| Some(s.to_string())).collect());
    assert_eq!(
        positive,
        [texts(&["7", "2"]), texts(&["2"]), texts(&[]), texts(&["5"])]
    );
    // A null list stays null.
    let none = list::split(lit(None::<&str>), ",");
    assert_eq!(items(list::map(none, text::upper(element())))[0], None);
    // Lists of lists.
    let nested = list::of([ab(), ab()]);
    let sums = list::map(nested, crate::expr::stats::sum(element()));
    assert_eq!(row(sums), ["9", "9"]);
    assert_eq!(code(planned(element())), ErrorCode::FormulaElementOutside);
    assert_eq!(
        code(planned(list::map(ab(), element() - col("b").mean()))),
        ErrorCode::FormulaWholeColumnOnItems
    );
    assert_eq!(
        code(planned(list::filter(ab(), element() * 2))),
        ErrorCode::FormulaNeedsBool
    );
}

#[test]
fn lists_as_sets() {
    assert_eq!(
        row(list::union(letters("a,b,a"), letters("c,b"))),
        ["a", "b", "c"]
    );
    assert_eq!(
        row(list::intersection(letters("a,b,c,a"), letters("c,a"))),
        ["a", "c"]
    );
    assert_eq!(
        row(list::difference(letters("a,b,c,b"), letters("c"))),
        ["a", "b"]
    );
    let none = list::split(lit(None::<&str>), ",");
    assert_eq!(row(list::union(letters("a"), none.clone())), ["a"]);
    assert_eq!(
        items(list::intersection(letters("a"), none.clone()))[0],
        None
    );
    assert_eq!(items(list::difference(none, letters("a")))[0], None);
    // Whole and decimal numbers compare as one type.
    let mixed = list::union(ab(), list::of([lit(2.0), lit(3.5)]));
    assert_eq!(row(mixed), ["7.0", "2.0", "3.5"]);
}

#[test]
fn json_text_to_structs() {
    use crate::display::parse_type_name;
    let t = parse_type_name("struct<x: int64, tags: list<string>>").unwrap();
    let json = lit(r#"{"x": 3, "tags": ["a", "b"]}"#);
    let parsed = text::from_json(json, t.clone());
    assert_eq!(ints(parsed.clone().field("x"))[0], Some(3));
    assert_eq!(row(parsed.field("tags")), ["a", "b"]);
    // Text that isn't one is null, or stops the step.
    let bad = text::from_json(lit("{not json"), t);
    assert_eq!(eval(bad.clone()).null_count(), 4);
    assert_eq!(
        code(eval_with(bad, Invalid::Fail)),
        ErrorCode::FormulaCastFailed
    );
}

#[test]
fn items_follow_their_row() {
    use crate::expr::list::element;
    use crate::expr::{math, stats};
    // Errors name the row the list is in (the test batch starts at row
    // 100), not the item's place among the batch's items.
    let row_of = |expr: Expr| match eval_with(expr, Invalid::Fail) {
        Err(Error::Invalid(e)) => e.arg("row").map(str::to_owned),
        other => panic!("expected an error, got {other:?}"),
    };
    // sqrt(-7) is the third item, in row 101.
    assert_eq!(
        row_of(list::map(ab(), math::sqrt(element()))),
        Some("101".into())
    );
    let cast = list::map(list::of([col("s")]), element().cast(DataType::Int64));
    assert_eq!(row_of(cast), Some("100".into()));
    // row() is the list's row.
    assert_eq!(row(list::map(ab(), math::row())), ["101", "101"]);
    // Draws differ between a row's items, and don't depend on how rows
    // are read.
    let draws = list::map(ab(), stats::rand(stats::normal(0.0, 1.0), 7));
    let all = eval(draws.clone());
    let all = all.as_list::<i32>();
    let first = all.value(0);
    let first = first.as_primitive::<Float64Type>();
    assert_ne!(first.value(0), first.value(1));
    let part = draws.eval(&batch().slice(2, 2), 102, Invalid::Nan).unwrap();
    assert_eq!(
        part.as_list::<i32>().value(0).as_ref(),
        all.value(2).as_ref()
    );
}
