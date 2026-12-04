//! Changing what a Parquet file is written with: its metadata and writer
//! settings. The data passes through unchanged.

use std::sync::Arc;

use crate::error::Result;
use crate::model::{FileMetadata, WriterSettings};
use crate::plan::{Context, Effect, FileSettings, Node, Planned, Step};
use crate::recipe::Op;

/// The input with this file metadata.
#[derive(Debug)]
pub(crate) struct SetMetadata(pub(crate) FileMetadata);

/// The input with these writer settings.
#[derive(Debug)]
pub(crate) struct SetWriterSettings(pub(crate) WriterSettings);

/// The input as it is, with the file settings `change` makes of its own.
fn unchanged(input: &Arc<Node>, change: impl FnOnce(&mut FileSettings)) -> Planned {
    let mut file = input.file.as_ref().clone();
    change(&mut file);
    Planned {
        schema: input.schema().clone(),
        effect: Effect::Columns((0..input.schema().fields().len()).collect()),
        file: Some(file),
    }
}

impl Step for SetMetadata {
    fn op(&self) -> Result<Op> {
        Ok(Op::SetMetadata {
            metadata: self.0.clone(),
        })
    }

    fn plan(&self, input: &Arc<Node>, _context: &Context) -> Result<Planned> {
        Ok(unchanged(input, |file| file.metadata = self.0.clone()))
    }
}

impl Step for SetWriterSettings {
    fn op(&self) -> Result<Op> {
        Ok(Op::SetWriterSettings {
            settings: self.0.clone(),
        })
    }

    fn plan(&self, input: &Arc<Node>, _context: &Context) -> Result<Planned> {
        Ok(unchanged(input, |file| file.writer = self.0.clone()))
    }
}
