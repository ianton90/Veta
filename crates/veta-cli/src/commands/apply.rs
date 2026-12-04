//! `apply`: run a recipe on a file.

use std::io::Write;
use std::path::Path;

use veta_core::recipe::Recipe;

use super::*;
use crate::Error;

/// Applies a recipe's steps to `file` and saves the result. A step that
/// fails stops it, naming the step, before anything is written.
pub fn apply(
    recipe: &Path,
    file: &Path,
    output: &Output,
    out: &mut impl Write,
) -> Result<(), Error> {
    let recipe = Recipe::load(recipe)?;
    let count = recipe.steps.len();
    edit(file, output, &mut std::io::sink(), |df| {
        Ok(recipe.apply(&df)?)
    })?;
    let target = output.output.as_deref().unwrap_or(file);
    writeln!(out, "Applied {count} steps; saved {}", target.display())?;
    Ok(())
}
