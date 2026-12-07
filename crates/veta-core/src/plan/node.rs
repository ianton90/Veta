//! Nodes: one step each, pointing to the node before it. A frame points to
//! its last node, so adding a step shares everything before it, and earlier
//! frames (and the history) keep their own nodes with their outputs.

use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock};

use arrow::array::{ArrayRef, UInt32Array};
use arrow::compute::{concat_batches, take_record_batch};
use arrow::datatypes::{Field, Schema, SchemaRef};
use arrow::record_batch::{RecordBatch, RecordBatchOptions};
use parquet::file::metadata::ParquetMetaData;

use super::PASS_ROWS;
use super::progress::{Progress, Task};
use super::step::{Col, Context, Effect, FileSettings, Step};
use super::store::Table;
use crate::error::{Error, Result, invalid};
use crate::expr::Groups;
use crate::source::{DataSource, MemorySource};

/// Rows per piece of a pass read on several threads.
const UNIT_ROWS: usize = 16 * PASS_ROWS;

/// Kept input rows further apart than this are read apart.
const GAP_ROWS: usize = 4 * 1024;

/// A step with its output.
#[derive(Debug)]
pub(crate) struct Node {
    parent: Option<Arc<Node>>,
    step: Option<Arc<dyn Step>>,
    schema: SchemaRef,
    effect: Effect,
    /// What an [`Effect::Later`] step computed (or its error).
    computed: OnceLock<Effect>,
    /// Held while computing it, so it is computed once.
    computing: Mutex<()>,
    /// The new columns of an [`Effect::Derived`] step, when kept.
    derived: OnceLock<Arc<Table>>,
    rows: OnceLock<usize>,
    pub(crate) file: Arc<FileSettings>,
}

impl Node {
    fn new(
        parent: Option<Arc<Node>>,
        step: Option<Arc<dyn Step>>,
        schema: SchemaRef,
        effect: Effect,
        file: Arc<FileSettings>,
    ) -> Self {
        Self {
            parent,
            step,
            schema,
            effect,
            computed: OnceLock::new(),
            computing: Mutex::new(()),
            derived: OnceLock::new(),
            rows: OnceLock::new(),
            file,
        }
    }

    /// No columns, no rows: where every frame starts.
    pub(crate) fn empty() -> Arc<Self> {
        let source = Arc::new(MemorySource::empty());
        let schema = source.schema();
        Arc::new(Self::new(
            None,
            None,
            schema,
            Effect::Data(source),
            Arc::default(),
        ))
    }

    /// This node with `step` after it. Unless the context is lazy, the step
    /// runs now.
    pub(crate) fn push(
        self: &Arc<Self>,
        step: Arc<dyn Step>,
        context: &Context,
    ) -> Result<Arc<Self>> {
        let planned = step.plan(self, context)?;
        let file = match planned.file {
            Some(file) => Arc::new(file),
            None => self.file.clone(),
        };
        let node = Self::new(
            Some(self.clone()),
            Some(step),
            planned.schema,
            planned.effect,
            file,
        );
        let node = Arc::new(node);
        if !context.lazy {
            node.run(context)?;
        }
        Ok(node)
    }

    /// Runs the step: computes what a later step makes, keeps the columns a
    /// deriving step makes.
    pub(crate) fn run(self: &Arc<Self>, context: &Context) -> Result<()> {
        match &self.effect {
            Effect::Later => {
                if let Effect::Broken(error) = self.computed(context)? {
                    return Err(error.clone());
                }
            }
            Effect::Derived(_) => {
                self.keep_derived(context)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Whether this step needs its whole input and hasn't run yet.
    pub(crate) fn pending(&self) -> bool {
        matches!(self.effect, Effect::Later) && self.computed.get().is_none()
    }

    /// Runs this step if it needs its whole input; its error if it fails.
    pub(crate) fn run_whole(&self, context: &Context) -> Result<()> {
        match &self.effect {
            Effect::Later => match self.computed(context)? {
                Effect::Broken(error) => Err(error.clone()),
                _ => Ok(()),
            },
            _ => Ok(()),
        }
    }

    /// This node with `step` after it, which doesn't fit (`error`), or
    /// comes after one that doesn't (`None`). Its columns are this node's.
    pub(crate) fn push_broken(
        self: &Arc<Self>,
        step: Arc<dyn Step>,
        error: Option<Error>,
    ) -> Arc<Self> {
        let effect = match error {
            Some(error) => Effect::Broken(error),
            None => Effect::Unplanned,
        };
        let schema = self.schema.clone();
        Arc::new(Self::new(
            Some(self.clone()),
            Some(step),
            schema,
            effect,
            self.file.clone(),
        ))
    }

    fn parent(&self) -> &Node {
        // Only the empty node has no parent, and it reads from its data.
        self.parent.as_deref().unwrap_or(self)
    }

    /// The node before this one (`None` for the empty node).
    pub(crate) fn previous(&self) -> Option<&Arc<Node>> {
        self.parent.as_ref()
    }

    /// The step this node added (`None` for the empty node).
    pub(crate) fn step(&self) -> Option<&Arc<dyn Step>> {
        self.step.as_ref()
    }

    /// The nodes from the first step's to this one.
    pub(crate) fn chain(self: &Arc<Self>) -> Vec<Arc<Node>> {
        let mut nodes = Vec::new();
        let mut node = Some(self);
        while let Some(n) = node.filter(|n| n.step.is_some()) {
            nodes.push(n.clone());
            node = n.parent.as_ref();
        }
        nodes.reverse();
        nodes
    }

    /// The empty node this chain starts from.
    pub(crate) fn root(self: &Arc<Self>) -> Arc<Node> {
        let mut node = self;
        while let Some(parent) = &node.parent {
            node = parent;
        }
        node.clone()
    }

    /// How the output is read, as planned.
    pub(crate) fn effect(&self) -> &Effect {
        &self.effect
    }

    pub(crate) fn schema(&self) -> &SchemaRef {
        &self.schema
    }

    /// What a later step computed, computing it now if needed. Errors come
    /// back as [`Effect::Broken`], except cancelling: it is computed again
    /// when next needed.
    fn computed(&self, context: &Context) -> Result<&Effect> {
        if let Some(effect) = self.computed.get() {
            return Ok(effect);
        }
        let _computing = self.computing.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(effect) = self.computed.get() {
            return Ok(effect);
        }
        let (Some(step), Some(parent)) = (&self.step, &self.parent) else {
            return Ok(self.computed.get_or_init(|| Effect::Unplanned));
        };
        let effect = match step.compute(parent, context) {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            result => result.unwrap_or_else(Effect::Broken),
        };
        Ok(self.computed.get_or_init(|| effect))
    }

    /// How the output is read, with a later step's output computed.
    fn resolved(&self) -> Result<&Effect> {
        match &self.effect {
            Effect::Later => self.computed(&Context::default()),
            effect => Ok(effect),
        }
    }

    /// How the output is read, if known without computing anything.
    fn known(&self) -> Option<&Effect> {
        match &self.effect {
            Effect::Later => self.computed.get(),
            effect => Some(effect),
        }
    }

    /// Where output column `position` comes from in the Parquet file read
    /// last, when every step since keeps its values (in any order), found
    /// without computing anything: the file's footer and schema, the
    /// column's name there, and how many null rows the steps added.
    pub(crate) fn file_column(
        &self,
        position: usize,
    ) -> Option<(Arc<ParquetMetaData>, SchemaRef, String, u64)> {
        let (mut node, mut position, mut added) = (self, position, 0u64);
        loop {
            let keeps = node.step.as_ref().is_some_and(|s| s.keeps_values());
            if !keeps {
                match node.known()? {
                    Effect::Data(_) => {
                        // The file's own data: the source step set the
                        // file settings (a kept copy shares its input's).
                        let own = node
                            .parent
                            .as_ref()
                            .is_none_or(|p| !Arc::ptr_eq(&p.file, &node.file));
                        let footer = node.file.footer.clone().filter(|_| own)?;
                        let name = node.schema.field(position).name().clone();
                        return Some((footer, node.schema.clone(), name, added));
                    }
                    Effect::Columns(map) => position = map[position],
                    Effect::Derived(map) => match map[position] {
                        Col::Input(j) => position = j,
                        Col::New(_) => return None,
                    },
                    Effect::Patch(table) => {
                        let name = node.schema.field(position).name();
                        if table.schema().index_of(name).is_ok() {
                            return None;
                        }
                    }
                    Effect::Insert { count, .. } => added += *count as u64,
                    Effect::Order(_) => {}
                    _ => return None,
                }
            }
            node = node.parent.as_deref()?;
        }
    }

    /// Why the step has no output: it doesn't fit its input, or failed
    /// when it ran.
    pub(crate) fn failure(&self) -> Option<&Error> {
        match (&self.effect, self.computed.get()) {
            (Effect::Broken(error), _) | (Effect::Later, Some(Effect::Broken(error))) => {
                Some(error)
            }
            _ => None,
        }
    }

    /// The data the output is read from, when it is read straight from
    /// data (a source, a kept table).
    pub(crate) fn source(&self) -> Option<&Arc<dyn DataSource>> {
        match self.resolved() {
            Ok(Effect::Data(source)) => Some(source),
            _ => None,
        }
    }

    /// Rows of the output (a later step's computed first).
    pub(crate) fn rows(&self) -> Result<usize> {
        if let Some(&rows) = self.rows.get() {
            return Ok(rows);
        }
        let rows = match self.resolved()? {
            Effect::Data(source) => source.num_rows(),
            Effect::Rows(selection) => selection.len(),
            Effect::Order(order) => order.len(),
            Effect::Insert { count, .. } => self.parent().rows()? + count,
            Effect::Broken(error) => return Err(error.clone()),
            _ => self.parent().rows()?,
        };
        Ok(*self.rows.get_or_init(|| rows))
    }

    /// Computes and keeps the new columns of a step deriving them.
    fn keep_derived(self: &Arc<Self>, context: &Context) -> Result<&Arc<Table>> {
        if let Some(table) = self.derived.get() {
            return Ok(table);
        }
        let (Effect::Derived(map), Some(step), Some(parent)) =
            (&self.effect, &self.step, &self.parent)
        else {
            return Err(invalid!(ComputeFirst));
        };
        let schema = Arc::new(self.schema.project(&new_positions(map))?);
        let progress = context.progress.as_ref().map(|p| (p, Task::Computing));
        let batches = derive_all(parent, step, &schema, progress)?;
        let (parent, step, again) = (parent.clone(), step.clone(), schema.clone());
        let rebuild = move || derive_all(&parent, &step, &again, None);
        let table = Table::with_rebuild(schema, batches, Some(Box::new(rebuild)))?;
        Ok(self.derived.get_or_init(|| table))
    }

    /// Rows `runs` (sorted, apart, within the rows there are) of `columns`
    /// (output positions, in the order wanted), one run after another.
    /// Rows read straight from a file skip the file's pages between runs;
    /// otherwise the rows from the first run to the last are read.
    pub(crate) fn read_runs(
        &self,
        runs: &[Range<usize>],
        columns: &[usize],
    ) -> Result<RecordBatch> {
        let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
            return self.read(0..0, columns);
        };
        match self.resolved()? {
            Effect::Data(source) if !columns.is_empty() => {
                let schema = self.schema.project(columns)?;
                let names: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
                let batch = source.read_runs(runs, &names)?;
                let positions = names
                    .iter()
                    .map(|n| batch.schema().index_of(n))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                let options = RecordBatchOptions::new().with_row_count(Some(batch.num_rows()));
                Ok(RecordBatch::try_new_with_options(
                    Arc::new(schema),
                    batch.project(&positions)?.columns().to_vec(),
                    &options,
                )?)
            }
            Effect::Columns(map) if !columns.is_empty() => {
                let input: Vec<usize> = columns.iter().map(|&c| map[c]).collect();
                let batch = self.parent().read_runs(runs, &input)?;
                let schema = Arc::new(self.schema.project(columns)?);
                let options = RecordBatchOptions::new().with_row_count(Some(batch.num_rows()));
                Ok(RecordBatch::try_new_with_options(
                    schema,
                    batch.columns().to_vec(),
                    &options,
                )?)
            }
            _ => {
                let batch = self.read(first.start..last.end, columns)?;
                take_runs(&batch, first.start, runs)
            }
        }
    }

    /// Rows `range` (clamped to the rows there are) of `columns` (output
    /// positions, in the order wanted).
    pub(crate) fn read(&self, range: Range<usize>, columns: &[usize]) -> Result<RecordBatch> {
        let end = range.end.min(self.rows()?);
        let range = range.start.min(end)..end;
        let schema: SchemaRef = Arc::new(self.schema.project(columns)?);
        let options = RecordBatchOptions::new().with_row_count(Some(range.len()));
        let arrays = match self.resolved()? {
            Effect::Broken(error) => return Err(error.clone()),
            Effect::Later => return Err(invalid!(ComputeFirst)),
            // Only the row count (e.g. for a formula of no columns).
            _ if columns.is_empty() => Vec::new(),
            Effect::Unplanned => self
                .parent()
                .read(range.clone(), columns)?
                .columns()
                .to_vec(),
            Effect::Data(source) => {
                let names: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
                let batch = source.read_columns(range.clone(), &names)?;
                let positions = names
                    .iter()
                    .map(|n| batch.schema().index_of(n))
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                batch.project(&positions)?.columns().to_vec()
            }
            Effect::Columns(map) => {
                let input: Vec<usize> = columns.iter().map(|&c| map[c]).collect();
                self.parent()
                    .read(range.clone(), &input)?
                    .columns()
                    .to_vec()
            }
            Effect::Derived(map) => self.read_derived(map, range.clone(), &schema, columns)?,
            Effect::Cells(cells) => {
                let batch = self.parent().read(range.clone(), columns)?;
                cells.patch(&batch, range.start)?
            }
            Effect::Patch(table) => {
                let base = self.parent().read(range.clone(), columns)?;
                let names: Vec<String> = schema
                    .fields()
                    .iter()
                    .map(|f| f.name().clone())
                    .filter(|n| table.schema().index_of(n).is_ok())
                    .collect();
                let patched = table.read_columns(range.clone(), &names)?;
                schema
                    .fields()
                    .iter()
                    .enumerate()
                    .map(
                        |(i, f): (usize, &Arc<Field>)| match patched.column_by_name(f.name()) {
                            Some(column) => column.clone(),
                            None => base.column(i).clone(),
                        },
                    )
                    .collect()
            }
            Effect::Order(order) => {
                let rows = &order.values()[range.clone()];
                let names: Vec<String> = schema.fields().iter().map(|f| f.name().clone()).collect();
                let taken = self
                    .parent()
                    .source()
                    .and_then(|source| source.take(rows, &names));
                let batch = match taken {
                    Some(batch) => {
                        let batch = batch?;
                        let positions = names
                            .iter()
                            .map(|n| batch.schema().index_of(n))
                            .collect::<std::result::Result<Vec<_>, _>>()?;
                        batch.project(&positions)?
                    }
                    None => {
                        let rows: Vec<usize> = rows.iter().map(|&r| r as usize).collect();
                        self.read_rows(&rows, columns)?
                    }
                };
                batch.columns().to_vec()
            }
            Effect::Insert { at, count } => {
                let (at, count) = (*at, *count);
                let before = range.start.min(at)..range.end.min(at);
                let empty = range.start.max(at).min(at + count)..range.end.max(at).min(at + count);
                let after = range.start.max(at + count) - count..range.end.max(at + count) - count;
                let mut parts = Vec::new();
                if !before.is_empty() {
                    parts.push(self.parent().read(before, columns)?);
                }
                if !empty.is_empty() {
                    let nulls = schema
                        .fields()
                        .iter()
                        .map(|f| arrow::array::new_null_array(f.data_type(), empty.len()))
                        .collect();
                    let options = RecordBatchOptions::new().with_row_count(Some(empty.len()));
                    parts.push(RecordBatch::try_new_with_options(
                        schema.clone(),
                        nulls,
                        &options,
                    )?);
                }
                if !after.is_empty() {
                    parts.push(self.parent().read(after, columns)?);
                }
                let parts: Vec<RecordBatch> = parts
                    .into_iter()
                    .map(|b| {
                        RecordBatch::try_new_with_options(
                            schema.clone(),
                            b.columns().to_vec(),
                            &RecordBatchOptions::new().with_row_count(Some(b.num_rows())),
                        )
                    })
                    .collect::<std::result::Result<_, _>>()?;
                concat_batches(&schema, &parts)?.columns().to_vec()
            }
            Effect::Rows(selection) => {
                let runs = selection.runs(range.clone());
                let parts = groups(&runs)
                    .map(|group| self.read_group(group, columns))
                    .collect::<Result<Vec<_>>>()?;
                let input_schema = Arc::new(self.parent().schema.project(columns)?);
                concat_batches(&input_schema, &parts)?.columns().to_vec()
            }
        };
        Ok(RecordBatch::try_new_with_options(schema, arrays, &options)?)
    }

    /// `columns` of a step deriving columns: input columns from the input,
    /// new ones kept or derived now.
    fn read_derived(
        &self,
        map: &[Col],
        range: Range<usize>,
        schema: &Schema,
        columns: &[usize],
    ) -> Result<Vec<ArrayRef>> {
        let input: Vec<usize> = columns
            .iter()
            .filter_map(|&c| match map[c] {
                Col::Input(i) => Some(i),
                Col::New(_) => None,
            })
            .collect();
        // None of the input's columns: not read (a read of no columns
        // isn't a batch for every effect).
        let from_input = match input.is_empty() {
            true => Vec::new(),
            false => self
                .parent()
                .read(range.clone(), &input)?
                .columns()
                .to_vec(),
        };
        let wants_new = columns.iter().any(|&c| matches!(map[c], Col::New(_)));
        let new: Vec<ArrayRef> = match (wants_new, self.derived.get(), &self.step) {
            (false, _, _) | (true, None, None) => Vec::new(),
            (true, Some(table), _) => {
                let names: Vec<String> = new_positions(map)
                    .into_iter()
                    .map(|i| self.schema.field(i).name().clone())
                    .collect();
                table
                    .read_columns(range.clone(), &names)?
                    .columns()
                    .to_vec()
            }
            (true, None, Some(step)) => {
                let input = self.parent.as_ref().ok_or_else(|| invalid!(ComputeFirst))?;
                step.derive(input, range.clone())?
            }
        };
        let mut from_input = from_input.iter();
        columns
            .iter()
            .zip(schema.fields())
            .map(|(&c, field)| match map[c] {
                Col::Input(_) => Ok(from_input
                    .next()
                    .cloned()
                    .unwrap_or_else(|| arrow::array::new_empty_array(field.data_type()))),
                Col::New(j) => new.get(j).cloned().ok_or_else(|| invalid!(ComputeFirst)),
            })
            .collect()
    }

    /// Input rows `rows` (in any order) of `columns`, in that order: read in
    /// spans of rows close together, then put in order.
    fn read_rows(&self, rows: &[usize], columns: &[usize]) -> Result<RecordBatch> {
        let mut sorted: Vec<usize> = rows.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let runs: Vec<Range<usize>> =
            sorted
                .iter()
                .fold(Vec::new(), |mut runs: Vec<Range<usize>>, &r| {
                    match runs.last_mut() {
                        Some(run) if run.end == r => run.end += 1,
                        _ => runs.push(r..r + 1),
                    }
                    runs
                });
        let parts = groups(&runs)
            .map(|group| self.read_group(group, columns))
            .collect::<Result<Vec<_>>>()?;
        let input_schema = Arc::new(self.parent().schema.project(columns)?);
        let all = concat_batches(&input_schema, &parts)?;
        let at: UInt32Array = rows
            .iter()
            .map(|r| sorted.partition_point(|s| s < r) as u32)
            .collect();
        Ok(take_record_batch(&all, &at)?)
    }

    /// A node reading `effect` over `parent`, with its columns, outside any
    /// chain: to read a computed order or selection.
    pub(crate) fn over(parent: &Arc<Node>, effect: Effect) -> Self {
        Self::new(
            Some(parent.clone()),
            None,
            parent.schema.clone(),
            effect,
            parent.file.clone(),
        )
    }

    /// `effect` (with output `schema`) over `input`, read whole and kept as
    /// a table: for buffers.
    pub(crate) fn kept(
        input: &Arc<Node>,
        schema: SchemaRef,
        effect: Effect,
        context: &Context,
    ) -> Result<Effect> {
        let node = Arc::new(Self::new(
            Some(input.clone()),
            None,
            schema.clone(),
            effect,
            input.file.clone(),
        ));
        let progress = context.progress.as_ref().map(|p| (p, Task::Computing));
        let read_all = |node: &Arc<Node>, progress| -> Result<Vec<RecordBatch>> {
            Ok(node
                .read_parallel(None, progress, |batches, _| Ok(batches))
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect())
        };
        let batches = read_all(&node, progress)?;
        let rebuild = move || read_all(&node, None);
        Ok(Effect::Data(Table::with_rebuild(
            schema,
            batches,
            Some(Box::new(rebuild)),
        )?))
    }

    /// The input rows of `runs` (close together), read as one span.
    fn read_group(&self, runs: &[Range<usize>], columns: &[usize]) -> Result<RecordBatch> {
        let span = runs[0].start..runs[runs.len() - 1].end;
        let batch = self.parent().read(span.clone(), columns)?;
        if runs.len() == 1 {
            return Ok(batch);
        }
        let indices: UInt32Array = runs
            .iter()
            .flat_map(|run| run.clone())
            .map(|row| (row - span.start) as u32)
            .collect();
        Ok(take_record_batch(&batch, &indices)?)
    }

    /// Every row of `columns` (output positions; `None` for all), read in
    /// pieces on several threads and handed to `map` in order, with the
    /// first row of each. The rows done are counted in `progress`, which
    /// can cancel the read.
    pub(crate) fn read_parallel<T: Send + 'static>(
        self: &Arc<Self>,
        columns: Option<Vec<usize>>,
        progress: Option<(&Progress, Task)>,
        map: impl Fn(Vec<RecordBatch>, usize) -> Result<T> + Send + Sync + 'static,
    ) -> crate::parallel::Ordered<T> {
        let node = self.clone();
        let columns = columns.unwrap_or_else(|| (0..self.schema.fields().len()).collect());
        in_pieces(
            self.rows(),
            progress,
            move |window| node.read(window, &columns),
            map,
        )
    }

    /// Like [`Self::read_parallel`], with each window of rows handed to
    /// `read`, which reads what it needs of this node (or nothing).
    pub(crate) fn windows_parallel<B: Send + 'static, T: Send + 'static>(
        self: &Arc<Self>,
        progress: Option<(&Progress, Task)>,
        read: impl Fn(&Arc<Node>, Range<usize>) -> Result<B> + Send + Sync + 'static,
        map: impl Fn(Vec<B>, usize) -> Result<T> + Send + Sync + 'static,
    ) -> crate::parallel::Ordered<T> {
        let node = self.clone();
        in_pieces(
            self.rows(),
            progress,
            move |window| read(&node, window),
            map,
        )
    }

    /// The row groups (or pages) of the file the output is read from, with
    /// the statistics of `names` (output columns): when rows come from a
    /// file through steps that keep, pick or reorder them. Columns a step
    /// makes or changes have none.
    pub(crate) fn row_groups(&self, names: &[String]) -> Option<Groups> {
        let input = |map: &dyn Fn(usize) -> Option<usize>| -> Option<Groups> {
            let parent = self.parent();
            let pairs: Vec<(String, String)> = names
                .iter()
                .filter_map(|name| {
                    let from = map(self.schema.index_of(name).ok()?)?;
                    Some((name.clone(), parent.schema.field(from).name().clone()))
                })
                .collect();
            let inputs: Vec<String> = pairs.iter().map(|(_, from)| from.clone()).collect();
            Some(parent.row_groups(&inputs)?.renamed(&pairs))
        };
        match self.resolved().ok()? {
            Effect::Data(source) => source.row_groups(names),
            Effect::Columns(map) => input(&|i| Some(map[i])),
            Effect::Derived(map) => input(&|i| match map[i] {
                Col::Input(j) => Some(j),
                Col::New(_) => None,
            }),
            Effect::Patch(table) => {
                let patched = table.schema();
                input(&|i| {
                    let name = self.schema.field(i).name();
                    patched.index_of(name).is_err().then_some(i)
                })
            }
            Effect::Rows(selection) => Some(
                self.parent()
                    .row_groups(names)?
                    .kept(|row| selection.kept_before(row)),
            ),
            Effect::Order(order) => {
                Some(self.parent().row_groups(names)?.reordered(order.values()))
            }
            _ => None,
        }
    }
}

/// Rows `runs` of `batch`, whose first row is row `start`, one run after
/// another.
pub(crate) fn take_runs(
    batch: &RecordBatch,
    start: usize,
    runs: &[Range<usize>],
) -> Result<RecordBatch> {
    if let [run] = runs {
        return Ok(batch.slice(run.start - start, run.len()));
    }
    let parts: Vec<RecordBatch> = runs
        .iter()
        .map(|r| batch.slice(r.start - start, r.len()))
        .collect();
    let rows = parts.iter().map(RecordBatch::num_rows).sum();
    if batch.num_columns() == 0 {
        let options = RecordBatchOptions::new().with_row_count(Some(rows));
        return Ok(RecordBatch::try_new_with_options(
            batch.schema(),
            vec![],
            &options,
        )?);
    }
    Ok(concat_batches(&batch.schema(), &parts)?)
}

/// Positions of the new columns in a deriving step's output, in order.
fn new_positions(map: &[Col]) -> Vec<usize> {
    let mut new: Vec<(usize, usize)> = map
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match c {
            Col::New(j) => Some((*j, i)),
            Col::Input(_) => None,
        })
        .collect();
    new.sort_unstable();
    new.into_iter().map(|(_, i)| i).collect()
}

/// The new columns of `step` (with the fields of `schema`) for every row of
/// its input.
fn derive_all(
    input: &Arc<Node>,
    step: &Arc<dyn Step>,
    schema: &SchemaRef,
    progress: Option<(&Progress, Task)>,
) -> Result<Vec<RecordBatch>> {
    let (node, step, schema) = (input.clone(), step.clone(), schema.clone());
    let read = move |window: Range<usize>| {
        let rows = window.len();
        let columns = step.derive(&node, window)?;
        let options = RecordBatchOptions::new().with_row_count(Some(rows));
        Ok(RecordBatch::try_new_with_options(
            schema.clone(),
            columns,
            &options,
        )?)
    };
    Ok(
        in_pieces(input.rows(), progress, read, |batches, _| Ok(batches))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect(),
    )
}

/// `rows` rows read by `read` (a batch, or what it makes of one), window
/// by window, in pieces on several
/// threads, handed to `map` in order with the first row of each.
fn in_pieces<B: Send + 'static, T: Send + 'static>(
    rows: Result<usize>,
    progress: Option<(&Progress, Task)>,
    read: impl Fn(Range<usize>) -> Result<B> + Send + Sync + 'static,
    map: impl Fn(Vec<B>, usize) -> Result<T> + Send + Sync + 'static,
) -> crate::parallel::Ordered<T> {
    let (rows, error) = match rows {
        Ok(rows) => (rows, None),
        Err(e) => (0, Some(e)),
    };
    let progress = progress.map(|(progress, task)| {
        progress.start(task, rows as u64);
        progress.clone()
    });
    let pieces = match error {
        Some(_) => 1,
        None => rows.div_ceil(UNIT_ROWS),
    };
    crate::parallel::ordered(pieces, crate::parallel::threads(), move |piece| {
        if let Some(error) = &error {
            return Err(error.clone());
        }
        let first = piece * UNIT_ROWS;
        let end = (first + UNIT_ROWS).min(rows);
        let batches = (first..end)
            .step_by(PASS_ROWS)
            .map(|start| {
                let window = start..(start + PASS_ROWS).min(end);
                if let Some(progress) = &progress {
                    progress.advance(window.len() as u64)?;
                }
                read(window)
            })
            .collect::<Result<Vec<_>>>()?;
        map(batches, first)
    })
}

impl Drop for Node {
    /// Drops long chains one node at a time, not by recursion.
    fn drop(&mut self) {
        let mut parent = self.parent.take();
        while let Some(node) = parent {
            parent = match Arc::try_unwrap(node) {
                Ok(mut node) => node.parent.take(),
                Err(_) => None,
            };
        }
    }
}

/// `runs` in groups whose rows are close enough to read together.
fn groups(runs: &[Range<usize>]) -> impl Iterator<Item = &[Range<usize>]> {
    runs.chunk_by(|a, b| b.start - a.end <= GAP_ROWS)
}
