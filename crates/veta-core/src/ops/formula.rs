//! Formula steps: a column computed from an expression, and a filter that
//! keeps the rows where an expression holds.

use std::ops::Range;
use std::sync::{Arc, Mutex, Weak};

use arrow::array::BooleanArray;
use arrow::buffer::BooleanBuffer;
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::{RecordBatch, RecordBatchOptions};

use super::derive::ColumnOp;
use crate::display::type_name;
use crate::error::{Result, invalid};
use crate::expr::{Expr, Invalid, Prepared, booleans, nulls_false};
use crate::plan::{Context, Effect, Node, Planned, Rows, Selection, Step, Task};
use crate::recipe::Op;

/// Rows around a range read to compute differences and rolling windows for
/// it alone, at most (or as many as the range has); past that their whole
/// column is computed once.
const AROUND: usize = 4096;

/// `expr` as formula text.
fn formula_text(expr: &Expr) -> Result<String> {
    expr.to_formula().ok_or_else(|| invalid!(NoFormulaText))
}

/// The column `name` computed from `expr`: in place of a column of that
/// name, or added at the end.
#[derive(Debug)]
pub(crate) struct Formula {
    pub(crate) name: String,
    pub(crate) expr: Expr,
    pub(crate) invalid: Invalid,
    /// Its whole-column results for the last input, computed once.
    pub(crate) prepared: Mutex<Option<(Weak<Node>, Arc<Prepared>)>>,
}

impl Formula {
    pub(crate) fn new(name: String, expr: Expr, invalid: Invalid) -> Self {
        Formula {
            name,
            expr,
            invalid,
            prepared: Mutex::new(None),
        }
    }

    /// Its whole-column results for `rows` of `input`: when they only look
    /// at a few rows around each (differences, rolling windows) and aren't
    /// computed yet, from those rows alone (#238); else over every row.
    fn prepared_for(&self, input: &Arc<Node>, rows: Range<usize>) -> Result<Arc<Prepared>> {
        if !self.expr.has_whole_column() {
            return Ok(Arc::default());
        }
        if let Some(prepared) = self.cached(input) {
            return Ok(prepared);
        }
        match self.expr.reach(input.schema())? {
            Some((before, after)) if before + after <= AROUND.max(rows.len()) => Ok(Arc::new(
                self.expr
                    .prepare_rows(input, rows, (before, after), self.invalid)?,
            )),
            _ => self.prepared(input),
        }
    }

    /// Its whole-column results over `input`, if computed.
    fn cached(&self, input: &Arc<Node>) -> Option<Arc<Prepared>> {
        let cache = self.prepared.lock().unwrap_or_else(|e| e.into_inner());
        cache
            .as_ref()
            .filter(|(node, _)| node.upgrade().is_some_and(|n| Arc::ptr_eq(&n, input)))
            .map(|(_, prepared)| prepared.clone())
    }

    /// Its whole-column results over `input`.
    fn prepared(&self, input: &Arc<Node>) -> Result<Arc<Prepared>> {
        if !self.expr.has_whole_column() {
            return Ok(Arc::default());
        }
        // Held while computing, so pieces read at once compute it once.
        let mut cache = self.prepared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((node, prepared)) = cache.as_ref()
            && node.upgrade().is_some_and(|n| Arc::ptr_eq(&n, input))
        {
            return Ok(prepared.clone());
        }
        let prepared = Arc::new(self.expr.prepare(input, self.invalid, None)?);
        *cache = Some((Arc::downgrade(input), prepared.clone()));
        Ok(prepared)
    }

    fn with_values(
        &self,
        batch: &RecordBatch,
        schema: &Arc<Schema>,
        first_row: usize,
        prepared: &Prepared,
    ) -> Result<RecordBatch> {
        let values = self
            .expr
            .eval_prepared(batch, first_row, self.invalid, prepared)?;
        let mut columns = batch.columns().to_vec();
        match batch.schema().index_of(&self.name) {
            Ok(i) => columns[i] = values,
            Err(_) => columns.push(values),
        }
        Ok(RecordBatch::try_new(schema.clone(), columns)?)
    }
}

impl ColumnOp for Formula {
    fn op(&self) -> Result<Op> {
        Ok(Op::ApplyFormula {
            name: self.name.clone(),
            formula: formula_text(&self.expr)?,
            invalid: self.invalid,
        })
    }

    fn reads(&self, schema: &Schema) -> Vec<String> {
        let mut reads = self.expr.columns();
        // A column it replaces is read too, so it isn't passed through.
        if schema.index_of(&self.name).is_ok() && !reads.contains(&self.name) {
            reads.push(self.name.clone());
        }
        reads
    }

    fn fields(&self, schema: &Schema) -> Result<Vec<Field>> {
        if self.name.trim().is_empty() {
            return Err(invalid!(ColumnNameEmpty));
        }
        let field = Field::new(&self.name, self.expr.data_type(schema)?, true);
        let mut fields: Vec<Field> = schema.fields().iter().map(|f| f.as_ref().clone()).collect();
        match schema.index_of(&self.name) {
            Ok(i) => fields[i] = field,
            Err(_) => fields.push(field),
        }
        Ok(fields)
    }

    fn apply(
        &self,
        batch: &RecordBatch,
        schema: &Arc<Schema>,
        first_row: usize,
    ) -> Result<RecordBatch> {
        self.with_values(batch, schema, first_row, &Prepared::default())
    }

    fn apply_from(
        &self,
        input: &Arc<Node>,
        batch: &RecordBatch,
        schema: &Arc<Schema>,
        first_row: usize,
    ) -> Result<RecordBatch> {
        let rows = first_row..first_row + batch.num_rows();
        let prepared = self.prepared_for(input, rows)?;
        self.with_values(batch, schema, first_row, &prepared)
    }
}

/// Keeps the rows where `condition` is true (null counts as false).
#[derive(Debug)]
pub(crate) struct Filter {
    pub(crate) condition: Expr,
}

impl Filter {
    /// The rows of `input` (of `rows` rows) in row groups or pages of its
    /// file where the condition can't hold, by their statistics: they
    /// aren't read. Neighbouring ones come as one range.
    fn ruled_out(&self, input: &Node, rows: usize) -> Vec<Range<usize>> {
        match input.row_groups(&self.condition.columns()) {
            Some(groups) if groups.len() == rows => self.condition.ruled_out(&groups),
            _ => Vec::new(),
        }
    }

    /// Positions of the columns the condition reads.
    fn positions(&self, schema: &Schema) -> Result<Vec<usize>> {
        self.condition
            .columns()
            .iter()
            .map(|name| {
                schema
                    .index_of(name)
                    .map_err(|_| invalid!(ColumnNotFound, column = name))
            })
            .collect()
    }
}

impl Step for Filter {
    fn op(&self) -> Result<Op> {
        Ok(Op::Filter {
            condition: formula_text(&self.condition)?,
        })
    }

    fn plan(&self, input: &Arc<Node>, _context: &Context) -> Result<Planned> {
        let t = self.condition.data_type(input.schema())?;
        if !matches!(t, DataType::Boolean | DataType::Null) {
            return Err(invalid!(FilterNeedsCondition, data_type = type_name(&t)));
        }
        self.positions(input.schema())?;
        Ok(Planned {
            schema: input.schema().clone(),
            effect: Effect::Later,
            file: None,
        })
    }

    fn compute(&self, input: &Arc<Node>, context: &Context) -> Result<Effect> {
        let rows = input.rows()?;
        let positions = self.positions(input.schema())?;
        let progress = context.progress.as_ref();
        let prepared = Arc::new(self.condition.prepare(input, Invalid::Nan, progress)?);
        let mut keep: Vec<bool> = Vec::with_capacity(rows);
        if positions.is_empty() {
            // A condition on no column: evaluated once over all the rows.
            let options = RecordBatchOptions::new().with_row_count(Some(rows));
            let batch =
                RecordBatch::try_new_with_options(Arc::new(Schema::empty()), vec![], &options)?;
            keep.extend(held(&self.condition, &batch, 0, &prepared)?.values().iter());
        } else {
            let condition = self.condition.clone();
            let skip = self.ruled_out(input, rows);
            let progress = progress.map(|p| (p, Task::Computing));
            let pieces = input.windows_parallel(
                progress,
                move |input, window| {
                    let kept = kept_runs(&window, &skip);
                    if kept.first() == Some(&window) {
                        let batch = input.read(window.clone(), &positions)?;
                        return held(&condition, &batch, window.start, &prepared);
                    }
                    // Only the rows not ruled out are read (whole pages
                    // of a file are skipped), each run with its own row
                    // numbers.
                    let mut mask = vec![false; window.len()];
                    if kept.is_empty() {
                        return Ok(BooleanArray::from(mask));
                    }
                    let batch = input.read_runs(&kept, &positions)?;
                    let mut at = 0;
                    for run in kept {
                        let part = batch.slice(at, run.len());
                        at += run.len();
                        let held = held(&condition, &part, run.start, &prepared)?;
                        let start = run.start - window.start;
                        for (i, keep) in held.values().iter().enumerate() {
                            mask[start + i] = keep;
                        }
                    }
                    Ok(BooleanArray::from(mask))
                },
                |masks, _| Ok(masks),
            );
            for piece in pieces {
                for mask in piece? {
                    keep.extend(mask.values().iter());
                }
            }
        }
        let selection = Selection::new(Rows::Mask(BooleanBuffer::from(keep)), rows, false)?;
        Ok(Effect::Rows(Arc::new(selection)))
    }
}

/// The rows of `window` outside the sorted, apart ranges `skip`.
fn kept_runs(window: &Range<usize>, skip: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut runs = Vec::new();
    let mut at = window.start;
    let first = skip.partition_point(|s| s.end <= window.start);
    for s in &skip[first..] {
        if s.start >= window.end {
            break;
        }
        if s.start > at {
            runs.push(at..s.start);
        }
        at = at.max(s.end);
    }
    if at < window.end {
        runs.push(at..window.end);
    }
    runs
}

/// Where `condition` holds in `batch`, nulls as false.
fn held(
    condition: &Expr,
    batch: &RecordBatch,
    first_row: usize,
    prepared: &Prepared,
) -> Result<BooleanArray> {
    let values = condition.eval_prepared(batch, first_row, Invalid::Nan, prepared)?;
    Ok(nulls_false(booleans(&values)?))
}

#[cfg(test)]
mod tests {
    use veta_testkit::{TempDir, fixtures};

    use super::*;
    use arrow::array::AsArray;

    use crate::expr::col;
    use crate::ops::rows::{KeepRows, Reverse};
    use crate::sources::ReadParquet;

    fn lazy() -> Context {
        Context {
            lazy: true,
            progress: None,
        }
    }

    /// A file of ids 0–299,999 in row groups of 100,000 rows.
    fn file(dir: &TempDir) -> Arc<Node> {
        let path = dir.path().join("large.parquet");
        fixtures::large(&path, 300_000, 100_000);
        Node::empty()
            .push(Arc::new(ReadParquet { path }), &lazy())
            .unwrap()
    }

    /// The ids `node` keeps.
    fn ids(node: &Arc<Node>) -> Vec<i64> {
        let id = node.schema().index_of("id").unwrap();
        let batch = node.read(0..node.rows().unwrap(), &[id]).unwrap();
        let ids = batch
            .column(0)
            .as_primitive::<arrow::datatypes::Int64Type>();
        ids.values().to_vec()
    }

    fn filter(node: &Arc<Node>, condition: Expr) -> Arc<Node> {
        node.push(Arc::new(Filter { condition }), &lazy()).unwrap()
    }

    #[test]
    fn rules_out_row_groups_and_pages_by_statistics() {
        let dir = TempDir::new();
        let file = file(&dir);
        let ruled_out = |condition: Expr| Filter { condition }.ruled_out(&file, 300_000);
        assert_eq!(ruled_out(col("id").greater_eq(200_000)), vec![(0..200_000)]);
        // Pages rule out more than row groups: only the pages around the
        // range are left.
        let out = ruled_out(col("id").between(150_000, 160_000));
        let [before, after] = &out[..] else {
            panic!("{out:?}")
        };
        assert_eq!((before.start, after.end), (0, 300_000));
        assert!(before.end <= 150_000 && after.start > 160_000);
        assert!(after.start - before.end < 60_000, "{out:?}");
        // One column against another.
        assert!(ruled_out(col("id").less(col("value"))).len() == 1);
        let filtered = filter(&file, col("id").between(150_000, 160_000));
        assert_eq!(ids(&filtered), (150_000..=160_000).collect::<Vec<_>>());
        // Text: labels "row-<id>" starting with "row-2999".
        let text = crate::expr::text::starts_with(col("label"), "row-2999");
        let filtered = filter(&file, text.clone());
        let expected: Vec<i64> = (0..300_000)
            .filter(|i| i.to_string().starts_with("2999"))
            .collect();
        assert_eq!(ids(&filtered), expected);
        assert!(!ruled_out(text).is_empty());
    }

    #[test]
    fn rules_out_rows_after_row_steps() {
        let dir = TempDir::new();
        let file = file(&dir);
        let first = filter(&file, col("id").greater_eq(100_000));
        let ruled_out = |input: &Arc<Node>, condition: Expr| {
            Filter { condition }.ruled_out(input, input.rows().unwrap())
        };
        // After a filter: rows 0–199,999 are ids 100,000–299,999.
        let out = ruled_out(&first, col("id").less(150_000));
        assert_eq!(out.last().map(|r| r.end), Some(200_000));
        assert!(out[0].start > 50_000 && out[0].start < 110_000, "{out:?}");
        let second = filter(&first, col("id").less(150_000));
        assert_eq!(ids(&second), (100_000..150_000).collect::<Vec<_>>());
        // After keeping rows, and reversing them.
        let kept = file
            .push(
                Arc::new(KeepRows {
                    rows: (250_000..300_000).into(),
                    drop: false,
                }),
                &lazy(),
            )
            .unwrap();
        // The page holding row 250,000 starts before it.
        let out = ruled_out(&kept, col("id").less(250_000));
        assert!(matches!(&out[..], [r] if r.start < 25_000 && r.end == 50_000));
        let reversed = file.push(Arc::new(Reverse), &lazy()).unwrap();
        let out = ruled_out(&reversed, col("id").less(10));
        assert_eq!(out.first().map(|r| r.start), Some(0));
        assert!(out[0].end > 270_000, "{out:?}");
        let filtered = filter(&reversed, col("id").less(10));
        assert_eq!(ids(&filtered), (0..10).rev().collect::<Vec<_>>());
    }

    #[test]
    fn windows_from_the_rows_around() {
        use crate::expr::stats::{diff, pct_change, rolling_max, rolling_mean, rolling_sum};
        let dir = TempDir::new();
        let path = dir.path().join("small.parquet");
        fixtures::large(&path, 20_000, 5_000);
        let input = Node::empty()
            .push(Arc::new(ReadParquet { path }), &lazy())
            .unwrap();
        let square = || col("id") * col("id");
        let formulas = [
            rolling_mean(square(), 5),
            diff(square(), 3),
            diff(square(), -2),
            rolling_sum(diff(square(), 1), 4) + pct_change(col("value"), 2),
            rolling_max(square(), 5_000),
        ];
        for expr in formulas {
            let around = Arc::new(Formula::new("f".into(), expr.clone(), Invalid::Nan));
            let node = input.push(around.clone(), &lazy()).unwrap();
            let whole = Arc::new(Formula::new("f".into(), expr, Invalid::Nan));
            whole.prepared(&input).unwrap();
            let reference = input.push(whole, &lazy()).unwrap();
            let f = node.schema().index_of("f").unwrap();
            for range in [0..8, 4_996..5_004, 19_995..20_005] {
                assert_eq!(
                    node.read(range.clone(), &[f]).unwrap().column(0),
                    reference.read(range.clone(), &[f]).unwrap().column(0),
                    "{range:?}"
                );
            }
            // Short windows don't compute the whole column; a long one
            // does, once.
            let computed = around.cached(&input).is_some();
            assert_eq!(
                computed,
                around.expr.reach(input.schema()).unwrap().unwrap().0 > AROUND
            );
        }
    }
}
