//! The `math` module.

use std::f64::consts::PI;

use super::*;
use crate::expr::math::*;

#[test]
fn roots_are_exact() {
    assert_eq!(one(root(1000, 3)), 10.0);
    assert_eq!(one(root(1e12, 6)), 100.0);
    assert_eq!(one(root(1e15, 5)), 1000.0);
    assert_eq!(one(root(32, 5)), 2.0);
    assert_eq!(one(cbrt(64)), 4.0);
    assert_eq!(one(sqrt(9)), 3.0);
    assert_eq!(one(root(-8, 3)), -2.0);
    assert_eq!(one(root(-32, 5)), -2.0);
    assert_eq!(one(root(8, -3)), 0.5);
    assert_eq!(one(root(16, 0.5)), 256.0);
    assert!(one(root(-4, 2)).is_nan());
    assert!(one(root(-8, 2.5)).is_nan());
    assert!(one(root(8, 0)).is_nan());
    assert!(one(sqrt(-1)).is_nan());
    // Every whole root of a perfect power comes back exact.
    for n in 2..=12 {
        for base in 2..=20i32 {
            let x = (base as f64).powi(n);
            if x < 9e15 {
                assert_eq!(
                    super::super::math::nth_root(x, n as f64),
                    base as f64,
                    "{base}^{n}"
                );
            }
        }
    }
}

#[test]
fn no_real_result() {
    assert!(eval_with(sqrt(col("x")), Invalid::Fail).is_err());
    assert_eq!(one(ln(0)), f64::NEG_INFINITY);
    assert!(eval_with(ln(col("b")), Invalid::Fail).is_err());
    assert!(eval_with(ln(col("b") + 1), Invalid::Fail).is_ok());
    assert!(one(asin(2)).is_nan());
}

#[test]
fn powers_logs_trig() {
    assert_eq!(one(pow(2, 10)), 1024.0);
    assert_eq!(one(exp(0)), 1.0);
    assert_eq!(one(log(8, 2)), 3.0);
    assert_eq!(one(log10(1000)), 3.0);
    assert_eq!(one(log2(1024)), 10.0);
    assert!((one(log1p(1e-10)) - (1e-10 - 5e-21)).abs() < 1e-25);
    let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{a} != {b}");
    close(one(sin(radians(30))), 0.5);
    close(one(degrees(pi())), 180.0);
    close(one(cot(PI / 4.0)), 1.0);
    close(one(sec(0)), 1.0);
    close(one(csc(PI / 2.0)), 1.0);
    close(one(acot(1)), PI / 4.0);
    close(one(acot(-1)), 3.0 * PI / 4.0);
    close(one(asec(2)), PI / 3.0);
    close(one(acsc(2)), PI / 6.0);
    close(one(coth(1)), 1.0 / 1f64.tanh());
    close(one(asech(sech(0.5))), 0.5);
    close(one(acsch(csch(0.5))), 0.5);
    close(one(acoth(coth(2))), 2.0);
    close(one(atan2(1, -1)), 3.0 * PI / 4.0);
    assert_eq!(one(hypot(3, 4)), 5.0);
    assert_eq!(one(hypot(3e300, 4e300)), 5e300);
    assert_eq!(code(planned(sin(col("s")))), ErrorCode::FormulaNeedsNumber);
}

#[test]
fn rounding_away_from_zero() {
    assert_eq!(one(round(2.5, 0)), 3.0);
    assert_eq!(one(round(-2.5, 0)), -3.0);
    assert_eq!(one(round(2.675, 2)), 2.68);
    assert_eq!(one(round(1.005, 2)), 1.01);
    assert_eq!(one(round(1234.5678, -2)), 1200.0);
    assert_eq!(
        ints(round(col("b") * 125, -2)),
        [Some(300), Some(300), Some(0), Some(600)]
    );
    assert_eq!(ints(round(-150, -2)), [Some(-200); 4]);
    assert_eq!(one(round_up(1.21, 1)), 1.3);
    assert_eq!(one(round_up(-1.21, 1)), -1.3);
    assert_eq!(one(round_down(1.29, 1)), 1.2);
    assert_eq!(ints(round_to(17, 5.0))[0], Some(15));
    assert_eq!(one(round_to(1.26, 0.05)), 1.25);
    assert_eq!(ints(round_to(col("a"), 5))[0], Some(5));
    assert_eq!(one(round_sig(123456.0, 2)), 120000.0);
    assert_eq!(one(round_sig(0.0012345, 3)), 0.00123);
    assert_eq!(ints(round_sig(123456, 2))[0], Some(120000));
    let floored = floats(floor(col("x")));
    assert_eq!((floored[0], floored[2]), (Some(1.0), Some(-2.0)));
    assert!(floored[1].unwrap().is_nan());
    assert_eq!(one(ceil(-1.5)), -1.0);
    assert_eq!(one(trunc(-1.5)), -1.0);
    assert_eq!(ints(floor(col("a"))), [Some(7), Some(-7), Some(0), None]);
}

#[test]
fn whole_numbers_stay_whole() {
    assert_eq!(
        ints(floor_div(col("a"), col("b"))),
        [Some(3), Some(-4), None, None]
    );
    assert_eq!(floats(floor_div(col("x"), 1))[..1], [Some(1.0)]);
    assert_eq!(ints(abs(col("a"))), [Some(7), Some(7), Some(0), None]);
    assert_eq!(ints(sign(col("a"))), [Some(1), Some(-1), Some(0), None]);
    assert_eq!(
        ints(clip(col("a"), -1, 5)),
        [Some(5), Some(-1), Some(0), None]
    );
    assert_eq!(floats(clip(col("x"), -1, 1.2))[0], Some(1.2));
    assert_eq!(ints(gcd(12, 18))[0], Some(6));
    assert_eq!(ints(lcm(4, 6))[0], Some(12));
    assert_eq!(ints(lcm(i64::MAX, 2))[0], None);
    assert_eq!(ints(bit_and(12, 10))[0], Some(8));
    assert_eq!(ints(bit_or(12, 10))[0], Some(14));
    assert_eq!(ints(bit_xor(12, 10))[0], Some(6));
    assert_eq!(ints(bit_not(5))[0], Some(-6));
    assert_eq!(ints(shift_left(1, 4))[0], Some(16));
    assert_eq!(ints(shift_right(-16, 2))[0], Some(-4));
    assert_eq!(
        code(planned(gcd(col("x"), 2))),
        ErrorCode::FormulaNeedsWholeNumber
    );
}

#[test]
fn special_values() {
    assert_eq!(
        bools(is_nan(col("x"))),
        [Some(false), Some(true), Some(false), None]
    );
    assert_eq!(
        bools(is_finite(col("a"))),
        [Some(true), Some(true), Some(true), None]
    );
    assert_eq!(bools(is_infinite(lit(1.0) / 0.0))[0], Some(true));
}
