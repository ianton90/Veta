//! The `stats` module.

use arrow::array::ListArray;
use arrow::datatypes::Int64Type as I64;

use super::*;
use crate::expr::stats::{self, *};

/// Whether `a` and `b` agree to 1e-6 (NaN with NaN, null with null).
fn close(a: &[Option<f64>], b: &[Option<f64>]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| match (a, b) {
            (Some(a), Some(b)) => a == b || (a.is_nan() && b.is_nan()) || (a - b).abs() < 1e-6,
            (a, b) => a == b,
        })
}

fn assert_close(expr: impl Into<Expr>, expected: &[Option<f64>]) {
    let expr = expr.into();
    let got = floats(expr.clone());
    assert!(close(&got, expected), "{expr:?}: {got:?}");
}

#[test]
fn across_columns() {
    let ab = || [col("a"), col("b")];
    assert_eq!(ints(sum(ab())), [Some(9), Some(-5), Some(0), Some(5)]);
    assert_eq!(ints(max(ab())), [Some(7), Some(2), Some(0), Some(5)]);
    assert_eq!(ints(product(ab())), [Some(14), Some(-14), Some(0), Some(5)]);
    assert_eq!(
        ints(count([col("a"), col("x")])),
        [Some(2), Some(2), Some(2), Some(0)]
    );
    assert_close(mean(ab()), &[Some(4.5), Some(-2.5), Some(0.0), Some(5.0)]);
    // NaN sorts above every number; a row with no values is null.
    assert_close(
        min([col("x"), col("a")]),
        &[Some(1.5), Some(-7.0), Some(-2.0), None],
    );
    assert_close(
        stats::std(ab(), true),
        &[Some(3.535534), Some(6.363961), Some(0.0), None],
    );
    assert_eq!(ints(sum([lit(i64::MAX), lit(1)])), [None; 4]);
    assert_eq!(
        code(planned(sum([col("s")]))),
        ErrorCode::FormulaNeedsNumber
    );
    // A single value has no sample deviation: under Fail, that row stops it.
    let error = eval_with(stats::std(col("b"), true), Invalid::Fail);
    assert_eq!(code(error), ErrorCode::FormulaNoResult);
}

#[test]
fn moments_match_pandas() {
    let values = || [1, 2, 3, 10].map(lit);
    let of = |e: Expr| one(e);
    // scipy (population) and pandas (sample).
    assert!((of(skew(values(), false)) - 1.01823).abs() < 1e-4);
    assert!((of(skew(values(), true)) - 1.76363).abs() < 1e-4);
    assert!((of(kurtosis(values(), false)) + 0.7696).abs() < 1e-4);
    assert!((of(kurtosis(values(), true)) - 3.228).abs() < 1e-3);
    assert_eq!(of(var(values(), false)), 12.5);
    assert_eq!(of(median(values())), 2.5);
}

#[test]
fn across_list_items() {
    let lists = ListArray::from_iter_primitive::<I64, _, _>(vec![
        Some(vec![Some(1), Some(2), Some(6)]),
        Some(vec![Some(4), None]),
        Some(vec![]),
        None,
    ]);
    let batch = RecordBatch::try_from_iter([("l", Arc::new(lists) as ArrayRef)]).unwrap();
    let run = |e: Expr| {
        assert!(e.data_type(&batch.schema()).is_ok());
        e.eval(&batch, 0, Invalid::Nan).unwrap()
    };
    let sums: Vec<_> = run(sum(col("l")))
        .as_primitive::<Int64Type>()
        .iter()
        .collect();
    assert_eq!(sums, [Some(9), Some(4), None, None]);
    let means: Vec<_> = run(mean(col("l")))
        .as_primitive::<Float64Type>()
        .iter()
        .collect();
    assert_eq!(means, [Some(3.0), Some(4.0), None, None]);
    let counts: Vec<_> = run(count(col("l")))
        .as_primitive::<Int64Type>()
        .iter()
        .collect();
    assert_eq!(counts, [Some(3), Some(1), Some(0), None]);
}

#[test]
fn whole_column() {
    assert_eq!(ints(col("b").sum()), [Some(9); 4]);
    assert_eq!(ints(col("b").min()), [Some(0); 4]);
    assert_eq!(ints(col("a").count()), [Some(3); 4]);
    assert_eq!(ints(col("s").n_unique()), [Some(3); 4]);
    let max = eval(col("s").max());
    assert_eq!(max.as_string::<i32>().value(3), "PT");
    assert_close(col("a").mean(), &[Some(0.0); 4]);
    assert_close(col("b").median(), &[Some(2.0); 4]);
    assert_close(col("b").quantile(0.75), &[Some(2.75); 4]);
    assert_close(col("b").var(false), &[Some(3.1875); 4]);
    assert_close(
        col("b") / col("b").sum(),
        &[Some(2.0 / 9.0), Some(2.0 / 9.0), Some(0.0), Some(5.0 / 9.0)],
    );
    // NaN takes part.
    assert!(one(col("x").sum()).is_nan());
    assert!(one(col("x").mean()).is_nan());
    // NaN sorts above every number (decision 82).
    assert_eq!(one(col("x").median()), 1.5);
    assert_close(col("x").fill_nan(0.5).sum(), &[Some(0.0); 4]);
    assert_close(corr(col("b"), col("b") * 2 + 1), &[Some(1.0); 4]);
    assert_close(cov(col("b"), col("b"), false), &[Some(3.1875); 4]);
    // A total of a total, and one inside a running value.
    assert_close((col("b") - col("b").mean()).sum(), &[Some(0.0); 4]);
    assert_eq!(
        code(planned(col("b").quantile(1.5))),
        ErrorCode::FormulaOutOfRange
    );
    assert_eq!(
        code(planned(col("s").mean())),
        ErrorCode::FormulaNeedsNumber
    );
}

#[test]
fn running() {
    assert_eq!(ints(cum_sum(col("a"))), [Some(7), Some(0), Some(0), None]);
    assert_eq!(ints(cum_max(col("a"))), [Some(7), Some(7), Some(7), None]);
    assert_eq!(
        ints(cum_prod(col("b"))),
        [Some(2), Some(4), Some(0), Some(0)]
    );
    assert_eq!(
        ints(cum_count(col("a"))),
        [Some(1), Some(2), Some(3), Some(3)]
    );
    assert_eq!(ints(diff(col("b"), 1)), [None, Some(0), Some(-2), Some(5)]);
    assert_eq!(ints(diff(col("b"), -1)), [Some(0), Some(2), Some(-5), None]);
    assert_close(
        pct_change(col("b"), 1),
        &[None, Some(0.0), Some(-1.0), Some(f64::INFINITY)],
    );
    assert_eq!(ints(rank(col("b"))), [Some(2), Some(2), Some(1), Some(4)]);
    assert_eq!(ints(rank(col("s"))), [Some(1), Some(2), None, Some(3)]);
    assert_close(
        percent_rank(col("b")),
        &[Some(1.0 / 3.0), Some(1.0 / 3.0), Some(0.0), Some(1.0)],
    );
    assert_eq!(
        ints(rolling_sum(col("b"), 2)),
        [None, Some(4), Some(2), Some(5)]
    );
    assert_close(
        rolling_mean(col("b"), 2),
        &[None, Some(2.0), Some(1.0), Some(2.5)],
    );
    assert_close(
        rolling_median(col("b"), 3),
        &[None, None, Some(2.0), Some(2.0)],
    );
    // Rows before a full window are not failures.
    assert!(eval_with(rolling_mean(col("b"), 2), Invalid::Fail).is_ok());
    // A window past every row gives nulls, without room for it (#277).
    assert_eq!(ints(rolling_sum(col("b"), usize::MAX)), [None; 4]);
    assert_eq!(
        code(planned(rolling_max(col("b"), 0))),
        ErrorCode::FormulaTooSmall
    );
}

#[test]
fn distributions() {
    let z = || normal(0.0, 1.0);
    assert_eq!(one(cdf(0, z())), 0.5);
    assert!((one(pdf(0, z())) - 0.398942).abs() < 1e-6);
    assert!((one(inv_cdf(0.975, z())) - 1.959964).abs() < 1e-6);
    assert!(one(inv_cdf(1.5, z())).is_nan());
    assert!((one(pdf(2, poisson(3.0))) - 0.224042).abs() < 1e-6);
    assert!((one(cdf(2.7, poisson(3.0))) - 0.423190).abs() < 1e-6);
    assert_eq!(one(pdf(2.5, poisson(3.0))), 0.0);
    assert_eq!(ints(inv_cdf(0.5, poisson(3.0)))[0], Some(3));
    assert!((one(pdf(5, binomial(10, 0.5))) - 0.24609375).abs() < 1e-9);
    assert!((one(cdf(2, gamma_dist(2.0, 2.0))) - 0.264241).abs() < 1e-6);
    assert_eq!(
        code(planned(cdf(0, normal(0.0, -1.0)))),
        ErrorCode::FormulaBadDistribution
    );
    // Random draws: the same for the same seed and row, in range.
    let draws = floats(stats::rand(uniform(0.0, 1.0), 7));
    assert_eq!(draws, floats(stats::rand(uniform(0.0, 1.0), 7)));
    assert_ne!(draws, floats(stats::rand(uniform(0.0, 1.0), 8)));
    assert!(draws.iter().flatten().all(|u| (0.0..1.0).contains(u)));
    assert!(
        ints(stats::rand(poisson(3.0), 1))
            .iter()
            .all(Option::is_some)
    );
}

#[test]
fn special_and_counting() {
    assert!((one(stats::gamma(5)) - 24.0).abs() < 1e-9);
    assert!((one(ln_gamma(10)) - 362880f64.ln()).abs() < 1e-9);
    assert!((one(beta(2, 3)) - 1.0 / 12.0).abs() < 1e-12);
    assert!(one(beta(-1, 2)).is_nan());
    assert!((one(erf(1)) - 0.842700793).abs() < 1e-9);
    assert_eq!(one(erfc(0)), 1.0);
    assert_eq!(ints(factorial(5))[0], Some(120));
    assert_eq!(ints(factorial(20))[0], Some(2432902008176640000));
    assert_eq!(ints(factorial(21))[0], None);
    assert_eq!(ints(factorial(-1))[0], None);
    assert_eq!(ints(combinations(5, 2))[0], Some(10));
    assert_eq!(ints(combinations(2, 5))[0], Some(0));
    assert_eq!(ints(combinations(66, 33))[0], Some(7219428434016265740));
    assert_eq!(ints(combinations(68, 34))[0], None);
    assert_eq!(ints(permutations(5, 2))[0], Some(20));
    assert_eq!(
        code(planned(factorial(1.5))),
        ErrorCode::FormulaNeedsWholeNumber
    );
}

/// Ranks and medians of more than fit memory, sorted on disk, equal those
/// computed in memory (decision 105): ties across sorted batches, long
/// runs moved out of memory, nulls, NaN and infinities.
#[test]
fn ranks_and_medians_on_disk() {
    let n = 150_000;
    let schema = Arc::new(Schema::new(vec![
        Field::new("k", DataType::Int64, true),
        Field::new("s", DataType::Utf8, true),
        Field::new("x", DataType::Float64, true),
    ]));
    let batches: Vec<RecordBatch> = (0..n)
        .step_by(10_000)
        .map(|start| {
            let rows = start..start + 10_000;
            // Two values, each in more rows than one sorted batch holds.
            let k = Int64Array::from_iter(rows.clone().map(|i| (i % 11 != 0).then_some(i % 2)));
            let s = StringArray::from_iter(
                rows.clone()
                    .map(|i| (i % 13 != 0).then(|| format!("v{}", (i * 7919) % 5003))),
            );
            let x = Float64Array::from_iter(rows.map(|i| match i {
                7 => Some(f64::NAN),
                8 => Some(f64::INFINITY),
                i if i % 17 == 0 => None,
                i => Some(((i * 104_729) % 100_003) as f64 / 3.0),
            }));
            RecordBatch::try_new(schema.clone(), vec![Arc::new(k), Arc::new(s), Arc::new(x)])
                .unwrap()
        })
        .collect();
    let exprs = || {
        [
            rank(col("k")),
            stats::average_rank(col("k")),
            percent_rank(col("s")),
            rank(col("s")),
            col("x").median(),
            col("x").quantile(0.37),
            (col("x") * 1).median(),
            col("k").median(),
        ]
    };
    let results = || -> Vec<ArrayRef> {
        let mut df = crate::DataFrame::from_batches(schema.clone(), batches.clone()).unwrap();
        for (i, expr) in exprs().into_iter().enumerate() {
            df = df
                .apply_formula(&format!("r{i}"), expr, Invalid::Nan)
                .unwrap();
        }
        (0..exprs().len())
            .map(|i| df.column(format!("r{i}")).unwrap().values().unwrap())
            .collect()
    };
    let limits = crate::memory::TestLimits::new(None);
    let in_memory = results();
    // Sorted on disk past 64 KiB, kept in tables of 4 KiB.
    limits.set(Some((64 * 1024, 4 * 1024)));
    let on_disk = results();
    drop(limits);
    for (i, (a, b)) in in_memory.iter().zip(&on_disk).enumerate() {
        assert_eq!(a.data_type(), b.data_type(), "r{i}");
        assert_eq!(a.to_data(), b.to_data(), "r{i}");
    }
    let k = in_memory[0].as_primitive::<Int64Type>();
    // Row 1 holds 1, after every 0.
    let zeros = (0..n).filter(|i| i % 11 != 0 && i % 2 == 0).count() as i64;
    assert_eq!((k.value(1), k.value(2), k.is_null(0)), (zeros + 1, 1, true));
}
