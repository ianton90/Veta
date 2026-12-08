//! The function library: grouping, search, every example's result, and
//! inserting into the formula.

use std::sync::Arc;

use veta_core::arrow::array::{Int64Array, RecordBatch};
use veta_core::arrow::datatypes::{DataType, Field, Schema, SchemaRef};

use super::*;
use crate::i18n::FALLBACK;

const LANGUAGES: [&str; 2] = ["en-GB", "es-ES"];

/// The groups described so far (#234).
const DESCRIBED: [&str; 4] = ["", "math", "text", "date"];

fn schema() -> SchemaRef {
    Arc::new(Schema::new(vec![Field::new("one", DataType::Int64, true)]))
}

/// `formula`'s value as the grid shows it, over one row.
fn result(formula: &str) -> Result<String, String> {
    let schema = schema();
    let batch = RecordBatch::try_new(schema.clone(), vec![Arc::new(Int64Array::from(vec![1]))])
        .map_err(|e| e.to_string())?;
    let expr = veta_core::expr::parse(formula, &schema).map_err(|e| e.to_string())?;
    let values = veta_core::DataFrame::from_batches(schema, vec![batch])
        .and_then(|f| f.apply_formula("r", expr, veta_core::Invalid::Nan))
        .and_then(|f| f.column("r")?.values())
        .map_err(|e| e.to_string())?;
    let out = RecordBatch::try_from_iter([("r", values)]).map_err(|e| e.to_string())?;
    let rows = veta_core::display::format_batch(&out).map_err(|e| e.to_string())?;
    Ok(rows[0][0].clone().unwrap_or_else(|| "null".into()))
}

#[test]
fn main_groups_are_described_in_every_language() {
    let translations = Translations::load(FALLBACK);
    let entries = entries();
    for language in LANGUAGES {
        for entry in entries.iter().filter(|e| DESCRIBED.contains(&e.module)) {
            let tag = entry.tag();
            assert!(
                translations.text(&tag, language).is_some(),
                "{language} {tag}"
            );
            let example = format!("{tag}_EX");
            assert!(
                translations.text(&example, language).is_some(),
                "{language} {example}"
            );
        }
    }
    // No text for a function that isn't there.
    let tags: Vec<String> = entries.iter().map(Entry::tag).collect();
    for tag in translations.tags() {
        // Tags of the library: ST, then FN.
        let Some(("ST", rest)) = tag.split_once("_FN_") else {
            continue;
        };
        if ["GROUP_", "SEARCH", "NONE_FOUND"]
            .iter()
            .any(|p| rest.starts_with(p))
        {
            continue;
        }
        let tag = tag.strip_suffix("_EX").unwrap_or(tag);
        assert!(tags.iter().any(|t| t == tag), "{tag}");
    }
}

#[test]
fn every_example_gives_its_result() {
    let translations = Translations::load(FALLBACK);
    for language in LANGUAGES {
        for entry in entries() {
            let tag = format!("{}_EX", entry.tag());
            let Some(example) = translations.text(&tag, language) else {
                continue;
            };
            // Examples without a result (today(), now()) only parse.
            match example.split_once(" → ") {
                Some((formula, expected)) => {
                    assert_eq!(result(formula).as_deref(), Ok(expected), "{language} {tag}")
                }
                None => assert!(result(example).is_ok(), "{language} {tag}"),
            }
        }
    }
}

#[test]
fn grouped_and_searched() {
    let all = entries();
    assert_eq!(all.first().map(|e| e.module), Some(""));
    let modules: Vec<&str> = all.iter().map(|e| e.module).collect();
    let mut grouped = modules.clone();
    grouped.dedup();
    assert_eq!(grouped, GROUPS, "each group together, in order");
    let search = |words: &str| {
        let mut panel = Functions::default();
        panel.update(FunctionsMessage::Search(words.into()));
        panel
            .found()
            .into_iter()
            .map(|(e, ..)| e.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(search("SQRT"), ["sqrt"]);
    // By description, every word.
    assert!(search("square root").contains(&"sqrt"));
    // By group.
    assert!(search("date").contains(&"year"));
    assert!(search("no such function").is_empty());
}

#[test]
fn inserts_at_the_cursor() {
    use crate::dialogs::{CustomDialog, CustomMessage};
    use iced::widget::text_editor::{Action, Edit, Motion};
    use veta_core::recipe::Op;
    let mut dialog = CustomDialog::new(schema(), "n".into(), "1 + one".into(), Default::default());
    // Before "one".
    for _ in 0.."one".len() {
        dialog.update(CustomMessage::Edit(Action::Move(Motion::Left)));
    }
    let sqrt = FunctionsMessage::Insert("sqrt()".into(), 1);
    dialog.update(CustomMessage::Functions(sqrt));
    // The cursor is between the brackets.
    dialog.update(CustomMessage::Edit(Action::Edit(Edit::Insert('9'))));
    dialog.update(CustomMessage::Edit(Action::Move(Motion::Right)));
    dialog.update(CustomMessage::Edit(Action::Edit(Edit::Paste(Arc::new(
        " * ".into(),
    )))));
    let Some(Op::ApplyFormula { formula, .. }) = dialog.update(CustomMessage::Apply) else {
        panic!("no step");
    };
    assert_eq!(formula, "1 + sqrt(9) * one");
}
