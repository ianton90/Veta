//! Tests for the summary statistics.

use super::*;
use arrow::array::{Int64Array, StringArray};
use arrow::datatypes::{Field, Schema};
use arrow::record_batch::RecordBatch;
use std::sync::Arc;

fn pipeline(n: i64) -> DataFrame {
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("name", DataType::Utf8, true),
        Field::new("list", DataType::new_list(DataType::Int32, true), true),
    ]));
    let names = ["b", "a", "c"];
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(Int64Array::from_iter_values(0..n)),
            Arc::new(StringArray::from_iter(
                (0..n).map(|i| (i % 4 != 3).then(|| names[(i % 3) as usize])),
            )),
            arrow::array::new_null_array(&DataType::new_list(DataType::Int32, true), n as usize),
        ],
    )
    .unwrap();
    DataFrame::from_batches(schema, vec![batch]).unwrap()
}

#[test]
fn column_stats() {
    let job = StatsJob::new(pipeline(200_000), vec![])
        .unwrap()
        .with_options(StatsOptions::ALL);
    assert_eq!(job.columns(), ["id", "name", "list"]);
    let mut seen = 0;
    let stats = job
        .run(&mut |_| {
            seen += 1;
            true
        })
        .unwrap();
    assert!(seen >= 1);
    let id = &stats[0];
    assert_eq!(
        (id.count, id.nulls, id.distinct),
        (200_000, 0, Some(200_000))
    );
    let text = |v: &Option<ArrayRef>| array_value_to_string(v.as_ref().unwrap(), 0).unwrap();
    assert_eq!(text(&id.min), "0");
    assert_eq!(text(&id.max), "199999");
    assert!((float(&id.mean) - 99_999.5).abs() < 1e-6);
    // Standard deviation of 0..n is about n / sqrt(12).
    assert!((float(&id.std_dev) - 57_735.17).abs() < 1.0);
    // 200,000 values: quartiles from a sample, close to the true ones.
    let q = id.quartiles.as_ref().unwrap();
    assert!(q.estimated);
    let median = float(&Some(q.median.clone()));
    assert!((median - 100_000.0).abs() < 2_000.0, "{median}");
    let name = &stats[1];
    assert_eq!(name.nulls, 50_000);
    assert_eq!(name.distinct, Some(3));
    assert!(
        name.min.is_none() && name.max.is_none(),
        "text has no range"
    );
    assert!(name.mean.is_none() && name.std_dev.is_none() && name.quartiles.is_none());
    let lengths = name.text_lengths.as_ref().unwrap();
    assert_eq!((lengths.min, lengths.max, lengths.mean), (1, 1, 1.0));
    assert!(id.top_values.is_empty(), "every id is there once");
    let counts: Vec<u64> = name.top_values.iter().map(|t| t.count).collect();
    assert_eq!(counts.iter().sum::<u64>(), 150_000);
    assert_eq!(text(&Some(name.top_values[0].value.clone())), "b");
    assert_eq!(stats[2].nulls, 200_000);
    assert!(stats[2].min.is_none());

    // Without extras they aren't computed; exact mode counts every
    // value and gives the true quartiles.
    let options = StatsOptions {
        exact: true,
        ..StatsOptions::default()
    };
    let exact = StatsJob::new(pipeline(200_000), vec![])
        .unwrap()
        .with_options(options)
        .run(&mut |_| true)
        .unwrap();
    let (id, name) = (&exact[0], &exact[1]);
    assert_eq!((id.distinct, id.distinct_estimated), (Some(200_000), false));
    let q = id.quartiles.as_ref().unwrap();
    assert!(!q.estimated);
    let quartile = |v: &ArrayRef| float(&Some(v.clone()));
    assert_eq!(
        (quartile(&q.low), quartile(&q.median), quartile(&q.high)),
        (49_999.75, 99_999.5, 149_999.25)
    );
    assert_eq!(name.distinct, Some(3));
    assert!(name.text_lengths.is_none() && name.top_values.is_empty());
    assert!(id.distribution.is_none());
    assert_eq!(
        (id.mean.clone(), id.min.clone()),
        (stats[0].mean.clone(), stats[0].min.clone())
    );
}

fn float(value: &Option<ArrayRef>) -> f64 {
    use arrow::array::AsArray;
    let value = value.as_ref().unwrap();
    value
        .as_primitive::<arrow::datatypes::Float64Type>()
        .value(0)
}

#[test]
fn dates_times_and_text() {
    use arrow::array::{Date32Array, TimestampSecondArray};
    let schema = Arc::new(Schema::new(vec![
        Field::new("day", DataType::Date32, true),
        Field::new(
            "at",
            DataType::Timestamp(arrow::datatypes::TimeUnit::Second, None),
            true,
        ),
        Field::new("word", DataType::Utf8, true),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            // 1970-01-01, -03, -05 and a null.
            Arc::new(Date32Array::from(vec![Some(0), Some(2), Some(4), None])),
            Arc::new(TimestampSecondArray::from(vec![0, 60, 120, 180])),
            Arc::new(StringArray::from(vec![
                Some("añb"),
                Some(""),
                None,
                Some("abcdef"),
            ])),
        ],
    )
    .unwrap();
    let frame = DataFrame::from_batches(schema, vec![batch]).unwrap();
    let stats = StatsJob::new(frame, vec![])
        .unwrap()
        .with_options(StatsOptions::ALL)
        .run(&mut |_| true)
        .unwrap();
    let text = |v: &Option<ArrayRef>| array_value_to_string(v.as_ref().unwrap(), 0).unwrap();
    assert_eq!(text(&stats[0].mean), "1970-01-03");
    assert_eq!(
        stats[0].std_dev.as_ref().unwrap().data_type(),
        &DataType::Duration(arrow::datatypes::TimeUnit::Second)
    );
    // Two days, in seconds.
    assert_eq!(text(&stats[0].std_dev), "PT172800S");
    assert_eq!(text(&stats[1].mean), "1970-01-01T00:01:30");
    let q = stats[0].quartiles.as_ref().unwrap();
    let one = |v: &ArrayRef| text(&Some(v.clone()));
    assert_eq!(
        (one(&q.low), one(&q.median), q.estimated),
        ("1970-01-02".into(), "1970-01-03".into(), false)
    );
    let lengths = stats[2].text_lengths.as_ref().unwrap();
    assert_eq!(
        (lengths.min, lengths.max, lengths.mean),
        (0, 6, 3.0),
        "characters, not bytes"
    );
    let json = to_json(&stats).unwrap();
    assert!(json.contains(r#""mean": "1970-01-03""#), "{json}");
}

#[test]
fn huge_floats_keep_a_mean() {
    use arrow::array::Float64Array;
    let schema = Arc::new(Schema::new(vec![Field::new("x", DataType::Float64, true)]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![Arc::new(Float64Array::from(vec![
            f64::MAX,
            f64::MAX,
            -f64::MAX,
        ]))],
    )
    .unwrap();
    let frame = DataFrame::from_batches(schema, vec![batch]).unwrap();
    let stats = StatsJob::new(frame, vec![])
        .unwrap()
        .run(&mut |_| true)
        .unwrap();
    let mean = float(&stats[0].mean);
    assert!((mean - f64::MAX / 3.0).abs() / f64::MAX < 1e-12, "{mean}");
}

#[test]
fn unknown_column_and_cancel() {
    assert!(StatsJob::new(pipeline(10), vec!["nope".into()]).is_err());
    let job = StatsJob::new(pipeline(200_000), vec!["id".into()]).unwrap();
    assert!(matches!(job.run(&mut |_| false), Err(Error::Cancelled)));
}

#[test]
fn quick_stats_agree_with_a_full_pass() {
    use parquet::arrow::arrow_reader::{ArrowReaderMetadata, ArrowReaderOptions};
    let dir = veta_testkit::TempDir::new();
    let path = dir.join("m.parquet");
    veta_testkit::fixtures::mixed_settings(&path);
    let file = std::fs::File::open(&path).unwrap();
    let reader = ArrowReaderMetadata::load(&file, ArrowReaderOptions::new()).unwrap();
    let quick = |column| quick_stats(reader.metadata(), reader.schema(), column);
    let frame = crate::read_parquet(&path, false).unwrap();
    let full = StatsJob::new(frame, vec![])
        .unwrap()
        .run(&mut |_| true)
        .unwrap();
    for (column, stats) in ["id", "name", "flag"]
        .iter()
        .zip([&full[0], &full[1], &full[3]])
    {
        let quick = quick(column).unwrap();
        assert_eq!(
            (quick.count, quick.nulls, &quick.min, &quick.max),
            (stats.count, stats.nulls, &stats.min, &stats.max),
            "{column}"
        );
    }
    assert!(quick("name").unwrap().min.is_none());
    assert!(full[3].max.is_none(), "booleans have no range");
    // Written without statistics.
    assert!(quick("score").is_none());
}

/// Exact statistics of more numbers than fit memory sort them on disk
/// and give what they give in memory; the sort can be cancelled.
#[test]
fn exact_statistics_on_disk() {
    let options = StatsOptions {
        exact: true,
        distribution: true,
        ..StatsOptions::default()
    };
    let run = |progress: &mut dyn FnMut(f32) -> bool| {
        StatsJob::new(pipeline(200_000), vec!["id".into()])
            .unwrap()
            .with_options(options)
            .run(progress)
    };
    let limits = crate::memory::TestLimits::new(None);
    let in_memory = run(&mut |_| true).unwrap();
    limits.set(Some((64 * 1024, 16 * 1024)));
    let on_disk = run(&mut |_| true).unwrap();
    // Cancelled once the column is read, while its numbers are sorted.
    let cancelled = run(&mut |f| f < 0.95);
    drop(limits);
    assert!(matches!(cancelled, Err(Error::Cancelled)));
    let (a, b) = (&in_memory[0], &on_disk[0]);
    let quartiles = |q: &Quartiles| [&q.low, &q.median, &q.high].map(|v| float(&Some(v.clone())));
    assert_eq!(
        quartiles(a.quartiles.as_ref().unwrap()),
        quartiles(b.quartiles.as_ref().unwrap())
    );
    assert_eq!(a.distribution, b.distribution);
    assert!(b.distribution.is_some());
}
