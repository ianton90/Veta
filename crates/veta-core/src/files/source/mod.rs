//! Data sources: where a document's original rows come from.
//!
//! [`MemorySource`] holds everything in memory. [`PagedSource`] reads a
//! Parquet file in chunks on demand and keeps recently used chunks in a cache
//! bounded by a memory budget.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs::File;
use std::ops::Range;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, OnceLock};

use arrow::compute::concat_batches;
use arrow::datatypes::{Schema, SchemaRef};
use arrow::record_batch::RecordBatch;
use parquet::arrow::arrow_reader::{
    ArrowReaderMetadata, ParquetRecordBatchReaderBuilder, RowSelection, RowSelector,
};

use crate::error::{Error, Result};
use crate::expr::Groups;
use crate::plan::store::Table;
use crate::plan::{Progress, Task};

/// How a source holds its data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceMode {
    InMemory,
    Paged,
}

/// Read access to a table of rows.
pub trait DataSource: fmt::Debug + Send + Sync {
    fn schema(&self) -> SchemaRef;

    fn num_rows(&self) -> usize;

    fn mode(&self) -> SourceMode;

    /// Reads rows in `range` (clamped to the number of rows) as one batch.
    fn read(&self, range: Range<usize>) -> Result<RecordBatch>;

    /// Like [`Self::read`], with only the columns named in `names` (in the
    /// schema's order). Sources that store columns apart read only those.
    fn read_columns(&self, range: Range<usize>, names: &[String]) -> Result<RecordBatch> {
        project(&self.read(range)?, names)
    }

    /// Rows `rows` (in any order) of the columns named in `names` (in the
    /// schema's order), in the order given; `None` when the source can't
    /// pick rows itself (it isn't held in memory).
    fn take(&self, _rows: &[u32], _names: &[String]) -> Option<Result<RecordBatch>> {
        None
    }

    /// The row groups (or pages) of a file read as needed, with the
    /// statistics the file keeps for the columns named in `names`; `None`
    /// for other sources.
    fn row_groups(&self, _names: &[String]) -> Option<Groups> {
        None
    }

    /// Rows `runs` (sorted, apart) of the columns named in `names` (in the
    /// schema's order), one run after another. Sources that store rows in
    /// pages skip the pages between runs.
    /// Reads a source read as needed into memory, if it fits the memory
    /// budget, reporting to `progress` (which can cancel it); later reads
    /// come from memory. Whether the source is now in memory; `false` for
    /// sources that can't be.
    fn load_into_memory(&self, _progress: Option<&Progress>) -> Result<bool> {
        Ok(false)
    }

    fn read_runs(&self, runs: &[Range<usize>], names: &[String]) -> Result<RecordBatch> {
        let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
            return self.read_columns(0..0, names);
        };
        let batch = self.read_columns(first.start..last.end, names)?;
        crate::plan::take_runs(&batch, first.start, runs)
    }
}

/// Rows `rows` (in any order) of `names`, from batches starting at
/// `offsets` (plus the total), each got by `batch`. The rows are picked
/// batch by batch in the order they are stored (fast), then put in the
/// order asked for.
pub(crate) fn take_rows(
    offsets: &[usize],
    mut batch: impl FnMut(usize) -> Result<RecordBatch>,
    rows: &[u32],
    names: &[String],
) -> Result<RecordBatch> {
    let mut by_place: Vec<(u32, u32)> = rows
        .iter()
        .enumerate()
        .map(|(i, &r)| (r, i as u32))
        .collect();
    by_place.sort_unstable();
    let mut parts = Vec::new();
    let mut start = 0;
    while start < by_place.len() {
        let row = by_place[start].0 as usize;
        let b = offsets.partition_point(|&o| o <= row) - 1;
        let end =
            start + by_place[start..].partition_point(|(r, _)| (*r as usize) < offsets[b + 1]);
        let local: arrow::array::UInt32Array = by_place[start..end]
            .iter()
            .map(|(r, _)| *r - offsets[b] as u32)
            .collect();
        parts.push(arrow::compute::take_record_batch(
            &project(&batch(b)?, names)?,
            &local,
        )?);
        start = end;
    }
    let Some(first) = parts.first() else {
        return Ok(RecordBatch::new_empty(Arc::new(Schema::empty())));
    };
    let all = concat_batches(&first.schema(), &parts)?;
    // Where each row asked for is in `all`.
    let mut back = vec![0u32; rows.len()];
    for (k, (_, i)) in by_place.iter().enumerate() {
        back[*i as usize] = k as u32;
    }
    Ok(arrow::compute::take_record_batch(
        &all,
        &arrow::array::UInt32Array::from(back),
    )?)
}

/// The columns of `batch` named in `names`, in the batch's order.
pub(crate) fn project(batch: &RecordBatch, names: &[String]) -> Result<RecordBatch> {
    let indices: Vec<usize> = batch
        .schema()
        .fields()
        .iter()
        .enumerate()
        .filter(|(_, f)| names.contains(f.name()))
        .map(|(i, _)| i)
        .collect();
    if indices.is_empty() {
        // No columns, but still the rows (a step adding columns needs them).
        let options =
            arrow::record_batch::RecordBatchOptions::new().with_row_count(Some(batch.num_rows()));
        let schema = Arc::new(Schema::new_with_metadata(
            Vec::<arrow::datatypes::Field>::new(),
            batch.schema().metadata().clone(),
        ));
        return Ok(RecordBatch::try_new_with_options(schema, vec![], &options)?);
    }
    Ok(batch.project(&indices)?)
}

/// A source holding all its rows in memory.
#[derive(Debug)]
pub struct MemorySource {
    schema: SchemaRef,
    batches: Vec<RecordBatch>,
    /// Row index at which each batch starts, plus the total row count.
    offsets: Vec<usize>,
}

impl MemorySource {
    /// Batches must all have the fields of `schema` (schema-level metadata may
    /// differ).
    pub fn new(schema: SchemaRef, batches: Vec<RecordBatch>) -> Result<Self> {
        if let Some(bad) = batches
            .iter()
            .find(|b| b.schema().fields() != schema.fields())
        {
            return Err(Error::from(arrow::error::ArrowError::SchemaError(format!(
                "batch schema {:?} does not match source schema",
                bad.schema()
            ))));
        }
        let batches: Vec<_> = batches.into_iter().filter(|b| b.num_rows() > 0).collect();
        let mut offsets = Vec::with_capacity(batches.len() + 1);
        let mut total = 0;
        for batch in &batches {
            offsets.push(total);
            total += batch.num_rows();
        }
        offsets.push(total);
        Ok(Self {
            schema,
            batches,
            offsets,
        })
    }

    /// A source with no columns and no rows.
    pub fn empty() -> Self {
        Self {
            schema: Arc::new(Schema::empty()),
            batches: Vec::new(),
            offsets: vec![0],
        }
    }
}

impl DataSource for MemorySource {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }

    fn num_rows(&self) -> usize {
        self.offsets.last().copied().unwrap_or(0)
    }

    fn mode(&self) -> SourceMode {
        SourceMode::InMemory
    }

    fn take(&self, rows: &[u32], names: &[String]) -> Option<Result<RecordBatch>> {
        Some(take_rows(
            &self.offsets,
            |b| Ok(self.batches[b].clone()),
            rows,
            names,
        ))
    }

    fn read(&self, range: Range<usize>) -> Result<RecordBatch> {
        let range = clamp(range, self.num_rows());
        let mut parts = Vec::new();
        for (i, batch) in self.batches.iter().enumerate() {
            let (start, end) = (self.offsets[i], self.offsets[i + 1]);
            if end <= range.start {
                continue;
            }
            if start >= range.end {
                break;
            }
            let from = range.start.max(start) - start;
            let to = range.end.min(end) - start;
            parts.push(batch.slice(from, to - from));
        }
        Ok(concat_batches(&self.schema, &parts)?)
    }
}

/// Rows per cached chunk in [`PagedSource`]. Chunks never cross row groups.
pub const CHUNK_ROWS: usize = 64 * 1024;

/// A Parquet file read on demand.
///
/// The file is split into chunks of at most [`CHUNK_ROWS`] rows within each
/// row group. Chunks are decoded when first read and kept in an LRU cache
/// whose decoded size stays under the memory budget; at least one chunk is
/// always kept so reads larger than the budget still succeed.
pub struct PagedSource {
    file: File,
    metadata: ArrowReaderMetadata,
    schema: SchemaRef,
    chunks: Chunks,
    num_rows: usize,
    budget: usize,
    cache: Mutex<ChunkCache>,
    /// The file's path, with its size and modification time when opened:
    /// extra handles on it let several readers decode at the same time.
    path: Option<(std::path::PathBuf, u64, Option<std::time::SystemTime>)>,
    /// Readers of recently decoded chunks, kept to decode the next chunk of
    /// the same row group: reading chunks in order (a full pass, saving)
    /// then decompresses each page and dictionary once instead of once per
    /// chunk. Several threads reading different parts of the file each
    /// continue their own.
    cursors: Mutex<Vec<Cursor>>,
    /// Chunks being decoded right now, to share the cores between them.
    decoding: std::sync::atomic::AtomicUsize,
    /// Held while decoding through the source's own handle (no extra
    /// handles can be opened): its readers share one file position.
    shared: Mutex<()>,
    /// The whole file, once read into memory
    /// ([`DataSource::load_into_memory`]): reads then come from it.
    memory: OnceLock<Arc<Table>>,
}

/// Row group readers positioned at chunk `next`, for these columns. The
/// columns are split into groups of about the same size on disk, one per
/// core, each with its own reader on its own thread, so a chunk's columns
/// decode at the same time, and each reader decodes the next chunk while
/// the last one is used.
struct Cursor {
    next: usize,
    columns: Option<Vec<usize>>,
    /// The columns each reader decodes (in the schema's order), and its
    /// decoded chunks.
    readers: Vec<(Vec<usize>, Receiver<arrow::error::Result<RecordBatch>>)>,
    /// The columns of a chunk, in the schema's order, and its schema.
    order: Vec<usize>,
    schema: SchemaRef,
    /// The reader thread when it reads the source's own handle, joined
    /// when the cursor is dropped.
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Drop for Cursor {
    fn drop(&mut self) {
        // Stops the readers: their next send fails.
        self.readers.clear();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Cursor {
    /// The next chunk, every reader decoding its columns at the same time;
    /// `None` at the end of the row group.
    fn next_batch(&mut self) -> Option<Result<RecordBatch>> {
        let parts: Vec<_> = self.readers.iter().map(|(_, r)| r.recv().ok()).collect();
        let mut columns: HashMap<usize, arrow::array::ArrayRef> = HashMap::new();
        let mut rows = 0;
        for ((group, _), part) in self.readers.iter().zip(parts) {
            let batch = match part? {
                Ok(batch) => batch,
                Err(e) => return Some(Err(e.into())),
            };
            rows = batch.num_rows();
            for (k, &c) in group.iter().enumerate() {
                columns.insert(c, batch.column(k).clone());
            }
        }
        let arrays = self
            .order
            .iter()
            .map(|c| columns.remove(c).expect("every column is read"))
            .collect();
        let options = arrow::record_batch::RecordBatchOptions::new().with_row_count(Some(rows));
        Some(
            RecordBatch::try_new_with_options(self.schema.clone(), arrays, &options)
                .map_err(Error::from),
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct ChunkSpan {
    row_group: usize,
    /// First row of the chunk within its row group.
    offset_in_group: usize,
    /// First row of the chunk within the file.
    start: usize,
    len: usize,
}

/// How many chunks row groups of these sizes make.
#[cfg(test)]
pub(crate) fn chunk_count(row_counts: &[usize]) -> usize {
    Chunks::new(row_counts.iter().copied()).len()
}

/// The file's chunks, worked out from its row groups' sizes: a list of every
/// chunk would grow with the row count a file claims (#157).
#[derive(Debug)]
struct Chunks {
    /// Row groups with rows, in order.
    groups: Vec<GroupSpan>,
    rows: usize,
    count: usize,
}

#[derive(Debug, Clone, Copy)]
struct GroupSpan {
    row_group: usize,
    /// First row of the row group within the file.
    start: usize,
    rows: usize,
    /// Index of the row group's first chunk.
    first_chunk: usize,
}

impl Chunks {
    /// From each row group's row count, in order.
    fn new(row_counts: impl Iterator<Item = usize>) -> Self {
        let (mut groups, mut rows, mut count) = (Vec::new(), 0usize, 0usize);
        for (row_group, n) in row_counts.enumerate().filter(|(_, n)| *n > 0) {
            groups.push(GroupSpan {
                row_group,
                start: rows,
                rows: n,
                first_chunk: count,
            });
            rows = rows.saturating_add(n);
            count = count.saturating_add(n.div_ceil(CHUNK_ROWS));
        }
        Self {
            groups,
            rows,
            count,
        }
    }

    fn rows(&self) -> usize {
        self.rows
    }

    fn len(&self) -> usize {
        self.count
    }

    /// Chunk `index` (below [`Self::len`]).
    fn get(&self, index: usize) -> ChunkSpan {
        let g = self.groups[self.groups.partition_point(|g| g.first_chunk <= index) - 1];
        let offset = (index - g.first_chunk) * CHUNK_ROWS;
        ChunkSpan {
            row_group: g.row_group,
            offset_in_group: offset,
            start: g.start + offset,
            len: CHUNK_ROWS.min(g.rows - offset),
        }
    }

    /// The chunks holding rows of `range` (within the file), with their
    /// indices.
    fn covering(&self, range: Range<usize>) -> impl Iterator<Item = (usize, ChunkSpan)> + '_ {
        let first = if range.is_empty() {
            self.count
        } else {
            let g = self.groups[self.groups.partition_point(|g| g.start <= range.start) - 1];
            g.first_chunk + (range.start - g.start) / CHUNK_ROWS
        };
        (first..self.count)
            .map(|index| (index, self.get(index)))
            .take_while(move |(_, span)| span.start < range.end)
    }
}

#[derive(Debug, Default)]
struct ChunkCache {
    batches: HashMap<usize, RecordBatch>,
    /// Least recently used first.
    order: VecDeque<usize>,
    bytes: usize,
}

impl PagedSource {
    /// `metadata` must have been loaded from `file`.
    pub fn new(file: File, metadata: ArrowReaderMetadata, budget: usize) -> Self {
        let chunks = Chunks::new(
            metadata
                .metadata()
                .row_groups()
                .iter()
                .map(|rg| usize::try_from(rg.num_rows()).unwrap_or(0)),
        );
        Self {
            schema: metadata.schema().clone(),
            file,
            metadata,
            num_rows: chunks.rows(),
            chunks,
            budget,
            cache: Mutex::new(ChunkCache::default()),
            cursors: Mutex::new(Vec::new()),
            decoding: std::sync::atomic::AtomicUsize::new(0),
            shared: Mutex::new(()),
            path: None,
            memory: OnceLock::new(),
        }
    }

    /// Lets the source open more handles on the file at `path` (the file it
    /// was given), to decode columns on several cores. A file changed since
    /// is read through the one handle.
    pub fn with_path(mut self, path: &std::path::Path) -> Self {
        if let Ok(meta) = self.file.metadata() {
            self.path = Some((path.to_path_buf(), meta.len(), meta.modified().ok()));
        }
        self
    }

    /// A new handle on the file, if it can be opened and is unchanged.
    fn reopen(&self) -> Option<File> {
        let (path, len, modified) = self.path.as_ref()?;
        let file = File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        (meta.len() == *len && meta.modified().ok() == *modified).then_some(file)
    }

    /// Decoded bytes currently held in the cache.
    pub fn cached_bytes(&self) -> usize {
        self.lock_cache().bytes
    }

    fn lock_cache(&self) -> std::sync::MutexGuard<'_, ChunkCache> {
        // A panic while holding the lock leaves the cache consistent enough to
        // keep using: worst case it holds a stale LRU order.
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn chunk(&self, index: usize) -> Result<RecordBatch> {
        {
            let mut cache = self.lock_cache();
            if let Some(batch) = cache.batches.get(&index).cloned() {
                cache.order.retain(|&i| i != index);
                cache.order.push_back(index);
                return Ok(batch);
            }
        }

        let batch = self.load_chunk(index)?;

        let mut cache = self.lock_cache();
        // Read into memory meanwhile: the cache was emptied for good (the
        // check is under the lock `load_into_memory` empties it with).
        if self.memory.get().is_some() {
            return Ok(batch);
        }
        let size = batch.get_array_memory_size();
        while cache.bytes + size > self.budget {
            let Some(evict) = cache.order.pop_front() else {
                break;
            };
            if let Some(old) = cache.batches.remove(&evict) {
                cache.bytes -= old.get_array_memory_size();
            }
        }
        if cache.batches.insert(index, batch.clone()).is_none() {
            cache.bytes += size;
            cache.order.push_back(index);
        }
        Ok(batch)
    }

    fn load_chunk(&self, index: usize) -> Result<RecordBatch> {
        crate::profile::time("read: decode chunk", || {
            self.load_chunk_columns(index, None)
        })
    }

    /// Decodes chunk `index`, only the top-level columns `columns` if given
    /// (in the schema's order). Continues the last chunk's reader when this
    /// chunk follows it in the same row group.
    fn load_chunk_columns(&self, index: usize, columns: Option<&[usize]>) -> Result<RecordBatch> {
        let span = self.chunks.get(index);
        if columns.is_some_and(<[usize]>::is_empty) {
            let options =
                arrow::record_batch::RecordBatchOptions::new().with_row_count(Some(span.len));
            let schema = Arc::new(Schema::empty());
            return Ok(RecordBatch::try_new_with_options(schema, vec![], &options)?);
        }
        use std::sync::atomic::Ordering::Relaxed;
        self.decoding.fetch_add(1, Relaxed);
        let result = self.decode_chunk(index, span, columns);
        self.decoding.fetch_sub(1, Relaxed);
        result
    }

    fn decode_chunk(
        &self,
        index: usize,
        span: ChunkSpan,
        columns: Option<&[usize]>,
    ) -> Result<RecordBatch> {
        // Without extra handles every reader shares the source's handle:
        // one at a time.
        let _shared = self
            .path
            .is_none()
            .then(|| self.shared.lock().unwrap_or_else(|e| e.into_inner()));
        let found = {
            let mut cursors = self.lock_cursors();
            cursors
                .iter()
                .position(|c| c.next == index && c.columns.as_deref() == columns)
                .map(|i| cursors.remove(i))
        };
        if let Some(mut c) = found
            && let Some(batch) = c.next_batch()
        {
            let batch = batch?;
            if batch.num_rows() == span.len {
                c.next = index + 1;
                self.keep(c);
                return Ok(batch);
            }
        }
        // New readers from this chunk to the end of its row group, giving
        // one chunk per batch.
        let group_rows = usize::try_from(
            self.metadata
                .metadata()
                .row_group(span.row_group)
                .num_rows(),
        )
        .unwrap_or(0);
        let mut selectors = Vec::with_capacity(2);
        if span.offset_in_group > 0 {
            selectors.push(RowSelector::skip(span.offset_in_group));
        }
        selectors.push(RowSelector::select(group_rows - span.offset_in_group));
        let order: Vec<usize> = match columns {
            Some(columns) => columns.to_vec(),
            None => (0..self.schema.fields().len()).collect(),
        };
        let descr = self.metadata.metadata().file_metadata().schema_descr();
        // One handle each: handles share nothing, so readers (also those of
        // other cursors, still finishing a chunk) can't disturb each other's
        // position. Without extra handles, one reader on the source's own
        // handle, after the readers on it have stopped.
        let mut groups = self.column_groups(span.row_group, &order);
        let mut handles: Vec<File> = (0..groups.len()).map_while(|_| self.reopen()).collect();
        let shared = handles.len() < groups.len();
        if shared {
            self.lock_cursors().clear();
            groups = vec![order.clone()];
            handles = vec![self.file.try_clone()?];
        }
        let mut readers = Vec::new();
        let mut threads = Vec::new();
        for (group, handle) in groups.into_iter().zip(handles) {
            let mask = parquet::arrow::ProjectionMask::roots(descr, group.iter().copied());
            let reader =
                ParquetRecordBatchReaderBuilder::new_with_metadata(handle, self.metadata.clone())
                    .with_row_groups(vec![span.row_group])
                    .with_row_selection(RowSelection::from(selectors.clone()))
                    .with_batch_size(CHUNK_ROWS)
                    .with_projection(mask)
                    .build()?;
            // Decodes one chunk ahead; stops when the cursor is dropped.
            let (send, receive) = std::sync::mpsc::sync_channel(0);
            let thread = std::thread::spawn(move || {
                for batch in reader {
                    if send.send(batch).is_err() {
                        break;
                    }
                }
            });
            readers.push((group, receive));
            if shared {
                threads.push(thread);
            }
        }
        let schema = match columns {
            Some(columns) => Arc::new(self.schema.project(columns)?),
            None => self.schema.clone(),
        };
        let mut next = Cursor {
            next: index + 1,
            columns: columns.map(<[usize]>::to_vec),
            readers,
            order,
            schema: schema.clone(),
            threads,
        };
        let batch = match next.next_batch() {
            Some(batch) => batch?,
            None => RecordBatch::new_empty(schema),
        };
        self.keep(next);
        Ok(batch)
    }

    /// Positions of the columns named in `names`, in the schema's order.
    fn positions(&self, names: &[String]) -> Vec<usize> {
        self.schema
            .fields()
            .iter()
            .enumerate()
            .filter(|(_, f)| names.contains(f.name()))
            .map(|(i, _)| i)
            .collect()
    }

    fn lock_cursors(&self) -> std::sync::MutexGuard<'_, Vec<Cursor>> {
        self.cursors.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keeps `cursor` for the next chunk, dropping the oldest beyond two
    /// per core.
    fn keep(&self, cursor: Cursor) {
        let dropped = {
            let mut cursors = self.lock_cursors();
            if self.memory.get().is_some() {
                // Read into memory meanwhile: no more chunks to decode.
                vec![cursor]
            } else {
                cursors.push(cursor);
                let limit = 2 * crate::parallel::threads();
                let extra = cursors.len().saturating_sub(limit);
                cursors.drain(..extra).collect::<Vec<_>>()
            }
        };
        // Outside the lock: dropping may wait for a reader thread.
        drop(dropped);
    }

    /// `columns` (top-level, in the schema's order) split into one group per
    /// core, of about the same compressed size in row group `row_group`.
    fn column_groups(&self, row_group: usize, columns: &[usize]) -> Vec<Vec<usize>> {
        // The cores are shared among the chunks being decoded at once.
        let decoding = self
            .decoding
            .load(std::sync::atomic::Ordering::Relaxed)
            .max(1);
        let count = (crate::parallel::threads() / decoding)
            .min(columns.len())
            .max(1);
        let metadata = self.metadata.metadata();
        let descr = metadata.file_metadata().schema_descr();
        let group = metadata.row_group(row_group);
        let mut sizes = vec![0i64; self.schema.fields().len()];
        for (leaf, chunk) in group.columns().iter().enumerate() {
            if let Some(size) = sizes.get_mut(descr.get_column_root_idx(leaf)) {
                *size += chunk.compressed_size();
            }
        }
        // Largest first, each to the lightest group.
        let mut by_size = columns.to_vec();
        by_size.sort_by_key(|&c| std::cmp::Reverse(sizes.get(c).copied().unwrap_or(0)));
        let mut groups: Vec<(i64, Vec<usize>)> = vec![(0, Vec::new()); count];
        for c in by_size {
            let lightest = groups
                .iter_mut()
                .min_by_key(|(load, _)| *load)
                .expect("at least one group");
            lightest.0 += sizes.get(c).copied().unwrap_or(0);
            lightest.1.push(c);
        }
        groups
            .into_iter()
            .filter(|(_, g)| !g.is_empty())
            .map(|(_, mut g)| {
                g.sort_unstable();
                g
            })
            .collect()
    }
}

impl fmt::Debug for PagedSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PagedSource")
            .field("num_rows", &self.num_rows)
            .field("chunks", &self.chunks.len())
            .field("budget", &self.budget)
            .finish_non_exhaustive()
    }
}

impl PagedSource {
    /// Every chunk, decoded in order (taken from the cache where it has
    /// them), as a table; `None` once they pass `budget` bytes.
    fn read_all(&self, budget: usize, progress: Option<&Progress>) -> Result<Option<Arc<Table>>> {
        if let Some(progress) = progress {
            progress.start(Task::Reading, self.num_rows as u64);
        }
        let mut batches = Batches::new(self.schema.clone());
        let mut bytes = 0usize;
        for index in 0..self.chunks.len() {
            let cached = self.lock_cache().batches.get(&index).cloned();
            let batch = match cached {
                Some(batch) => batch,
                None => self.load_chunk(index)?,
            };
            bytes = bytes.saturating_add(batch.get_array_memory_size());
            if bytes > budget {
                return Ok(None);
            }
            if let Some(progress) = progress {
                progress.advance(batch.num_rows() as u64)?;
            }
            batches.push(batch)?;
        }
        let rebuild = self
            .path
            .as_ref()
            .map(|(path, len, modified)| rebuild(path, *len, *modified, &self.metadata));
        Ok(Some(Table::with_rebuild(
            self.schema.clone(),
            batches.finish()?,
            rebuild,
        )?))
    }
}

impl DataSource for PagedSource {
    fn schema(&self) -> SchemaRef {
        self.schema.clone()
    }

    fn num_rows(&self) -> usize {
        self.num_rows
    }

    fn mode(&self) -> SourceMode {
        match self.memory.get() {
            Some(_) => SourceMode::InMemory,
            None => SourceMode::Paged,
        }
    }

    fn load_into_memory(&self, progress: Option<&Progress>) -> Result<bool> {
        if self.memory.get().is_some() {
            return Ok(true);
        }
        let budget = crate::memory::budget();
        // The footer's sizes can't be trusted: what the chunks decode to
        // is counted too.
        let file_size = self.file.metadata()?.len();
        let size = crate::files::parquet::file_info(self.metadata.metadata(), file_size)
            .uncompressed_size()
            .max(file_size);
        if usize::try_from(size).is_ok_and(|s| s <= budget)
            && let Some(table) = self.read_all(budget, progress)?
        {
            let _ = self.memory.set(table);
            // The chunks kept for reading as needed aren't needed now.
            let mut cache = self.lock_cache();
            cache.batches.clear();
            cache.order.clear();
            cache.bytes = 0;
            drop(cache);
            // Outside the lock: dropping may wait for a reader thread.
            let cursors = std::mem::take(&mut *self.lock_cursors());
            drop(cursors);
        }
        Ok(self.memory.get().is_some())
    }

    fn take(&self, rows: &[u32], names: &[String]) -> Option<Result<RecordBatch>> {
        self.memory.get()?.take(rows, names)
    }

    fn read(&self, range: Range<usize>) -> Result<RecordBatch> {
        if let Some(table) = self.memory.get() {
            return table.read(range);
        }
        let range = clamp(range, self.num_rows);
        let mut parts = Vec::new();
        for (index, span) in self.chunks.covering(range.clone()) {
            let batch = self.chunk(index)?;
            let from = range.start.max(span.start) - span.start;
            let to = range.end.min(span.start + span.len) - span.start;
            parts.push(batch.slice(from, to - from));
        }
        Ok(concat_batches(&self.schema, &parts)?)
    }

    /// `None` once in memory, where rows are read alike wherever they are.
    fn row_groups(&self, names: &[String]) -> Option<Groups> {
        if self.memory.get().is_some() {
            return None;
        }
        Some(pages::groups(self.metadata.metadata(), &self.schema, names))
    }

    fn read_runs(&self, runs: &[Range<usize>], names: &[String]) -> Result<RecordBatch> {
        if let Some(table) = self.memory.get() {
            return table.read_runs(runs, names);
        }
        let columns = self.positions(names);
        let schema = Arc::new(self.schema.project(&columns)?);
        let mut parts = Vec::new();
        for group in &self.chunks.groups {
            let rows = group.start..group.start + group.rows;
            let mine: Vec<Range<usize>> = runs
                .iter()
                .map(|r| r.start.max(rows.start)..r.end.min(rows.end))
                .filter(|r| !r.is_empty())
                .collect();
            if mine.is_empty() {
                continue;
            }
            // Rows of chunks already decoded are taken from them.
            let cached = {
                let cache = self.lock_cache();
                mine.iter().all(|r| {
                    self.chunks
                        .covering(r.clone())
                        .all(|(index, _)| cache.batches.contains_key(&index))
                })
            };
            let decoded = match cached {
                true => None,
                false => self.decode_runs(group, &mine, &columns)?,
            };
            match decoded {
                Some(batches) => parts.extend(batches),
                None => {
                    for run in mine {
                        parts.push(self.read_columns(run, names)?);
                    }
                }
            }
        }
        Ok(concat_batches(&schema, &parts)?)
    }

    fn read_columns(&self, range: Range<usize>, names: &[String]) -> Result<RecordBatch> {
        if let Some(table) = self.memory.get() {
            return table.read_columns(range, names);
        }
        let range = clamp(range, self.num_rows);
        let columns = self.positions(names);
        let schema = Arc::new(self.schema.project(&columns)?);
        let mut parts = Vec::new();
        for (index, span) in self.chunks.covering(range.clone()) {
            // A chunk already decoded in full is used; others are decoded
            // with only these columns, and not kept.
            let cached = self.lock_cache().batches.get(&index).cloned();
            let batch = match cached {
                Some(batch) => batch.project(&columns)?,
                None => self.load_chunk_columns(index, Some(&columns))?,
            };
            let from = range.start.max(span.start) - span.start;
            let to = range.end.min(span.start + span.len) - span.start;
            parts.push(batch.slice(from, to - from));
        }
        Ok(concat_batches(&schema, &parts)?)
    }
}

/// Batches of [`CHUNK_ROWS`] rows or more, as files read into memory come
/// (decision 72): chunks of small row groups are joined as they come.
struct Batches {
    schema: SchemaRef,
    done: Vec<RecordBatch>,
    small: Vec<RecordBatch>,
    small_rows: usize,
}

impl Batches {
    fn new(schema: SchemaRef) -> Self {
        Self {
            schema,
            done: Vec::new(),
            small: Vec::new(),
            small_rows: 0,
        }
    }

    fn push(&mut self, batch: RecordBatch) -> Result<()> {
        if self.small.is_empty() && batch.num_rows() >= CHUNK_ROWS {
            self.done.push(batch);
            return Ok(());
        }
        self.small_rows += batch.num_rows();
        self.small.push(batch);
        if self.small_rows >= CHUNK_ROWS {
            self.join()?;
        }
        Ok(())
    }

    fn join(&mut self) -> Result<()> {
        let small = std::mem::take(&mut self.small);
        self.small_rows = 0;
        match small.len() {
            0 => {}
            1 => self.done.extend(small),
            _ => self.done.push(concat_batches(&self.schema, &small)?),
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Vec<RecordBatch>> {
        self.join()?;
        Ok(self.done)
    }
}

/// Reads the file at `path` again, for a table of it deleted for disk
/// space; an error if the file has changed since (saved over, say): its
/// footer would no longer be `metadata`.
fn rebuild(
    path: &std::path::Path,
    len: u64,
    modified: Option<std::time::SystemTime>,
    metadata: &ArrowReaderMetadata,
) -> crate::plan::store::Rebuild {
    let (path, metadata) = (path.to_owned(), metadata.clone());
    Box::new(move || {
        let file = File::open(&path)?;
        let meta = file.metadata()?;
        if meta.len() != len || meta.modified().ok() != modified {
            return Err(crate::error::invalid!(FileChanged, path = path.display()));
        }
        ParquetRecordBatchReaderBuilder::new_with_metadata(file, metadata.clone())
            .with_batch_size(CHUNK_ROWS)
            .build()?
            .map(|batch| Ok(batch?))
            .collect()
    })
}

fn clamp(range: Range<usize>, len: usize) -> Range<usize> {
    let end = range.end.min(len);
    range.start.min(end)..end
}

mod pages;
#[cfg(test)]
mod tests;
