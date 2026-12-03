//! Structs: `.field` and the `structs` module.

use super::*;
use crate::expr::structs;

fn point() -> Expr {
    structs::of([("n", col("b")), ("c", col("s"))])
}

#[test]
fn fields() {
    assert_eq!(
        ints(point().field("n")),
        [Some(2), Some(2), Some(0), Some(5)]
    );
    let nested = structs::of([("inner", structs::of([("x", lit(1))]))]);
    assert_eq!(ints(nested.field("inner").field("x")), [Some(1); 4]);
    let replaced = structs::with_field(point(), "n", col("b"));
    assert_eq!(
        ints(replaced.field("n")),
        [Some(2), Some(2), Some(0), Some(5)]
    );
    let added = structs::with_field(point(), "z", col("b") * 2);
    assert_eq!(ints(added.clone().field("z"))[3], Some(10));
    assert_eq!(ints(added.field("n"))[0], Some(2));
    // A field of a null struct is null.
    let some: Expr = when(col("t"), point()).into();
    assert_eq!(ints(some.field("n")), [Some(2), None, None, Some(5)]);
}

#[test]
fn errors() {
    assert_eq!(
        code(planned(col("a").field("x"))),
        ErrorCode::FormulaNeedsStruct
    );
    assert_eq!(code(planned(point().field("x"))), ErrorCode::FieldNotFound);
    assert_eq!(
        code(planned(structs::of(Vec::<(&str, Expr)>::new()))),
        ErrorCode::StructNoFields
    );
    assert_eq!(
        code(planned(structs::of([("a", 1), ("a", 2)]))),
        ErrorCode::FieldExists
    );
}
