//! Virtualized data grid.
//!
//! [`GridView`] is the per-tab view state (scroll position, selection, column
//! widths and the window of formatted rows currently on screen). [`Grid`] is
//! the widget that draws a `GridView` and turns mouse/keyboard input into
//! [`Event`]s, which the app feeds back into [`GridView::apply`]. Only the
//! rows in view (plus a margin) are ever read from the document.
//!
//! Files: `geometry` (columns on screen, row lines, hit testing), `items`
//! (open cells: nested values as trees of lines), `load` (reading rows, the
//! filter view), `input` (the widget and its event handling) and `draw`.

use crate::document::{ComputeJob, Document, Filter};
use crate::i18n::{tr, tr_with};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self, Renderer as _, Text};
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Renderer as _, Shell};
use iced::alignment::Vertical;
use iced::keyboard::{self, key::Named};
use iced::mouse::{self, ScrollDelta};
use iced::{
    Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Renderer, Size, Theme,
};
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::RwLock;
use std::time::{Duration, Instant};
use veta_core::DataFrame;
use veta_core::arrow::array::Array;
use veta_core::arrow::datatypes::{DataType, Field, Schema};
use veta_core::arrow::record_batch::{RecordBatch, RecordBatchOptions};

use crate::platform::icon::{self, Icon};
use crate::settings::theme::Tokens;
use veta_core::display::{has_items, type_name};
use veta_fmt::is_numeric;

mod draw;
mod geometry;
mod input;
mod items;
mod load;
#[cfg(test)]
mod tests;
mod text_cache;

use geometry::*;
pub use input::*;
pub use items::SelectedItem;
use items::*;
pub use load::*;
use text_cache::TextCache;

/// How the table shows dates and timestamps (Settings), for every grid.
static DATE_FORMATS: RwLock<veta_core::display::DateFormats> =
    RwLock::new(veta_core::display::DateFormats {
        date: None,
        timestamp: None,
    });

/// Sets how every table shows dates and timestamps; whether that changed
/// (then refresh the grids).
pub fn set_date_formats(formats: veta_core::display::DateFormats) -> bool {
    let mut current = DATE_FORMATS.write().unwrap_or_else(|e| e.into_inner());
    let changed = *current != formats;
    *current = formats;
    changed
}

fn date_formats() -> veta_core::display::DateFormats {
    DATE_FORMATS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

const SCROLLBAR: f32 = 12.0;
const MIN_THUMB: f32 = 24.0;
const CELL_PADDING: f32 = 6.0;
const MIN_COLUMN_WIDTH: f32 = 40.0;
const MIN_FITTED_WIDTH: f32 = 60.0;
const MAX_FITTED_WIDTH: f32 = 360.0;
const RESIZE_GRAB: f32 = 4.0;
const WHEEL_LINES: f32 = 3.0;
const NULL_TEXT: &str = "null";
/// Items of an open list cell shown before "… more".
const MAX_ITEMS: usize = 100;

/// Sizes derived from the text size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub text_size: f32,
    type_text_size: f32,
    row_height: f32,
    header_height: f32,
    /// Approximate width of one character, for sizing columns.
    char_width: f32,
}

impl Metrics {
    pub fn new(text_size: f32) -> Self {
        let row_height = (text_size * 1.85).round();
        Self {
            text_size,
            type_text_size: (text_size * 0.85).round(),
            row_height,
            header_height: (row_height * 1.7).round(),
            char_width: text_size * 0.62,
        }
    }
}

/// Input from the grid widget.
#[derive(Debug, Clone, PartialEq)]
pub enum GridEvent {
    /// Ctrl+wheel: zoom `steps` levels in (or out, when negative); the app
    /// changes the text size.
    Zoom(i32),
    /// The widget's body can show `rows` full rows and is `width` wide.
    Resized {
        rows: usize,
        width: f32,
    },
    /// Scroll to an absolute position.
    Scroll {
        first_row: usize,
        scroll_x: f32,
    },
    /// A cell was clicked.
    Select {
        row: usize,
        column: usize,
    },
    /// Keyboard navigation.
    Navigate(Nav),
    ColumnResized {
        column: usize,
        width: f32,
    },
    /// Start editing the selected cell, optionally replacing its text with
    /// what was typed.
    StartEdit {
        initial: Option<String>,
    },
    /// Set the selected cell to null.
    ClearCell,
    /// A row number was clicked; `extend` (Shift) extends the selection.
    SelectRows {
        row: usize,
        extend: bool,
    },
    /// Insert as many rows as are selected, above the selection.
    InsertRows,
    DeleteRows,
    /// A column header was clicked; `extend` (Shift) extends the selection.
    SelectColumns {
        column: usize,
        extend: bool,
    },
    /// A column header was dragged to a new position (final index).
    MoveColumn {
        from: usize,
        to: usize,
    },
    /// Double-click on a column's right edge: fit the column to its content.
    AutoFit {
        column: usize,
    },
    /// Arrow up/down or Tab while editing a cell: apply the edit and move.
    EditMove(Nav),
    /// Show the fields of the struct column as sub-columns (view only).
    Expand {
        column: usize,
    },
    /// Fold the sub-columns starting at `column` back into their struct.
    Collapse {
        column: usize,
    },
    /// Show or hide the lines of the struct, list and map cells of `row`.
    ToggleItems {
        row: usize,
    },
    /// Open or close the selected line (a struct, list or map), or the
    /// selected cell's row.
    ToggleNode,
    /// An item of an open list or map cell was clicked (`item` may be the
    /// number of items: the slot for a new one).
    SelectItem {
        row: usize,
        column: usize,
        item: usize,
    },
    /// Right-click; `position` is in window coordinates.
    ContextMenu {
        target: MenuTarget,
        position: Point,
    },
}

/// What a context menu was opened on.
/// The kind of selection in a grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    None,
    Cell(usize, usize),
    Rows(Range<usize>),
    Columns(Range<usize>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuTarget {
    Cell,
    /// An item of an open list cell.
    Item,
    /// An entry of an open map cell.
    Entry,
    /// A field of an open struct cell.
    Field,
    /// The empty area around the cells (e.g. a table with no rows).
    Blank,
    Rows,
    Column(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    RowStart,
    RowEnd,
    Top,
    Bottom,
}

/// Per-tab grid state.
#[derive(Debug, Clone)]
pub struct GridView {
    metrics: Metrics,
    /// Show the data after this many steps instead of after all of them.
    at: Option<usize>,
    columns: Vec<Column>,
    num_rows: usize,
    first_row: usize,
    /// Full rows that fit in the body.
    visible_rows: usize,
    body_width: f32,
    scroll_x: f32,
    /// The cursor cell: (row, screen column).
    selected: Option<(usize, usize)>,
    /// What is selected around the cursor cell.
    span: Span,
    /// First row of `cells`.
    window_start: usize,
    /// The loaded rows' text, by screen column; only the columns marked in
    /// `formatted` are filled (#55).
    cells: Vec<Vec<Option<String>>>,
    /// Screen columns whose text is in `cells`: those in view, a screen to
    /// either side, and the selected one.
    formatted: Vec<bool>,
    /// Columns to fit to their values once formatted.
    unfitted: BTreeSet<usize>,
    /// The loaded rows as the columns on screen, for the lines of open
    /// cells.
    batch: Option<RecordBatch>,
    /// Struct columns shown as their fields, by column key.
    expanded: BTreeSet<Vec<String>>,
    /// Read rows on another thread while scrolling (paged documents).
    background: bool,
    /// The read the app hasn't started yet.
    wanted: Option<RowRead>,
    /// The latest read started, and its rows; older results are dropped.
    reading: Option<(u64, Range<usize>)>,
    next_read: u64,
    /// Rows whose struct, list and map cells show their lines.
    open_rows: BTreeSet<usize>,
    /// Values opened inside cells: row, column key and path in the cell.
    open_nodes: BTreeSet<(usize, Vec<String>, Vec<veta_core::display::PathPart>)>,
    /// The list or map showing a slot for a new item: row, screen column,
    /// path in the cell and the slot's position (`None`: at the end).
    slot: Option<(
        usize,
        usize,
        Vec<veta_core::display::PathPart>,
        Option<usize>,
    )>,
    /// Lines of the open cells of loaded rows, per screen column.
    trees: std::collections::HashMap<usize, Vec<CellTree>>,
    error: Option<String>,
    /// A temporary filter over the document's output (not a step).
    filter: Option<FilterView>,
}

/// What is selected around the cursor cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Span {
    /// The cursor cell.
    Cell,
    /// Line `n` of the open cursor cell.
    Line(usize),
    /// Whole rows (anchor, end), inclusive, set by clicking row numbers;
    /// the cursor is on the end row.
    Rows(usize, usize),
    /// Whole screen columns (anchor, end), inclusive.
    Columns(usize, usize),
}

/// A document column and the field names down to a field of it (empty
/// for the column itself).
pub type Target = (usize, Vec<String>);

impl GridView {
    #[cfg(test)]
    pub fn text_size(&self) -> f32 {
        self.metrics.text_size
    }

    /// Changes the text size (zoom or font settings), scaling column widths
    /// with it.
    pub fn set_text_size(&mut self, text_size: f32, document: &Document) {
        let ratio = text_size / self.metrics.text_size;
        if (ratio - 1.0).abs() < f32::EPSILON {
            return;
        }
        self.metrics = Metrics::new(text_size);
        for column in &mut self.columns {
            column.width = (column.width * ratio).round();
        }
        self.refresh(document);
    }

    pub fn new(document: &Document, text_size: f32) -> Self {
        let schema = document
            .schema_at(document.evaluated_steps())
            .unwrap_or_else(|| document.schema());
        let columns = display_columns(&schema, &BTreeSet::new());
        let mut view = Self {
            at: None,
            metrics: Metrics::new(text_size),
            columns,
            num_rows: document.num_rows(),
            first_row: 0,
            visible_rows: 40,
            body_width: 800.0,
            scroll_x: 0.0,
            selected: None,
            span: Span::Cell,
            window_start: 0,
            cells: Vec::new(),
            formatted: Vec::new(),
            unfitted: BTreeSet::new(),
            batch: None,
            expanded: BTreeSet::new(),
            background: false,
            wanted: None,
            reading: None,
            next_read: 0,
            open_rows: BTreeSet::new(),
            open_nodes: BTreeSet::new(),
            slot: None,
            trees: Default::default(),
            error: None,
            filter: None,
        };
        view.load(document, true);
        view.fit_columns();
        view
    }

    /// The selected cell as (row, document column).
    /// The first row in sight.
    pub fn first_row(&self) -> usize {
        self.first_row
    }

    pub fn selected(&self) -> Option<(usize, usize)> {
        // A file with rows but no columns can have a row but no cell.
        let (r, c) = self.selected?;
        Some((r, self.columns.get(c)?.source))
    }

    /// Field names from the selected cell's document column down to it
    /// (empty unless it is a field of an expanded struct), and its type.
    pub fn selected_field(&self) -> Option<(&[String], &DataType)> {
        let column = self.columns.get(self.selected?.1)?;
        Some((column.path(), &column.data_type))
    }

    /// Text of the selected cell or line, as shown and edited: `Some(None)`
    /// for null, `None` if not loaded. A slot is empty text; lists and maps
    /// show their size.
    pub fn selected_edit_value(&self) -> Option<Option<&str>> {
        let (row, column) = self.selected?;
        if self.item().is_some() {
            let line = self.selected_line()?;
            return Some(match line.what {
                items::What::Slot(_) => Some(""),
                _ => line.text.as_deref(),
            });
        }
        self.value(row, column)
    }

    /// The selected screen columns (or the selected cell's) as document
    /// columns with the field names down to them, and whether any is a
    /// field of an expanded struct.
    pub fn selected_targets(&self) -> Option<(Vec<Target>, bool)> {
        let range = self.selected_display_columns()?;
        Some(self.targets(range))
    }

    /// Targets from the first selected screen column to the last one shown,
    /// for pasting.
    pub fn paste_targets(&self) -> Option<(Vec<Target>, bool)> {
        let start = self.selected_display_columns()?.start;
        Some(self.targets(start..self.columns.len()))
    }

    fn targets(&self, range: Range<usize>) -> (Vec<Target>, bool) {
        let columns = self.columns.get(range).unwrap_or_default();
        let targets: Vec<_> = columns
            .iter()
            .map(|c| (c.source, c.path().to_vec()))
            .collect();
        let fields = targets.iter().any(|(_, path)| !path.is_empty());
        (targets, fields)
    }

    /// Screen columns showing document columns `sources`.
    fn display_range(&self, sources: Range<usize>) -> Range<usize> {
        let start = self
            .columns
            .iter()
            .position(|c| c.source >= sources.start)
            .unwrap_or(self.columns.len());
        let end = self
            .columns
            .iter()
            .position(|c| c.source >= sources.end)
            .unwrap_or(self.columns.len());
        start..end
    }

    /// Document columns shown by screen columns `range` (inclusive pair).
    fn source_range(&self, (a, b): (usize, usize)) -> Range<usize> {
        let (a, b) = (a.min(b), a.max(b));
        match (self.columns.get(a), self.columns.get(b)) {
            (Some(a), Some(b)) => a.source..b.source + 1,
            _ => 0..0,
        }
    }

    /// The selected line of the open cursor cell, if one is.
    fn item(&self) -> Option<usize> {
        match self.span {
            Span::Line(i) => Some(i),
            _ => None,
        }
    }

    /// Selects line `item` of the cursor cell; `None` goes back to the cell
    /// (whole rows or columns stay selected).
    fn set_item(&mut self, item: Option<usize>) {
        match (item, self.span) {
            (Some(i), _) => self.span = Span::Line(i),
            (None, Span::Line(_)) => self.span = Span::Cell,
            (None, _) => {}
        }
    }

    /// Drops a whole-row or whole-column selection, keeping the cursor.
    fn clear_ranges(&mut self) {
        if matches!(self.span, Span::Rows(..) | Span::Columns(..)) {
            self.span = Span::Cell;
        }
    }

    /// Whether whole rows are selected.
    fn rows_selected(&self) -> bool {
        matches!(self.span, Span::Rows(..))
    }

    /// Whether whole columns are selected.
    fn columns_selected(&self) -> bool {
        matches!(self.span, Span::Columns(..))
    }

    /// Selected screen columns, inclusive span.
    fn selected_display_columns(&self) -> Option<Range<usize>> {
        match (self.span, self.selected) {
            (Span::Columns(a, b), _) => Some(a.min(b)..a.max(b) + 1),
            (_, Some((_, c))) => Some(c..c + 1),
            (_, None) => None,
        }
    }

    /// Selected rows: the row selection, or the selected cell's row.
    pub fn selected_rows(&self) -> Option<Range<usize>> {
        match (self.span, self.selected) {
            (Span::Rows(a, b), _) => Some(a.min(b)..a.max(b) + 1),
            (_, Some((r, _))) => Some(r..r + 1),
            (_, None) => None,
        }
    }

    /// What is selected: whole rows, whole columns, or one cell.
    pub fn selection(&self) -> Selection {
        match (self.span, self.selected) {
            (Span::Rows(a, b), _) => Selection::Rows(a.min(b)..a.max(b) + 1),
            (Span::Columns(a, b), _) => Selection::Columns(self.source_range((a, b))),
            (_, Some((r, c))) => match self.columns.get(c) {
                Some(column) => Selection::Cell(r, column.source),
                None => Selection::Rows(r..r + 1),
            },
            (_, None) => Selection::None,
        }
    }

    /// Selected document columns: the column selection, or the selected
    /// cell's column.
    pub fn selected_columns(&self) -> Option<Range<usize>> {
        let range = self.selected_display_columns()?;
        Some(self.source_range((range.start, range.end - 1)))
    }

    /// Selects whole document columns `range` (e.g. after moving or adding
    /// one).
    pub fn select_columns(&mut self, range: Range<usize>) {
        let range = self.display_range(range);
        if range.is_empty() || range.end > self.columns.len() {
            return;
        }
        self.span = Span::Columns(range.start, range.end - 1);
        let row = self.selected.map_or(self.first_row, |(r, _)| r);
        if self.num_rows > 0 {
            self.selected = Some((row.min(self.num_rows - 1), range.start));
        }
        self.reveal(row.min(self.num_rows.saturating_sub(1)), range.start);
    }

    /// Selects whole rows `range` (e.g. after inserting them).
    pub fn select_rows(&mut self, range: Range<usize>, document: &Document) {
        if range.is_empty() || range.end > self.num_rows {
            return;
        }
        let column = self.selected.map_or(0, |(_, c)| c);
        self.span = Span::Rows(range.start, range.end - 1);
        self.selected = Some((range.start, column));
        self.reveal(
            range.start,
            column.min(self.columns.len().saturating_sub(1)),
        );
        self.load(document, false);
    }

    /// Text of a loaded cell (screen column): `Some(None)` for null, `None`
    /// if not loaded.
    pub fn value(&self, row: usize, column: usize) -> Option<Option<&str>> {
        self.cell(row, column).map(Option::as_deref)
    }

    /// Error from the last read, if it failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn apply(&mut self, event: GridEvent, document: &Document) {
        match event {
            GridEvent::Zoom(_) => {}
            GridEvent::Resized { rows, width } => {
                self.visible_rows = rows.max(1);
                self.body_width = width;
                self.set_scroll(self.first_row, self.scroll_x);
            }
            GridEvent::Scroll {
                first_row,
                scroll_x,
            } => self.set_scroll(first_row, scroll_x),
            GridEvent::SelectItem { row, column, item } => {
                if row < self.num_rows && column < self.columns.len() {
                    self.selected = Some((row, column));
                    self.select_item(Some(item), document);
                }
            }
            GridEvent::ToggleNode => self.toggle_selected(document),
            GridEvent::Select { row, column } => {
                if row < self.num_rows && column < self.columns.len() {
                    self.span = Span::Cell;
                    self.selected = Some((row, column));
                    self.reveal(row, column);
                }
            }
            GridEvent::SelectRows { row, extend } => {
                self.set_item(None);
                if row < self.num_rows && !self.columns.is_empty() {
                    let anchor = match (extend, self.span, self.selected) {
                        (true, Span::Rows(anchor, _), _) => anchor,
                        (true, _, Some((r, _))) => r,
                        _ => row,
                    };
                    let column = self.selected.map_or(0, |(_, c)| c);
                    self.span = Span::Rows(anchor, row);
                    self.selected = Some((row, column));
                    self.reveal(row, column);
                }
            }
            GridEvent::SelectColumns { column, extend } => {
                self.set_item(None);
                if column < self.columns.len() {
                    let anchor = match (extend, self.span, self.selected) {
                        (true, Span::Columns(anchor, _), _) => anchor,
                        (true, _, Some((_, c))) => c,
                        _ => column,
                    };
                    let row = self.selected.map_or(self.first_row, |(r, _)| r);
                    let row = row.min(self.num_rows.saturating_sub(1));
                    self.span = Span::Columns(anchor, column);
                    if self.num_rows > 0 {
                        self.selected = Some((row, column));
                    }
                    self.reveal(row, column);
                }
            }
            GridEvent::Navigate(nav) => {
                self.clear_ranges();
                if !self.navigate_items(nav) {
                    self.set_item(None);
                    self.navigate(nav);
                }
            }
            GridEvent::Expand { column } => {
                if let Some(c) = self.columns.get(column).filter(|c| c.expandable) {
                    let key = c.key.clone();
                    self.expanded.insert(key.clone());
                    self.refresh(document);
                    self.select_key(&key);
                }
            }
            GridEvent::Collapse { column } => {
                if let Some(key) = self.columns.get(column).and_then(|c| c.collapses.clone()) {
                    self.expanded.remove(&key);
                    self.refresh(document);
                    self.select_key(&key);
                }
            }
            GridEvent::ToggleItems { row } => self.toggle_row(row, document),
            GridEvent::AutoFit { column } => {
                if column < self.columns.len() {
                    self.fit_column(column);
                    self.set_scroll(self.first_row, self.scroll_x);
                }
            }
            // Handled by the app, which turns them into commands.
            GridEvent::EditMove(_)
            | GridEvent::StartEdit { .. }
            | GridEvent::ClearCell
            | GridEvent::InsertRows
            | GridEvent::DeleteRows
            | GridEvent::MoveColumn { .. }
            | GridEvent::ContextMenu { .. } => {}
            GridEvent::ColumnResized { column, width } => {
                if let Some(c) = self.columns.get_mut(column) {
                    c.width = width.max(MIN_COLUMN_WIDTH);
                }
                self.set_scroll(self.first_row, self.scroll_x);
            }
        }
        self.after_select();
        self.load(document, false);
    }

    /// Selects the first screen column at or below `key` after expanding or
    /// collapsing it.
    fn select_key(&mut self, key: &[String]) {
        let Some(column) = self.columns.iter().position(|c| c.key.starts_with(key)) else {
            return;
        };
        self.clear_ranges();
        if let Some((row, _)) = self.selected {
            self.selected = Some((row, column));
        }
        let row = self.selected.map_or(self.first_row, |(r, _)| r);
        self.reveal(row, column);
    }

    fn navigate(&mut self, nav: Nav) {
        if self.num_rows == 0 || self.columns.is_empty() {
            return;
        }
        let (row, column) = self.selected.unwrap_or((self.first_row, 0));
        let last_row = self.num_rows - 1;
        let last_column = self.columns.len() - 1;
        let page = self.visible_rows.max(1);
        let (row, column) = match nav {
            Nav::Up => (row.saturating_sub(1), column),
            Nav::Down => ((row + 1).min(last_row), column),
            Nav::Left => (row, column.saturating_sub(1)),
            Nav::Right => (row, (column + 1).min(last_column)),
            Nav::PageUp => (row.saturating_sub(page), column),
            Nav::PageDown => ((row + page).min(last_row), column),
            Nav::RowStart => (row, 0),
            Nav::RowEnd => (row, last_column),
            Nav::Top => (0, column),
            Nav::Bottom => (last_row, column),
        };
        self.selected = Some((row, column));
        self.reveal(row, column);
    }

    /// A loaded cell's text (`Some(None)`: null); `None` if its row isn't
    /// loaded or its column isn't formatted.
    fn cell(&self, row: usize, column: usize) -> Option<&Option<String>> {
        if !self.formatted.get(column).copied().unwrap_or(false) {
            return None;
        }
        self.cells
            .get(row.checked_sub(self.window_start)?)?
            .get(column)
    }
}
