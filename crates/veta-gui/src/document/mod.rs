//! Open documents: a lazy [`DataFrame`] with history, where it is saved,
//! and whether its steps have run. Changes go through [`Command`]s
//! (`commands.rs`); steps that need their whole input run in the
//! background ([`ComputeJob`], `jobs.rs`).

mod commands;
mod filter;
mod jobs;
mod workbook;

#[cfg(test)]
mod tests;

use std::ops::Range;
use std::path::{Path, PathBuf};

use veta_core::DataFrame;
use veta_core::arrow::datatypes::SchemaRef;
use veta_core::arrow::record_batch::RecordBatch;
use veta_core::error::{ErrorCode, Invalid};
use veta_core::model::{FileInfo, FileMetadata};
use veta_core::recipe::Op;
use veta_core::source::SourceMode;
use veta_core::{CastOptions, Error, OnError, Result, WriterSettings};

pub(crate) use commands::{Command, is_positional};
pub(crate) use filter::{Condition, Filter, FilterOp};
pub(crate) use jobs::{ComputeJob, MemoryJob, SaveJob, Saved, run_with_progress};
pub(crate) use workbook::{DocumentId, Workbook};

/// Whether a document's steps have all run, one is running, or one is
/// broken.
#[derive(Debug, Clone)]
pub(crate) enum Status {
    Ready,
    /// Step `step` (counted from 0, after the source) needs its whole input
    /// and runs in the background.
    Computing {
        step: usize,
    },
    /// Step `step` doesn't fit its input, or failed when it ran.
    Broken {
        step: usize,
        error: Error,
    },
}

impl Status {
    pub(crate) fn is_ready(&self) -> bool {
        matches!(self, Status::Ready)
    }
}

/// One open file (or a new, unsaved one): the frame of its data and steps.
#[derive(Debug)]
pub(crate) struct Document {
    /// Where it is saved (the file it was opened from, until saved
    /// elsewhere).
    path: Option<PathBuf>,
    /// Name shown until first saved: the file the data was imported from,
    /// or e.g. `Untitled 2`.
    imported: Option<String>,
    /// Lazy, with history.
    frame: DataFrame,
    /// Steps of the frame that make the data (the source, the settings it
    /// started with): not shown, and not undone.
    base: usize,
    /// The frame as last opened or saved; `None` if never saved.
    saved: Option<DataFrame>,
    /// The steps after `base`, as shown.
    steps: Vec<Op>,
    /// Bumped whenever the data shown may have changed.
    revision: u64,
    /// A cast just added with an error column, whose values are counted.
    error_check: Option<ErrorCheck>,
}

/// A cast added last with an error column: the frame after it, and the
/// column. When no value failed, the column is dropped (decision 102).
#[derive(Debug, Clone)]
struct ErrorCheck {
    frame: DataFrame,
    column: String,
}

/// An [`Error::Invalid`] with `code`.
pub(crate) fn invalid(code: ErrorCode, args: Vec<(&'static str, String)>) -> Error {
    Error::Invalid(Invalid {
        code,
        args,
        cause: None,
    })
}

impl Document {
    /// A document over `frame` (its steps make the data).
    fn over(frame: DataFrame, path: Option<PathBuf>, imported: Option<String>) -> Self {
        let frame = frame.without_progress().lazy().with_history(true);
        Self {
            path,
            imported,
            base: frame.num_steps(),
            saved: None,
            steps: Vec::new(),
            revision: 0,
            error_check: None,
            frame,
        }
    }

    /// Opens a Parquet file read as needed, so its first rows show at
    /// once; [`Self::memory_job`] reads it into memory after, if it fits.
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let frame = veta_core::read_parquet(path, true)?;
        let mut doc = Self::over(frame, Some(path.to_owned()), None);
        doc.saved = Some(doc.frame.clone());
        Ok(doc)
    }

    /// Reading the file the document's data is read from as needed into
    /// memory (it is used from there once read); `None` when there is none.
    pub(crate) fn memory_job(&self) -> Option<MemoryJob> {
        (self.path.is_some() && self.source_mode() == SourceMode::Paged).then(|| MemoryJob {
            frame: self.frame.clone(),
        })
    }

    /// A new, unsaved document holding data imported from `path` (read by
    /// `frame`).
    pub(crate) fn imported(path: &Path, frame: DataFrame) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Self::over(frame, None, Some(name))
    }

    /// A new, blank document shown as `name` until it is saved.
    pub(crate) fn untitled(name: String) -> Self {
        let mut doc = Self::over(DataFrame::new(), None, Some(name));
        doc.saved = Some(doc.frame.clone());
        doc
    }

    /// Sets the writer settings of a new or imported document, e.g. from the
    /// user's defaults: part of how it starts, not a change.
    pub(crate) fn set_initial_writer_settings(&mut self, settings: WriterSettings) {
        let unchanged = self.saved.as_ref().is_some_and(|s| s.is_same(&self.frame));
        if let Ok(frame) = self.frame.with_history(false).set_writer_settings(settings) {
            self.frame = frame.with_history(true);
            self.base = self.frame.num_steps();
            self.refresh_steps();
            if unchanged {
                self.saved = Some(self.frame.clone());
            }
        }
    }

    /// Where the document is saved, if it has been.
    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Its file name, or the name it was imported or created with;
    /// `untitled` for one without.
    pub(crate) fn title_or(&self, untitled: &str) -> String {
        self.path
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned())
            .or_else(|| self.imported.clone())
            .unwrap_or_else(|| untitled.to_owned())
    }

    /// Whether there are changes since it was opened or saved.
    pub(crate) fn is_modified(&self) -> bool {
        !self.saved.as_ref().is_some_and(|s| s.is_same(&self.frame))
    }

    /// Changes whenever the data may have changed (edits, undo, computed
    /// steps, saving), to tell when derived results are stale.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn bump_revision(&mut self) {
        self.revision += 1;
    }

    /// Makes `frame` the document's, after a change.
    fn set_frame(&mut self, frame: DataFrame) {
        self.frame = frame;
        self.revision += 1;
        self.refresh_steps();
    }

    fn refresh_steps(&mut self) {
        self.steps = self
            .frame
            .ops()
            .map(|ops| ops.into_iter().skip(self.base).collect())
            .unwrap_or_default();
    }

    /// The steps after the data's source, as shown.
    pub(crate) fn steps(&self) -> &[Op] {
        &self.steps
    }

    /// The frame step of shown step `step`.
    fn frame_step(&self, step: usize) -> usize {
        self.base + step
    }

    pub(crate) fn status(&self) -> Status {
        if let Some((step, error)) = self.frame.broken_step() {
            return Status::Broken {
                step: step.saturating_sub(self.base),
                error,
            };
        }
        match self.frame.pending_step() {
            Some(step) => Status::Computing {
                step: step.saturating_sub(self.base),
            },
            None => Status::Ready,
        }
    }

    /// Steps whose output can be read now: up to the first that hasn't run
    /// or is broken.
    pub(crate) fn evaluated_steps(&self) -> usize {
        match self.status() {
            Status::Ready => self.steps.len(),
            Status::Computing { step } | Status::Broken { step, .. } => step,
        }
    }

    /// The frame after the first `steps` steps (0: the source data), at
    /// most those evaluated.
    pub(crate) fn frame_at(&self, steps: usize) -> DataFrame {
        let steps = steps.min(self.evaluated_steps());
        if steps == self.steps.len() {
            return self.frame.with_history(false);
        }
        match self.base + steps {
            0 => DataFrame::new(),
            n => self
                .frame
                .at_step(n - 1)
                .unwrap_or_else(|_| DataFrame::new()),
        }
    }

    /// The frame shown: after the evaluated steps.
    pub(crate) fn reader(&self) -> DataFrame {
        self.frame_at(self.evaluated_steps())
    }

    /// Rows, nulls, min and max of `column` (after all steps) from the
    /// file's footer, while the steps keep its values; read at once.
    pub(crate) fn footer_stats(&self, column: &str) -> Option<veta_core::stats::ColumnStats> {
        self.frame.footer_stats(column)
    }

    /// Columns after all steps (planned, whether run or not).
    pub(crate) fn schema(&self) -> SchemaRef {
        self.frame.schema()
    }

    pub(crate) fn num_columns(&self) -> usize {
        self.frame.num_columns()
    }

    /// Rows after the evaluated steps.
    pub(crate) fn num_rows(&self) -> usize {
        self.reader().num_rows().unwrap_or(0)
    }

    /// Rows `range` (up to the last) after the evaluated steps.
    pub(crate) fn read(&self, range: Range<usize>) -> Result<RecordBatch> {
        self.reader().rows(range)
    }

    pub(crate) fn schema_at(&self, steps: usize) -> Option<SchemaRef> {
        Some(self.frame_at(steps).schema())
    }

    pub(crate) fn num_rows_at(&self, steps: usize) -> Option<usize> {
        self.frame_at(steps).num_rows().ok()
    }

    pub(crate) fn read_at(&self, steps: usize, range: Range<usize>) -> Result<RecordBatch> {
        self.frame_at(steps).rows(range)
    }

    /// Whether the data is read from its file as needed.
    pub(crate) fn source_mode(&self) -> SourceMode {
        self.frame.source_mode()
    }

    pub(crate) fn file_info(&self) -> Option<FileInfo> {
        self.frame.file_info()
    }

    pub(crate) fn metadata(&self) -> FileMetadata {
        self.frame.metadata()
    }

    pub(crate) fn writer_settings(&self) -> WriterSettings {
        self.frame.writer_settings()
    }

    pub(crate) fn can_undo(&self) -> bool {
        self.frame.can_undo()
    }

    pub(crate) fn can_redo(&self) -> bool {
        self.frame.can_redo()
    }

    /// Undoes the last change; `false` if there was none.
    pub(crate) fn undo(&mut self) -> bool {
        match self.frame.undo() {
            Ok(frame) => {
                self.set_frame(frame);
                true
            }
            Err(_) => false,
        }
    }

    /// Redoes the last undone change; `false` if there was none.
    pub(crate) fn redo(&mut self) -> bool {
        match self.frame.redo() {
            Ok(frame) => {
                self.set_frame(frame);
                true
            }
            Err(_) => false,
        }
    }

    /// The output after all steps, to export: an error while a step is
    /// broken or computing.
    pub(crate) fn output(&self) -> Result<DataFrame> {
        match self.status() {
            Status::Ready => Ok(self.frame.with_history(false)),
            Status::Computing { .. } => Err(invalid(ErrorCode::StepsComputing, vec![])),
            Status::Broken { step, error } => Err(Error::Invalid(Invalid {
                code: ErrorCode::StepHasError,
                args: vec![("step", (step + 1).to_string())],
                cause: Some(std::sync::Arc::new(error)),
            })),
        }
    }

    /// Prepares writing the document to `target`, or to its own path when
    /// `None`. Run it (on another thread), then pass what it returns to
    /// [`Document::finish_save`].
    pub(crate) fn save_job(&self, target: Option<PathBuf>) -> Result<SaveJob> {
        let target = target
            .or_else(|| self.path.clone())
            .ok_or_else(|| invalid(ErrorCode::NoSavePath, vec![]))?;
        if let Status::Broken { .. } = self.status() {
            self.output()?;
        }
        if self.num_columns() == 0 {
            return Err(invalid(ErrorCode::NoColumnsToSave, vec![]));
        }
        Ok(SaveJob {
            frame: self.frame.clone(),
            target,
        })
    }

    /// Updates the document after its save job succeeded.
    pub(crate) fn finish_save(&mut self, saved: Saved) {
        self.revision += 1;
        self.saved = Some(saved.frame);
        self.path = Some(saved.target);
    }

    /// The step running in the background next, if a step needs its whole
    /// input.
    pub(crate) fn compute_job(&self) -> Option<ComputeJob> {
        let Status::Computing { step } = self.status() else {
            return None;
        };
        let frame = self.frame.at_step(self.frame_step(step)).ok()?;
        Some(ComputeJob {
            frame,
            step,
            count: None,
        })
    }

    /// Counts the error column of the cast just added, if it has one, once
    /// its steps have run ([`Self::check_job`]).
    pub(crate) fn check_errors(&mut self) {
        self.error_check = match self.steps.last() {
            Some(Op::Cast {
                column, options, ..
            }) if options.on_error == OnError::ErrorColumn => Some(ErrorCheck {
                frame: self.frame.clone(),
                // As the core names it.
                column: format!("{column} errors"),
            }),
            _ => None,
        };
    }

    /// Counting the error column of the cast just added, while the
    /// document is still as the cast left it and its steps have run.
    pub(crate) fn check_job(&self) -> Option<ComputeJob> {
        let check = self.error_check.as_ref()?;
        if !self.wants_check(&check.frame) || !self.status().is_ready() {
            return None;
        }
        Some(ComputeJob {
            frame: check.frame.with_history(false),
            step: self.steps.len().checked_sub(1)?,
            count: Some(check.column.clone()),
        })
    }

    /// Forgets the error column's count (it failed or was cancelled): the
    /// column stays.
    pub(crate) fn drop_check(&mut self) {
        self.error_check = None;
    }

    /// Whether the count of `frame`'s error column is still wanted.
    pub(crate) fn wants_check(&self, frame: &DataFrame) -> bool {
        self.error_check
            .as_ref()
            .is_some_and(|c| c.frame.is_same(&self.frame) && frame.is_same(&c.frame))
    }

    /// Takes the count of the error column: with no values, the cast
    /// fails on such values instead, as part of the same change (undone
    /// with it). Returns the column and the count when it is kept.
    pub(crate) fn settle_check(&mut self, values: u64) -> Option<(String, u64)> {
        let check = self.error_check.take()?;
        if !check.frame.is_same(&self.frame) {
            return None;
        }
        if values > 0 {
            return Some((check.column, values));
        }
        if let Some(Op::Cast {
            column,
            to,
            options,
        }) = self.steps.last().cloned()
        {
            let options = CastOptions {
                on_error: OnError::Fail,
                ..options
            };
            let step = Op::Cast {
                column,
                to,
                options,
            };
            if let Ok(frame) = self.frame.undo().and_then(|f| step.apply(&f)) {
                self.set_frame(frame);
            }
        }
        None
    }

    /// Whether the job computing `job_frame` (through `step`) still
    /// computes this document's steps; it may have finished already.
    pub(crate) fn wants(&self, job_frame: &DataFrame, step: usize) -> bool {
        step < self.steps.len()
            && self
                .frame
                .at_step(self.frame_step(step))
                .is_ok_and(|f| f.is_same(job_frame))
    }
}
