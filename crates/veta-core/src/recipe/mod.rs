//! Recipes: a frame's steps saved as readable JSON, to apply to other
//! files (decision 96). One entry per step, named after its
//! [`DataFrame`] method; formulas and filters as formula text:
//!
//! ```json
//! {
//!   "format": "veta-recipe",
//!   "version": 2,
//!   "name": "sales",
//!   "created_with": "veta 1.0.0",
//!   "source_file": "sales.parquet",
//!   "steps": [
//!     { "rename": { "names": [["name", "label"]] } },
//!     { "filter": { "condition": "[amount] > 100 AND [region] <> \"EU\"" } },
//!     { "apply_formula": { "name": "net", "formula": "[amount] * (1 - [discount])" } },
//!     { "sort": { "keys": [["net", "desc"]] } },
//!     "reverse"
//!   ]
//! }
//! ```
//!
//! The steps are those after the frame's last source (the file it read);
//! applying them adds them in order to another frame. Version 1 recipes
//! (the old steps) are not read.

mod op;
mod text;

use std::path::Path;

use serde::{Deserialize, Serialize};

pub(crate) use op::value_text;
pub use op::{Cell, FillWith, Op};

use crate::error::{Result, invalid};
use crate::frame::DataFrame;

/// Marks a JSON file as a recipe.
const FORMAT: &str = "veta-recipe";
/// The version written and read.
const VERSION: u32 = 2;

/// Steps to apply to a frame, with what describes them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recipe {
    format: String,
    version: u32,
    #[serde(default)]
    pub name: String,
    /// The program that wrote it (`veta 1.0.0`).
    #[serde(default)]
    pub created_with: String,
    /// The file the steps were made on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_file: Option<String>,
    #[serde(default)]
    pub steps: Vec<Op>,
}

/// `df` with `steps` added in order; the first that fails stops it, naming
/// the step (from 1).
pub fn apply_steps(df: &DataFrame, steps: &[Op]) -> Result<DataFrame> {
    let mut df = df.clone();
    for (i, op) in steps.iter().enumerate() {
        df = op
            .apply(&df)
            .map_err(|e| invalid!(RecipeStep, step = i + 1; cause = e))?;
    }
    Ok(df)
}

impl Recipe {
    /// A recipe of `steps`.
    pub fn new(name: &str, steps: Vec<Op>) -> Self {
        Recipe {
            format: FORMAT.into(),
            version: VERSION,
            name: name.to_owned(),
            created_with: format!("veta {}", crate::version::VERSION),
            source_file: None,
            steps,
        }
    }

    /// The steps of `df` after its last source, which names the source
    /// file.
    pub fn of(df: &DataFrame, name: &str) -> Result<Self> {
        let ops = df.ops()?;
        let last = ops.iter().rposition(Op::is_source);
        let source_file = last.and_then(|i| match &ops[i] {
            Op::ReadParquet { path } | Op::ReadCsv { path, .. } | Op::ReadJson { path } => {
                path.file_name().map(|n| n.to_string_lossy().into_owned())
            }
            _ => None,
        });
        let steps = ops[last.map_or(0, |i| i + 1)..].to_vec();
        Ok(Recipe {
            source_file,
            ..Recipe::new(name, steps)
        })
    }

    /// `df` with the steps added in order; the first that fails stops it,
    /// naming the step (from 1).
    pub fn apply(&self, df: &DataFrame) -> Result<DataFrame> {
        apply_steps(df, &self.steps)
    }

    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self).map_err(|e| invalid!(Recipe, error = e))
    }

    pub fn from_json(text: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Header {
            #[serde(default)]
            format: String,
            #[serde(default)]
            version: u32,
        }
        let header: Header = serde_json::from_str(text).map_err(|e| invalid!(Recipe, error = e))?;
        if header.format != FORMAT {
            return Err(invalid!(NotARecipe));
        }
        if header.version != VERSION {
            return Err(invalid!(RecipeVersion, version = header.version));
        }
        serde_json::from_str(text).map_err(|e| invalid!(Recipe, error = e))
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        std::fs::write(path, self.to_json()?)?;
        Ok(())
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_json(&std::fs::read_to_string(path)?)
    }
}

#[cfg(test)]
mod tests;
