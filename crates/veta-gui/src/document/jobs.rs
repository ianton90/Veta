//! Work run off the UI thread: computing a step that needs its whole input,
//! reading a file into memory, and saving.

use std::path::PathBuf;
use std::time::Duration;

use veta_core::{DataFrame, Progress, Result};

/// How often progress is reported while work runs.
const REPORT_EVERY: Duration = Duration::from_millis(50);

/// Runs `work` with a [`Progress`] on a thread, passing the progress to
/// `report` as it goes; `report` returning `false` cancels the work.
pub(crate) fn run_with_progress<T: Send>(
    work: impl FnOnce(&Progress) -> Result<T> + Send,
    report: &mut dyn FnMut(f32) -> bool,
) -> Result<T> {
    let progress = Progress::new();
    std::thread::scope(|scope| {
        let worker = {
            let progress = progress.clone();
            scope.spawn(move || work(&progress))
        };
        while !worker.is_finished() {
            std::thread::sleep(REPORT_EVERY);
            if !report(progress.fraction()) {
                progress.cancel();
            }
        }
        worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// A step of a document that needs its whole input (a sort, a filter),
/// to run in the background. What it computes is kept by the frame's
/// steps, so the document has it once the job is done.
#[derive(Debug, Clone)]
pub(crate) struct ComputeJob {
    /// The frame through the step.
    pub(crate) frame: DataFrame,
    /// The step, counted from 0 after the source.
    pub(crate) step: usize,
    /// A column whose values to count instead (a cast's error column).
    pub(crate) count: Option<String>,
}

impl ComputeJob {
    /// Runs the step (and any before it still to run), or counts the values
    /// of the column `count` names. A step's error, if it fails, is also
    /// kept by the step.
    pub(crate) fn run(&self, report: &mut dyn FnMut(f32) -> bool) -> Result<Option<u64>> {
        let frame = &self.frame;
        let count = self.count.as_deref();
        run_with_progress(
            |p| {
                let frame = frame.with_progress(p);
                match count {
                    Some(column) => frame.column(column)?.count_values().map(Some),
                    None => frame.run_pending_steps().map(|()| None),
                }
            },
            report,
        )
    }
}

/// Reading a document's file into memory, once it shows (decision 117).
#[derive(Debug, Clone)]
pub(crate) struct MemoryJob {
    pub(crate) frame: DataFrame,
}

impl MemoryJob {
    /// Whether the file is now in memory (it isn't if it doesn't fit).
    pub(crate) fn run(&self, report: &mut dyn FnMut(f32) -> bool) -> Result<bool> {
        let frame = &self.frame;
        run_with_progress(|p| frame.with_progress(p).read_into_memory(), report)
    }
}

/// Writing a document to a Parquet file.
#[derive(Debug, Clone)]
pub(crate) struct SaveJob {
    pub(crate) frame: DataFrame,
    pub(crate) target: PathBuf,
}

/// A saved document: the frame written and where.
#[derive(Debug, Clone)]
pub(crate) struct Saved {
    pub(crate) frame: DataFrame,
    pub(crate) target: PathBuf,
}

impl SaveJob {
    pub(crate) fn run(self, report: &mut dyn FnMut(f32) -> bool) -> Result<Saved> {
        let (frame, target) = (&self.frame, &self.target);
        run_with_progress(
            |p| {
                let frame = frame.with_progress(p);
                frame.write_parquet(target, &frame.writer_settings())
            },
            report,
        )?;
        Ok(Saved {
            frame: self.frame,
            target: self.target,
        })
    }
}
