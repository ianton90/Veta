//! Reading a Parquet file.

use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;

use parquet::arrow::arrow_reader::{ArrowReaderMetadata, ArrowReaderOptions};
use parquet::file::metadata::PageIndexPolicy;

use crate::error::Result;
use crate::files::parquet::{check_row_counts, file_info, file_metadata, writer_settings};
use crate::memory::{budget, page_cache};
use crate::plan::{Context, Effect, FileSettings, Node, Planned, Step};
use crate::recipe::Op;
use crate::source::{DataSource, PagedSource};

/// Reads a Parquet file.
#[derive(Debug)]
pub(crate) struct ReadParquet {
    pub(crate) path: PathBuf,
}

impl Step for ReadParquet {
    fn op(&self) -> Result<Op> {
        Ok(Op::ReadParquet {
            path: self.path.clone(),
        })
    }

    /// Reads the footer, and the whole file unless `lazy` or it decodes to
    /// more than the memory budget (it is then read as needed, and can be
    /// read into memory later: [`DataSource::load_into_memory`]).
    fn plan(&self, _input: &Arc<Node>, context: &Context) -> Result<Planned> {
        let file = File::open(&self.path)?;
        let file_size = file.metadata()?.len();
        let options = ArrowReaderOptions::new().with_page_index_policy(PageIndexPolicy::Optional);
        let metadata = ArrowReaderMetadata::load(&file, options)?;
        let footer = metadata.metadata().clone();
        check_row_counts(&footer)?;
        let schema = metadata.schema().clone();
        let data = PagedSource::new(file, metadata, page_cache(budget())).with_path(&self.path);
        if !context.lazy {
            data.load_into_memory(context.progress.as_ref())?;
        }
        let data: Arc<dyn DataSource> = Arc::new(data);
        Ok(Planned {
            schema,
            effect: Effect::Data(data),
            file: Some(FileSettings {
                metadata: file_metadata(&footer),
                writer: writer_settings(&footer),
                info: Some(file_info(&footer, file_size)),
                report: None,
                footer: Some(footer.clone()),
            }),
        })
    }
}
