//! Writing a frame to a file. Each file is written to a temporary file
//! next to it, renamed into place when complete.

use std::path::Path;

use super::DataFrame;
use crate::error::{Result, invalid};
use crate::files::convert::{CsvExportOptions, ExportFormat, ImportReport, write_export};
use crate::files::parquet::write_batches;
use crate::files::replace::Replacement;
use crate::model::{FileInfo, FileMetadata, KeyValue, WriterSettings};
use crate::ops::{SetMetadata, SetWriterSettings};
use crate::plan::Task;

impl DataFrame {
    /// The writer settings of the Parquet file read last (the defaults for
    /// other sources), to write it back alike.
    pub fn writer_settings(&self) -> WriterSettings {
        self.node.file.writer.clone()
    }

    /// The metadata a Parquet file is written with: that of the file read
    /// last, as changed by [`Self::set_metadata`].
    pub fn metadata(&self) -> FileMetadata {
        self.node.file.metadata.clone()
    }

    /// The layout of the Parquet file read last (sizes, row groups).
    pub fn file_info(&self) -> Option<FileInfo> {
        self.node.file.info.clone()
    }

    /// What reading the CSV file read last found: values that didn't fit
    /// their column's type, and what became of them.
    pub fn import_report(&self) -> Option<ImportReport> {
        self.node.file.report.clone()
    }

    /// With this metadata, for the Parquet files it writes (a step). Keys
    /// must not be empty or given twice, and the columns must exist.
    pub fn set_metadata(&self, metadata: FileMetadata) -> Result<Self> {
        check_keys(&metadata.key_value)?;
        for (column, entries) in &metadata.columns {
            if self.schema_ref().field_with_name(column).is_err() {
                return Err(invalid!(ColumnNotFound, column = column));
            }
            check_keys(entries)?;
        }
        self.then(SetMetadata(metadata))
    }

    /// With these writer settings, those [`Self::writer_settings`] gives
    /// (a step). Row groups must hold at least one row.
    pub fn set_writer_settings(&self, settings: WriterSettings) -> Result<Self> {
        if settings.max_row_group_rows == 0 {
            return Err(invalid!(RowGroupSize));
        }
        self.then(SetWriterSettings(settings))
    }

    /// Writes a Parquet file with `settings`:
    /// `df.write_parquet("out.parquet", &df.writer_settings())`.
    pub fn write_parquet(&self, path: impl AsRef<Path>, settings: &WriterSettings) -> Result<()> {
        let (replacement, file) = Replacement::create(path.as_ref())?;
        let batches = self
            .node
            .read_parallel(None, self.reporting(Task::Writing), |batches, _| {
                Ok(batches)
            })
            .flat_map(|piece| match piece {
                Ok(batches) => batches.into_iter().map(Ok).collect(),
                Err(e) => vec![Err(e)],
            });
        write_batches(
            &self.schema(),
            batches,
            &self.node.file.metadata,
            settings,
            file,
        )?;
        replacement.commit()
    }

    /// Writes a CSV file (`CsvExportOptions::default()`: commas, quotes,
    /// a header).
    pub fn write_csv(&self, path: impl AsRef<Path>, options: CsvExportOptions) -> Result<()> {
        self.export(path.as_ref(), ExportFormat::Csv(options))
    }

    /// Writes a JSON file: an array of objects.
    pub fn write_json(&self, path: impl AsRef<Path>) -> Result<()> {
        self.export(path.as_ref(), ExportFormat::JsonArray)
    }

    /// Writes a JSON lines file: one object per line.
    pub fn write_ndjson(&self, path: impl AsRef<Path>) -> Result<()> {
        self.export(path.as_ref(), ExportFormat::JsonLines)
    }

    fn export(&self, path: &Path, format: ExportFormat) -> Result<()> {
        let (replacement, file) = Replacement::create(path)?;
        if let Some(progress) = &self.progress {
            progress.start(Task::Writing, 0);
        }
        let mut report = |fraction| match &self.progress {
            Some(progress) => progress.set_fraction(fraction),
            None => true,
        };
        write_export(&self.node, file, &format, &mut report)?;
        replacement.commit()
    }
}

/// Keys that are not empty, each once.
fn check_keys(entries: &[KeyValue]) -> Result<()> {
    for (i, kv) in entries.iter().enumerate() {
        if kv.key.trim().is_empty() {
            return Err(invalid!(MetadataKeyEmpty));
        }
        if entries[..i].iter().any(|other| other.key == kv.key) {
            return Err(invalid!(MetadataKeyTwice, key = kv.key));
        }
    }
    Ok(())
}
