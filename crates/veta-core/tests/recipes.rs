//! Recipes: steps saved on one file and applied to another.

#![allow(clippy::unwrap_used)] // Tests.

use veta_core::display::format_batch;
use veta_core::expr::col;
use veta_core::recipe::Recipe;
use veta_core::{DataFrame, Invalid, Order, WriterSettings, read_parquet};
use veta_testkit::{TempDir, fixtures};

fn all(frame: &DataFrame) -> Vec<Vec<Option<String>>> {
    format_batch(&frame.rows(0..frame.num_rows().unwrap()).unwrap()).unwrap()
}

fn steps(frame: &DataFrame) -> DataFrame {
    frame
        .rename([("name", "label")])
        .unwrap()
        .apply_formula("double", col("id") * 2, Invalid::Nan)
        .unwrap()
        .move_column("double", 1)
        .unwrap()
        .filter(col("flag").equals(true))
        .unwrap()
        .sort([("score", Order::Desc)], false)
        .unwrap()
}

#[test]
fn recipe_from_one_file_applies_to_another() {
    let dir = TempDir::new();
    let path = dir.join("mixed.parquet");
    fixtures::mixed_settings(&path);
    // The other file: same columns, different rows.
    let other_path = dir.join("other.parquet");
    read_parquet(&path, false)
        .unwrap()
        .drop_rows(0..137)
        .unwrap()
        .write_parquet(&other_path, &WriterSettings::default())
        .unwrap();

    let frame = steps(&read_parquet(&path, false).unwrap());
    let recipe = Recipe::of(&frame, "tidy").unwrap();
    assert_eq!(recipe.source_file.as_deref(), Some("mixed.parquet"));
    let recipe_path = dir.join("tidy.json");
    recipe.save(&recipe_path).unwrap();

    for lazy in [false, true] {
        let recipe = Recipe::load(&recipe_path).unwrap();
        assert_eq!(recipe.steps.len(), 5);
        let other = read_parquet(&other_path, lazy).unwrap();
        let target = recipe.apply(&other).unwrap();
        assert_eq!(target.broken_step().map(|(i, _)| i), None);
        let by_hand = steps(&other);
        assert_eq!(all(&target), all(&by_hand));
        assert!(target.num_rows().unwrap() < frame.num_rows().unwrap());
    }
}

#[test]
fn recipe_on_a_file_without_its_columns_breaks() {
    let dir = TempDir::new();
    let path = dir.join("mixed.parquet");
    fixtures::mixed_settings(&path);
    let frame = steps(&read_parquet(&path, false).unwrap());
    let text = Recipe::of(&frame, "").unwrap().to_json().unwrap();

    let other_path = dir.join("large.parquet");
    fixtures::large(&other_path, 100, 50);
    let other = read_parquet(&other_path, false).unwrap();
    let applied = Recipe::from_json(&text).and_then(|recipe| recipe.apply(&other));
    assert!(applied.is_err(), "a missing column is reported");
    assert!(Recipe::from_json("{\"format\": \"other\"}").is_err());
}
