//! The `norm` module.

use super::*;
use crate::expr::norm::*;

fn near(got: &[Option<f64>], expected: &[Option<f64>]) {
    let ok = got.len() == expected.len()
        && got.iter().zip(expected).all(|(a, b)| match (a, b) {
            (Some(a), Some(b)) => (a - b).abs() < 1e-4,
            (a, b) => a == b,
        });
    assert!(ok, "{got:?} vs {expected:?}");
}

#[test]
fn rescaling() {
    // b: 2, 2, 0, 5 (mean 2.25, population std √3.1875).
    let sd = 3.1875f64.sqrt();
    near(
        &floats(zscore(col("b"), false)),
        &[2.0, 2.0, 0.0, 5.0].map(|v| Some((v - 2.25) / sd)),
    );
    near(
        &floats(min_max(col("b"), 0.0, 1.0)),
        &[Some(0.4), Some(0.4), Some(0.0), Some(1.0)],
    );
    near(
        &floats(min_max(col("b"), -1.0, 1.0)),
        &[Some(-0.2), Some(-0.2), Some(-1.0), Some(1.0)],
    );
    near(
        &floats(mean(col("b"))),
        &[Some(-0.05), Some(-0.05), Some(-0.45), Some(0.55)],
    );
    near(
        &floats(max_abs(col("a"))),
        &[Some(1.0), Some(-1.0), Some(0.0), None],
    );
    // Median 2; quartiles 1.5 and 2.75; |b − 2| has median 1.
    near(
        &floats(robust(col("b"), Spread::Iqr)),
        &[Some(0.0), Some(0.0), Some(-1.6), Some(2.4)],
    );
    near(
        &floats(robust(col("b"), Spread::Mad)),
        &[Some(0.0), Some(0.0), Some(-2.0), Some(3.0)],
    );
    // Blom's normal scores keep the order and are symmetric; the tied 2s
    // share rank 2.5, the middle.
    let scores = floats(rank_normal(col("b")));
    near(
        &scores,
        &[Some(0.0), Some(0.0), Some(-1.0491), Some(1.0491)],
    );
}

#[test]
fn unit_length() {
    let rows = eval(unit([col("a"), col("b")], Length::L1));
    let rows = rows.as_list::<i32>();
    let row = |i: usize| -> Vec<Option<f64>> {
        rows.value(i).as_primitive::<Float64Type>().iter().collect()
    };
    near(&row(0), &[Some(7.0 / 9.0), Some(2.0 / 9.0)]);
    near(&row(3), &[None, Some(1.0)]);
    let rows = eval(unit([lit(3), lit(4)], Length::L2));
    let first: Vec<_> = rows
        .as_list::<i32>()
        .value(0)
        .as_primitive::<Float64Type>()
        .iter()
        .collect();
    near(&first, &[Some(0.6), Some(0.8)]);
    let rows = eval(unit([lit(-4), lit(2)], Length::Max));
    let first: Vec<_> = rows
        .as_list::<i32>()
        .value(0)
        .as_primitive::<Float64Type>()
        .iter()
        .collect();
    near(&first, &[Some(-1.0), Some(0.5)]);
}

#[test]
fn power_transforms() {
    assert_eq!(one(box_cox(4, 0.5)), 2.0);
    assert!((one(box_cox(std::f64::consts::E, 0)) - 1.0).abs() < 1e-12);
    assert!(one(box_cox(-1, 1)).is_nan());
    assert!((one(yeo_johnson(3, 0)) - 4f64.ln()).abs() < 1e-12);
    assert!((one(yeo_johnson(-3, 2)) + 4f64.ln()).abs() < 1e-12);
    assert_eq!(one(yeo_johnson(1, 1)), 1.0);
    assert_eq!(one(yeo_johnson(-1, 1)), -1.0);
}
