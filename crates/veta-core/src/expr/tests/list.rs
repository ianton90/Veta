//! The `list` module.

use super::*;
use crate::Order;
use crate::expr::list::{self, *};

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
