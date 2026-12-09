//! Reading rows: the window of formatted rows, background reads and the
//! temporary filter view.

use super::*;

/// Rows to read off the UI thread (see [`GridView::take_read`]).
#[derive(Debug, Clone)]
pub struct RowRead {
    pub id: u64,
    /// The frame shown (after the steps shown, or filtered).
    pub(super) frame: DataFrame,
    pub(super) range: Range<usize>,
}

impl RowRead {
    /// Reads the rows; slow for paged documents, so run it on a thread.
    pub fn run(&self) -> veta_core::Result<RecordBatch> {
        self.frame.rows(self.range.clone())
    }
}

/// The document's output with a filter applied, computed in the background.
#[derive(Debug, Clone)]
pub(super) struct FilterView {
    pub(super) filter: Filter,
    pub(super) frame: DataFrame,
}

impl FilterView {
    fn ready(&self) -> bool {
        self.frame.pending_step().is_none() && self.frame.broken_step().is_none()
    }
}

impl GridView {
    /// Number of steps shown, if previewing an earlier step.
    pub fn preview(&self) -> Option<usize> {
        self.at
    }

    /// Shows the data after `at` steps (`None`: after all evaluated steps).
    /// Clears the filter, if any.
    pub fn set_preview(&mut self, at: Option<usize>, document: &Document) {
        // Other rows show after another step or without the filter.
        if at != self.at || self.filter.is_some() {
            self.close_all();
        }
        self.at = at;
        self.filter = None;
        self.refresh(document);
    }

    /// The temporary filter, if one is on.
    pub fn filter(&self) -> Option<&Filter> {
        self.filter.as_ref().map(|f| &f.filter)
    }

    /// Shows the document filtered by `view` (a filter and the document's
    /// output with it applied), or unfiltered.
    pub fn set_filter(&mut self, view: Option<(Filter, DataFrame)>, document: &Document) {
        self.at = None;
        self.filter = view.map(|(filter, frame)| FilterView { filter, frame });
        self.close_all();
        self.refresh(document);
    }

    /// The filter's computation, while it still needs running.
    pub fn filter_job(&self) -> Option<ComputeJob> {
        let view = self.filter.as_ref()?;
        view.frame.pending_step().map(|step| ComputeJob {
            count: None,
            frame: view.frame.clone(),
            step,
        })
    }

    /// Whether `frame` is the filtered frame shown.
    pub fn filter_wants(&self, frame: &DataFrame) -> bool {
        self.filter.as_ref().is_some_and(|f| f.frame.is_same(frame))
    }

    /// Why the filter failed, if it did.
    pub fn filter_failure(&self) -> Option<veta_core::Error> {
        self.filter.as_ref()?.frame.broken_step().map(|(_, e)| e)
    }

    /// Shows the filtered rows, once computed.
    pub fn filter_computed(&mut self, document: &Document) {
        self.close_all();
        self.refresh(document);
    }

    /// Rows shown and rows in the document, while a filter is on and
    /// computed.
    pub fn filter_counts(&self, document: &Document) -> Option<(usize, usize)> {
        let view = self.view()?;
        Some((view.num_rows().unwrap_or(0), document.num_rows()))
    }

    /// The computed filter view, if any.
    pub(super) fn view(&self) -> Option<&DataFrame> {
        self.filter.as_ref().filter(|f| f.ready()).map(|f| &f.frame)
    }

    /// The step count whose output is shown.
    pub(super) fn level(&self, document: &Document) -> usize {
        let evaluated = document.evaluated_steps();
        self.at.map_or(evaluated, |at| at.min(evaluated))
    }

    /// Re-reads the document after it changed: columns (keeping the widths
    /// of columns that still exist), row count, selection and visible rows.
    pub fn refresh(&mut self, document: &Document) {
        let old: Vec<Column> = std::mem::take(&mut self.columns);
        let level = self.level(document);
        let schema = match self.view() {
            Some(view) => view.schema(),
            None => document
                .schema_at(level)
                .unwrap_or_else(|| document.schema()),
        };
        let mut fresh = Vec::new();
        self.columns = display_columns(&schema, &self.expanded);
        for (i, column) in self.columns.iter_mut().enumerate() {
            // A column whose type changed is fitted again.
            match old
                .iter()
                .find(|c| c.key == column.key && c.type_name == column.type_name)
            {
                Some(kept) => column.width = kept.width,
                None => {
                    column.width = MIN_FITTED_WIDTH;
                    fresh.push(i);
                }
            }
        }
        let num_rows = match self.view() {
            Some(view) => view.num_rows().unwrap_or(0),
            None => document.num_rows_at(level).unwrap_or(0),
        };
        // Row numbers mean other rows now.
        if num_rows != self.num_rows {
            self.close_all();
        }
        self.num_rows = num_rows;
        let before = self.selected;
        self.selected = self.selected.and_then(|(r, c)| {
            (self.num_rows > 0 && !self.columns.is_empty())
                .then(|| (r.min(self.num_rows - 1), c.min(self.columns.len() - 1)))
        });
        if self.selected != before {
            self.set_item(None);
        }
        // Whole rows or columns past the end are cut back (dropped if none
        // are left).
        let clamp =
            |(a, b): (usize, usize), n: usize| (n > 0).then(|| (a.min(n - 1), b.min(n - 1)));
        self.span = match self.span {
            Span::Columns(a, b) => {
                clamp((a, b), self.columns.len()).map_or(Span::Cell, |(a, b)| Span::Columns(a, b))
            }
            Span::Rows(a, b) => {
                clamp((a, b), self.num_rows).map_or(Span::Cell, |(a, b)| Span::Rows(a, b))
            }
            span => span,
        };
        self.set_scroll(self.first_row, self.scroll_x);
        self.load(document, true);
        for i in fresh {
            self.fit_column(i);
        }
    }

    /// Reads rows in the background while scrolling (for paged documents).
    pub fn set_background(&mut self, on: bool) {
        self.background = on;
    }

    /// Makes sure `cells` covers the rows in view, reading a margin of one
    /// screen above and below so small scrolls don't hit the document.
    pub(super) fn load(&mut self, document: &Document, force: bool) {
        let needed = self.first_row..(self.first_row + self.visible_rows + 1).min(self.num_rows);
        let window_end = self.window_start + self.cells.len();
        if !force && needed.start >= self.window_start && needed.end <= window_end {
            self.format_cells();
            return;
        }
        let start = self.first_row.saturating_sub(self.visible_rows);
        let end = (self.first_row + 2 * self.visible_rows + 1).min(self.num_rows);
        // Scrolling in the background mode reads off the UI thread; a read
        // already on its way for these rows is waited for.
        if self.background && !force {
            if let Some((_, range)) = &self.reading
                && needed.start >= range.start
                && needed.end <= range.end
            {
                return;
            }
            self.next_read += 1;
            let frame = match self.view() {
                Some(view) => view.clone(),
                None => document.frame_at(self.level(document)),
            };
            self.wanted = Some(RowRead {
                id: self.next_read,
                frame,
                range: start..end,
            });
            self.reading = Some((self.next_read, start..end));
            return;
        }
        // A synchronous read replaces any read on its way.
        self.reading = None;
        self.wanted = None;
        let batch = match self.view() {
            Some(view) => view.rows(start..end),
            None => document.read_at(self.level(document), start..end),
        };
        self.install(start, batch);
    }

    /// The read the app should run in the background, if one is wanted.
    pub fn take_read(&mut self) -> Option<RowRead> {
        self.wanted.take()
    }

    /// Uses the rows read by [`RowRead`] `id`, unless a newer read replaced
    /// it; then makes sure the rows now in view are loaded.
    pub fn install_read(
        &mut self,
        id: u64,
        result: veta_core::Result<RecordBatch>,
        document: &Document,
    ) {
        let Some((current, range)) = self.reading.clone() else {
            return;
        };
        if current != id {
            return;
        }
        self.reading = None;
        self.install(range.start, result);
        self.load(document, false);
    }

    /// Makes `batch` the loaded rows, starting at row `start`, and formats
    /// the columns around the view.
    fn install(&mut self, start: usize, batch: veta_core::Result<RecordBatch>) {
        match batch.and_then(|batch| self.display_batch(batch)) {
            Ok(batch) => {
                self.window_start = start;
                self.cells = vec![vec![None; batch.num_columns()]; batch.num_rows()];
                self.formatted = vec![false; batch.num_columns()];
                self.batch = Some(batch);
                self.error = None;
                self.format_cells();
            }
            Err(e) => self.failed(e),
        }
        self.build_trees();
    }

    fn failed(&mut self, error: veta_core::Error) {
        self.cells.clear();
        self.formatted.clear();
        self.batch = None;
        self.error = Some(crate::i18n::errors::error_text(&error));
    }

    /// Screen columns to have as text: those within a screen's width of the
    /// view, and the selected one.
    fn wanted_columns(&self) -> Vec<bool> {
        let (from, to) = (
            self.scroll_x - self.body_width,
            self.scroll_x + 2.0 * self.body_width,
        );
        let mut x = 0.0;
        let mut wanted: Vec<bool> = self
            .columns
            .iter()
            .map(|c| {
                let (left, right) = (x, x + c.width);
                x = right;
                right >= from && left <= to
            })
            .collect();
        if let Some((_, c)) = self.selected
            && let Some(w) = wanted.get_mut(c)
        {
            *w = true;
        }
        wanted
    }

    /// Formats the loaded rows' wanted columns not yet formatted, and
    /// forgets the others' text: a file with thousands of columns only
    /// formats those near the view (#55).
    pub(super) fn format_cells(&mut self) {
        let Some(batch) = &self.batch else {
            return;
        };
        let wanted = self.wanted_columns();
        if wanted.len() != batch.num_columns() || self.formatted.len() != wanted.len() {
            // Out of step with the columns; the next load formats them.
            return;
        }
        let new: Vec<usize> = (0..wanted.len())
            .filter(|&i| wanted[i] && !self.formatted[i])
            .collect();
        let dropped: Vec<usize> = (0..wanted.len())
            .filter(|&i| !wanted[i] && self.formatted[i])
            .collect();
        for i in dropped {
            self.formatted[i] = false;
            self.cells.iter_mut().for_each(|row| row[i] = None);
        }
        if new.is_empty() {
            return;
        }
        match format_columns(batch, &new) {
            Ok(columns) => {
                for (i, values) in new.iter().zip(columns) {
                    for (row, value) in self.cells.iter_mut().zip(values) {
                        row[*i] = value;
                    }
                    self.formatted[*i] = true;
                }
            }
            Err(e) => return self.failed(e),
        }
        let fit: Vec<usize> = self
            .unfitted
            .iter()
            .copied()
            .filter(|&i| self.formatted.get(i).copied().unwrap_or(false))
            .collect();
        // Columns left of the view keep it where it is as they widen.
        let lefts: Vec<f32> = self
            .columns
            .iter()
            .scan(0.0, |x, c| {
                let left = *x;
                *x += c.width;
                Some(left)
            })
            .collect();
        for i in fit {
            let before = self.columns[i].width;
            self.fit_column(i);
            if lefts[i] < self.scroll_x {
                self.scroll_x += self.columns[i].width - before;
            }
        }
        self.scroll_x = self.scroll_x.clamp(0.0, self.max_scroll_x());
    }

    /// `batch` (document columns) as the columns on screen.
    fn display_batch(&self, batch: RecordBatch) -> veta_core::Result<RecordBatch> {
        if self.columns.iter().all(|c| c.path().is_empty()) {
            return Ok(batch);
        }
        let mut fields = Vec::new();
        let mut arrays = Vec::new();
        for (i, column) in self.columns.iter().enumerate() {
            let Some(array) = batch
                .columns()
                .get(column.source)
                .and_then(|a| veta_core::display::field_array(a, column.path()))
            else {
                // Out of step with the document; the next refresh fixes it.
                return Ok(batch);
            };
            fields.push(Field::new(format!("c{i}"), array.data_type().clone(), true));
            arrays.push(array);
        }
        let options = RecordBatchOptions::new().with_row_count(Some(batch.num_rows()));
        Ok(RecordBatch::try_new_with_options(
            std::sync::Arc::new(Schema::new(fields)),
            arrays,
            &options,
        )?)
    }
}

/// The text of `columns` of `batch`, column by column. Lists and maps show
/// only a summary ("[3 items]"): their contents aren't formatted (a column
/// of embeddings would format thousands of numbers per row for nothing).
fn format_columns(
    batch: &RecordBatch,
    columns: &[usize],
) -> veta_core::Result<Vec<Vec<Option<String>>>> {
    let plain: Vec<usize> = columns
        .iter()
        .copied()
        .filter(|&i| !has_items(batch.column(i).data_type()))
        .collect();
    let mut text = match plain.is_empty() {
        true => Vec::new(),
        false => {
            veta_core::display::format_batch_with(&batch.project(&plain)?, &super::date_formats())?
        }
    };
    columns
        .iter()
        .map(|&i| {
            let column = batch.column(i);
            Ok(match plain.iter().position(|&p| p == i) {
                Some(k) => text.iter_mut().map(|row| row[k].take()).collect(),
                None => (0..batch.num_rows())
                    .map(|row| {
                        let node = veta_core::values::node::Node::new(column.clone(), row);
                        crate::i18n::model::summary(&node)
                    })
                    .collect(),
            })
        })
        .collect()
}
