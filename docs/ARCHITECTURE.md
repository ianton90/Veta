# Veta — Architecture

## Overview

```
                ┌──────────────────┐     ┌──────────────┐
   Front ends   │  veta-gui (iced) │     │  veta-cli    │
                │  Document: a     │     │  (clap)      │
                │  frame, Commands │     │              │
                └──────┬───────────┘     └──────┬───────┘
                       │  DataFrame methods     │
                ┌──────▼────────────────────────▼───────┐
   Core         │  veta-core: DataFrame                 │
                │  steps as a chain of nodes (plan/),   │
                │  operations (ops/, expr/), history,   │
                │  statistics, recipes                  │
                └──────┬────────────────────────────────┘
                ┌──────▼────────────────────────────────┐
   Storage      │  veta-core::sources, files            │
                │  Parquet read (in memory / as needed),│
                │  Parquet write, CSV/JSON, temp files  │
                └───────────────────────────────────────┘
```

## Workspace layout

```
crates/
  veta-core/   library: DataFrame, its steps, statistics, files. No UI deps,
               no user-facing wording or translation (decision 53).
  veta-fmt/    library: display formatting shared by the GUI and the CLI.
  veta-gui/    library: iced application (views + message → command mapping).
  veta-cli/    library: clap definitions + command runners.
  veta/        binary: the desktop app (`veta [FILE]...`); arguments are for
               the GUI only. The command line is `veta-cli`.
  veta-testkit/ dev-only: Parquet fixture generators, temp dirs.
```

`veta-core` never depends on `iced` or `clap`. Everything the GUI does to a
file is a `DataFrame` method in core, so the CLI and other Rust code can do
it too.

## File map

Folders group files by purpose, at most two levels below `src/`. A folder's
`mod.rs` says what it holds and re-exports what callers use; every file
starts with a `//!` comment saying what it is for.

```
veta-core/src/
  lib.rs                 module list; short paths (io, display, …)
  error/                 Error; rejected input as Invalid { code, args,
                         cause } built with invalid!(Code, name = value);
                         codes.rs: ErrorCode and each code's English
  parallel.rs            independent work on all cores
  memory.rs              the memory budget (half of RAM by default)
  profile.rs             timings of the parts of a pass (VETA_PROFILE=1)
  frame/                 DataFrame (sources, modes,
                         inspecting, row and column methods), Column,
                         stats.rs (statistics methods),
                         write.rs (Parquet, CSV, JSON), history.rs (undo,
                         redo), steps.rs (list as Ops, edit, move,
                         remove steps), cells.rs (set), value.rs
                         (values for set), edits.rs (cells from text:
                         paste, values inside structs, lists and maps)
  recipe/                Op (each step as its DataFrame method and
                         settings: step lists, recipes), Recipe (JSON
                         version 2), text.rs (types, columns, rows,
                         paths and values as recipe text)
  plan/                  nodes (a step each, pointing to the one before),
                         the Step trait and Effect, row selections
                         (ranges, list or mask), stored tables (memory,
                         spilled to Arrow IPC temp files) and spools of
                         them (rows kept as they come), the cell-edit
                         log, history stacks, Progress
  sources/               source steps: Parquet, CSV, JSON, batches
  ops/                   transformations: rows, columns (keep, drop,
                         rename, move, insert), derive.rs (ColumnOp: a
                         step making columns from columns, row for row),
                         convert (cast, replace, format, fill value),
                         split, nested, shift, fill (down/up), cells,
                         file.rs (metadata and writer settings),
                         formula.rs (apply_formula, filter)
  expr/                  expressions (#205): Expr (col, lit, all, any,
                         when), function.rs (the Function trait every
                         operation implements, Eval, Invalid::Fail
                         checks), types.rs (which types go together),
                         arith.rs (+ - * / %), logic.rs (comparisons,
                         is_in, & | ^ !), nulls.rs (is_null, fill_null,
                         fill_nan, when, cast), whole.rs (operations
                         over a whole column: computed first over the
                         step's input, Prepared), sorted.rs (ranks of
                         more than fit memory, sorted on disk),
                         prune.rs (which
                         row groups a condition may hold in, from the
                         file's statistics), math.rs (the math
                         module), stats/ (across values, totals,
                         running and ranking, windows.rs: rolling
                         windows in one pass, distributions), norm.rs,
                         text.rs, date/ (calendar: wall clock and
                         instants; arith: + and - with durations),
                         list.rs (and set operations), items.rs
                         (list::map/filter with element()),
                         structs.rs (.field, structs::of),
                         formula/ (text: syntax.rs reads it, lower.rs
                         and functions.rs turn it into an Expr,
                         print.rs writes one back),
                         tests/ (one file per module)
  model/                 file metadata and writer settings
  transforms/            kernels the operations call: cast/, sort/ (in
                         memory, and buckets.rs for input not in memory),
                         fill, text, split (and merge), nested/
  stats/                 column statistics (summary/); aggregate.rs
                         (DataFrame statistics), numbers.rs (the numbers
                         quantiles are taken from, on disk when many)
  files/                 parquet.rs (footer: metadata, writer settings,
                         layout; writing), source/ (the DataSource trait;
                         memory.rs, paged.rs: read in chunks on demand;
                         pages.rs: statistics by page, reading some rows),
                         temp.rs (temporary files, private temp folder),
                         writer/ (parallel Parquet writer), replace.rs
                         (write beside a file, rename over it), convert/
                         (CSV, JSON, encodings, export)
  values/                display/ (cell text, types, paths), node (one
                         value and its children, at any depth), parse/
                         (text to values, nested edits), clipboard
veta-core/tests/         integration tests through the public API: one
                         file per area (frame, rows, columns, edits,
                         formula, history, lazy, stats), workflows,
                         recipes, large files, import/export, edge files

veta-gui/src/
  lib.rs                 module list; run()
  app/                   the iced application
    mod.rs               startup, update, the Message dispatcher
    state.rs             App and the types it holds (Tab, Dialog, Edit, …)
    messages.rs          Message
    actions.rs           the ribbon Action dispatcher; panes, theme
    view.rs              the window: the document, ribbon context,
                         context menu, dialog cards, saving overlay
    focus.rs             Tab and Shift+Tab between controls, scrolled
                         into sight
    documents.rs editing.rs clipboard.rs rows.rs columns.rs steps.rs
    filter.rs stats.rs menus.rs table.rs (grid events) transfers.rs
    recipes.rs file_settings.rs
                         one file per area: its message handlers, then its
                         ribbon actions, then its helpers
    tests/               App tests by area
  document/              open documents over the core's DataFrame
    mod.rs               Document: a lazy frame with history, its shown
                         steps, status, reading, saving
    commands.rs          Command: every change the GUI makes to a document
    filter.rs            the filter dialog's conditions as formula text
                         and back
    jobs.rs              steps run in the background, saving, progress
    workbook.rs          open documents and their ids
  grid/                  the virtualized table
    mod.rs               GridView: per-tab state, selection, events
    geometry.rs          columns on screen, row lines, hit testing
    items.rs             open cells: nested values as trees of lines
    load.rs              row windows, background reads, filter view;
                         only columns near the view are formatted
    input.rs             the Grid widget and its event handling
    draw.rs              drawing
    text_cache.rs        grid text shaped once and placed by its top-left
                         corner, so every renderer clips it (decision 104)
  panes/                 formula bar, status bar, right-click menu,
                         side_pane/ (steps, stats and plot.rs: histogram
                         and violin plot, file), functions.rs
                         (the function library beside formula boxes;
                         functions/types.rs its Types tab),
                         preview.rs (a formula's values on rows in sight)
  dialogs/               one file per dialog (shortcuts.rs lists the
                         keyboard shortcuts); mod.rs has the shared
                         widgets and the StepDialog trait
  settings/              Settings: mod.rs (the draft being edited),
                         choices.rs (fonts, date formats, languages),
                         view.rs (Settings and About dialogs),
                         config.toml (config.rs), themes (theme.rs)
  platform/              native file dialogs, single instance, system
                         language, icon font
  ribbon/                the ribbon: mod.rs (Actions, tabs, what is
                         enabled, the shortcut tables), layout.rs (each
                         tab's groups), view.rs
  fonts.rs               installed fonts, interface font and size, text
                         widgets that use them
  i18n/                  translations: mod.rs (tag → language → text, tr),
                         model.rs (step names, option labels, summaries),
                         errors.rs (core errors through ERR_ tags)
veta-gui/translations/   translations_<locale>.json, one per language
veta-gui/tests/          translations: every tag has a text, switching

veta-cli/src/
  main.rs                the binary (mimalloc, decision 46)
  lib.rs                 clap definitions, run(), execute()
  commands/              inspect, edit, meta, convert, apply; shared
                         helpers in mod.rs
  table.rs               text tables
veta-cli/tests/cli.rs    runs the real binary

veta-fmt/src/lib.rs      display formatting both front ends share: sizes,
                         shortened values, statistics, alignment
veta/src/main.rs         the desktop binary
veta-testkit/            Parquet fixtures and temp dirs for tests
```

## Request flow

How a click becomes a change on screen, e.g. Rows → Remove Rows → OK:

1. **Message.** The dialog's OK button produces
   `Message::Rows(RowsMessage::Apply)`; iced calls `App::update`
   (`app/mod.rs`).
2. **Update.** `App::handle` dispatches by area to `rows_message`
   (`app/rows.rs`), which asks the dialog for its command:
   `Command::AddStep(Op::DropRows { rows })`.
3. **Command.** The handler runs it on the GUI's `Document`
   (`document/commands.rs`; most handlers through `App::execute`, which
   also refreshes the grid and reports errors). The document adds the step
   to its lazy `DataFrame` (with history, so it can be undone); on error it
   is left as it was.
4. **Computing.** Nothing is read yet. Steps that need their whole input
   (filter, sort, fill down) are pending: `Document::status` says
   `Computing`, and the app runs them on a worker thread
   (`document/jobs.rs`); what they compute is kept by the frame's steps.
5. **View.** `App::refresh` tells the tab's `GridView` the data changed;
   the grid reads only the rows on screen (`grid/load.rs`), after the steps
   that have run, and `App::view` (`app/view.rs`) draws the window.

Step dialogs (add or rename a column, filter, sort, cast, …) take the same
path through one `Message::Step` handler (`app/steps.rs`) and
`App::add_or_replace`; a dialog gives one or more `Op`s (combining columns
is a formula, a removal and a move). Cancelling a running step undoes the
change that added it.

## Layers

iced uses the Elm architecture (`state`, `update(message)`, `view(state)`).

- **Core** (`veta-core`): `DataFrame`. Every change is a method that returns
  a new frame (see "Core" below); the core has no notion of an open file,
  a window or a selection.
- **GUI** (`veta-gui`): `Document` (`document/`) holds a lazy frame with
  history and the file it came from; every change the GUI makes to data is
  a `Command` it runs on the frame. `Workbook` keeps the open documents.
  iced `Message`s that change data become `Command`s; messages that only
  affect presentation (scroll position, selection, open ribbon tab, theme,
  zoom) change GUI state only: `App` (`app/state.rs`) and each tab's
  `GridView`.
- **CLI** (`veta-cli`): each subcommand reads a file, calls the methods and
  writes the result.

## GUI document

```
Document
├── path: Option<PathBuf>       // where it is saved; None for new/imported
├── imported: Option<String>    // name shown until first saved
├── frame: DataFrame            // lazy, with history: source + steps
├── base: usize                 // the frame's first steps (the source and
│                               // its settings): not shown, not undone
├── saved: Option<DataFrame>    // the frame as last opened or saved
├── steps: Vec<Op>              // the steps after base, as shown
├── revision                    // bumped when the data shown may change
└── error_check                 // a cast just added with an error column
```

The file's metadata and writer settings are the frame's (`metadata()`,
`writer_settings()`); changing them is a step. A step that needs its whole
input (filter, sort, fill down) leaves the document `Computing` until the
app runs it on a worker thread (`ComputeJob`); the grid shows the output
of the steps before it. A step that no longer fits after a change in the
middle is `Broken`, with its error. A cast just added with an error column has that
column counted by the same kind of job: when no value failed, the cast is
changed to fail on such values instead, in the same change (decision 102).

## Storage

### DataSource
- A trait (`files/source/`): schema, row count, `read(range)`, and
  `read_columns(range, names)` for sources that store columns apart.
- A Parquet file is a `PagedSource`: chunks of 64K rows within row groups,
  decoded on demand into an LRU cache of a quarter of the budget, the
  columns of a chunk decoded on several cores.
- Read eagerly, or later with `DataFrame::read_into_memory`
  (`DataSource::load_into_memory`), its chunks are decoded in order into a
  table, kept when it decodes to no more than the memory budget (checked
  while reading: the footer's sizes aren't trusted, #157); reads then come
  from the table. The GUI opens files lazily, so the first rows show at
  once, and reads them into memory in the background (decision 117).
- Both binaries use `mimalloc` as their allocator (decision 46): with the
  Windows system heap, the multi-GB allocations of sorts and saves were
  several times slower. Only visible on Windows.
- The memory budget (`memory.rs`) defaults to half of RAM; Settings and the
  CLI's `--memory` change it.
- Sorts of input not held in memory sort by key range
  (`transforms/sort/buckets.rs`): sampled
  keys cut the range into buckets of ~48 MB, rows go to their bucket as
  they are read, and buckets are sorted on all cores and come out in order
  (no merge). Buckets stay in memory when the input fits half the budget,
  compacted every 64 input batches (a slice of every input batch made a
  large sort far slower); otherwise they go to temporary part files
  whenever they hold a quarter of the budget.
- Full passes and saves (save, filter, stats, CSV/JSON export) read the
  output in pieces of 1M rows, several at once on all cores
  (`Node::read_parallel`, results in order); the paged source keeps a
  reader per piece being read and shares the cores between them. The writer
  gathers each row group and encodes every column chunk as a task on a
  pool of threads, several row groups at once (up to 1/8 of the memory
  budget), so few or uneven columns still use all cores. A row group also
  ends when its rows pass a quarter of the budget, whatever row count the
  writer settings allow (decision 120).

## Translations
- Translation is the front end's job (decision 53): `veta-core` speaks
  plain English, codes and enums, and another app using it brings its own
  translations.
- `veta_gui::i18n::Translations` is a single shared object (decision 51):
  a map tag → language → text, read from `veta-gui/translations/` (built
  into the binary) at start-up and whenever the language changes. Code
  shows text with `tr("ST_…")`, or `tr_with("ST_…", &[("n", &3)])` for
  texts with `{n}` placeholders. Missing texts fall back to en-GB, then to
  the tag.
- `i18n/model.rs` names the model's values in the app's language: step
  names (from the `Op`s; the core has no step names),
  filter / text / on-error options (`Labeled<T>` for pick lists), value
  summaries and the import report.
- Errors from the core are codes with values (`Error::Invalid`); the GUI
  words them with the tag `ERR_<CODE>` (`errors::error_text`), the CLI
  prints the core's English. A new error: add its code and English to
  `error/codes.rs`, and its `ERR_` texts to every translations file.
- Saving a new language in Settings sends `Message::LanguageChanged`; it
  reloads the translations and the next redraw shows the new texts.
- To add a language: add `translations_<locale>.json` with every tag and
  list it in `i18n/mod.rs`. Tests check every file has every tag and every
  tag in the code has a text.

## Saving

- `write_parquet` streams the frame's output piece by piece into the
  writer, so large files never need to fit in memory; steps still pending
  run first.
- `WriterSettings` is read from the source file's footer (row group size,
  per-column compression/encoding, dictionary, statistics, page size,
  format version) and reused on save. New frames get defaults.
- `ParallelWriter` (`files/writer/`) encodes column chunks on all cores.
  It opens the file once the first row group is gathered and turns the
  dictionary off for plain columns whose distinct values there outgrow the
  dictionary page (parquet would drop it for plain values anyway).
- Saving (and export) writes a new, owner-only temp file in the same
  directory and renames it over the target once complete, with the
  target's permissions (`files/replace.rs`, #162); the original is still
  being read during the write. A target that is a link is replaced where
  it points.
  Steps and undo history survive the save: a frame keeps reading its
  source data from the old file through the open handle (or from memory),
  so undoing past the save works. The old file's disk space is freed when
  no frame uses it.

## GUI layout

```
┌──────────────────────────────────────────────────────────┐
│ Ribbon: [Home] [Rows] [Columns] [Nested] [View]          │
├────────────────────────────────────────┬─────────────────┤
│                                        │ Side pane:      │
│   Data grid (virtualized)              │ Steps /         │
│                                        │ Statistics /    │
│                                        │ File            │
├────────────────────────────────────────┴─────────────────┤
│ File tabs: [sales.parquet] [users.parquet] [+]           │
├──────────────────────────────────────────────────────────┤
│ Status bar: rows, columns, memory mode, selection,       │
│ background reads and saves, zoom                         │
└──────────────────────────────────────────────────────────┘
```

- The grid is virtualized: only visible rows are requested from the model.
- iced has no built-in table or ribbon widgets; both are custom.
- Ribbon tabs: Home (file, recipes, clipboard, undo, everyday commands),
  Rows, Columns, Nested, View. All tabs are always shown; commands that
  don't apply to the selection are greyed out.
- Clipboard: Ctrl+C/X/V copy, cut and paste tab-separated text (as
  spreadsheets do) for a cell, rows, or whole columns (with their names).
  A paste is one undo step and adds rows if needed.
- Themes: TOML files with font family/size, palette and light/dark flag,
  converted to an iced `Theme` plus Veta's own style tokens.
- Fonts apply live: text widgets come from `fonts.rs`, which `App::view`
  sets each frame. Settings lists the installed fonts (read once from
  iced's font database); a saved font that isn't installed is drawn with
  the platform's interface font but kept in the config. The table has its
  own text size (Settings; the interface's by default) times the zoom
  (View → Zoom, Ctrl+wheel), which scales row heights and column widths.

## Single instance

A second `veta` launch hands its files to the running window and exits
(`veta-gui::platform::instance`). The first instance listens on a Unix domain socket,
`veta.sock`, in a per-user private directory: `$XDG_RUNTIME_DIR/veta` or the
config dir on Linux, the config dir on macOS, `%LOCALAPPDATA%\veta` on
Windows (`$VETA_INSTANCE_DIR` overrides it). On Unix the directory is mode
0700; on Windows it inherits the user-only ACL. The client sends `veta 1\n`
then NUL-terminated absolute paths; the server answers `ok`, opens them as
tabs and focuses the window. A socket left by a crash is replaced. If
anything fails, the launch simply opens its own window. Windows uses
`uds_windows` until `std::os::windows::net` is stable.

## CLI

The desktop app is `veta [FILE]...`. Headless commands are a separate
binary, `veta-cli` (crate `veta-cli`), so any number can run in parallel
and the app needs no console window:

```
veta-cli info | schema <file>
veta-cli head <file> [-n N]
veta-cli set-cell <file> --row R --column C (--value V | --null)
veta-cli insert-rows <file> (--top | --bottom | --at R) [--count N]
veta-cli remove-rows <file> (--top N | --bottom N | --rows 5,10-20)   # alias delete-rows
veta-cli keep-rows <file> (--top N | --bottom N | --rows 5,10-20)
veta-cli add-column <file> <name> --type T [--at P]
veta-cli remove-column <file> <name>...
veta-cli rename-column <file> <from> <to>
veta-cli move-column <file> <name> --to P
veta-cli meta list|get|set|remove <file> [key [value]] [-c COLUMN]
veta-cli writer-settings <file> [--column C]... [--compression ...] [--level N]
          [--encoding ...] [--dictionary on|off] [--statistics none|chunk|page]
          [--bloom-filter on|off] [--row-group-rows N] [--format-version 1|2]
veta-cli stats <file> [-c NAME]... [--json] [--top] [--lengths]
veta-cli convert <in> <out> [--from F] [--format parquet|csv|json|ndjson]
          [--delimiter C] [--quote C|none] [--decimal C] [--no-header]
          [--encoding utf8|latin1|windows1252|utf16le|utf16be] [--date-format F]
          [--on-error column|null|fail]
veta-cli apply <recipe.json> <file>        # run steps saved from the GUI
```

Rows and positions are numbered from 1, as in the GUI. Commands that modify
write in place unless `-o FILE` is given. Every command takes `--memory SIZE`
(`4G`, `512M`, `25%`; half of RAM by default).
The CLI runs on `DataFrame` (#221): it reads Parquet files lazily, adds the
command's steps and writes the result (to a temporary file renamed over the
original). `stats` gives exact statistics from `describe()` (count is of
values, nulls apart). Recipes are version 2 (see "Step lists and recipes");
a step that fails stops `apply`, naming it, before anything is written.

## Testing

- Unit tests sit next to the code: inline in a `#[cfg(test)] mod tests` when
  short, in a sibling `tests.rs` (or `tests/` folder) when over about 150
  lines.
- `veta-core/tests/`: integration tests through the public API, on
  fixtures generated in the tests (no binary fixtures committed).
- `veta-cli/tests/cli.rs`: runs the real `veta-cli` binary.
- `veta-gui`: tests drive `App::update` with messages, as the window would;
  visual checks are screenshots under Xvfb (see `CLAUDE.md`).

## Core

`veta-core` is a library that Rust code imports like a polars or pandas
script (#196): the design agreed in #197, the methods reviewed in #198.

### Objects

- `DataFrame`: one type for eager and lazy work. It holds a source, its
  steps, each step's output and, optionally, the history.
- `Column`: one column of a frame, with per-column methods (statistics, …).
  Frame-level methods are separate.
- `Expr`: a formula as a tree of operations, built with operators,
  methods and functions grouped in modules (decisions 77–93): `math`,
  `stats`, `norm`, `text`, `date`, `list`, `structs`;
  `math::sqrt(col("a") * col("a") + col("b") * col("b"))`. It is applied
  with `df.apply_formula(name, expr, Invalid::Nan)` (in place of a column
  of that name, or added at the end) or `df.filter(expr)`, and evaluated
  recursively (each operation evaluates its inputs, then itself) on whole
  batches, freeing intermediate results as soon as they are used. Every
  operation implements `Function`: the type of its result for the types it
  is given (checked when the step is planned) and its values for a batch.
  `Invalid::Fail` stops the step at the first value an operation can't
  compute (NaN, infinity, overflow, division by zero, failed cast), naming
  its row. Operations over a whole column (totals such as
  `col("x").mean()`, running values, ranks, rolling windows) say so
  (`Function::whole_column`): before batches are evaluated, the step
  computes them over all of its input (`Expr::prepare`) as their `Pass`
  says, without holding their arguments whole: totals and correlations
  merge a `Partial` per piece (on all cores), differences and rolling
  windows evaluate each piece with the rows around it, running values
  carry a state from batch to batch (`Carry`), and ranks sort every value
  (`expr/sorted.rs`: on disk, with each row's number, when they don't fit
  a quarter of the memory budget; then sorted back by row). Results per
  row are kept as they come in stored tables (`Spool`, on disk past the
  memory budget); a lazy formula computes them once, on its first read.
  The numbers a median or quantile is taken from go the same way
  (`stats/numbers.rs`) and are sorted on disk when they don't fit.
  Formula text (decision 95) is Excel's operators over the Rust function
  names: `expr::parse("IF([score] >= 5, \"pass\", \"fail\")", &schema)`
  gives an `Expr` that keeps its text, and `Expr::to_formula` writes any
  expression back (recipes and the GUI's formula box hold this text).
  Columns go in brackets, `]]` standing for `]` (`expr::column_ref` writes
  one, decision 119); `expr::syntax_tree` gives the parsed text for front
  ends that read a formula back (the GUI's filter dialog).

```rust
let df = veta_core::read_parquet("sales.parquet", false)?; // true: lazy
let df = df.filter(col("amount").greater(100))?
    .apply_formula("net", col("amount") * (1 - col("discount")), Invalid::Nan)?;
let mean = df.column("net")?.mean()?;
df.write_parquet("out.parquet", &df.writer_settings())?;
```

Every method takes `&self` and returns a new frame (`let df = df.undo()?;`).
The new frame shares the old one's unchanged data through `Arc`; a buffer is
freed when no frame or history entry points to it. A failed step leaves the
old frame intact.

### Sources

A frame starts empty; reading a file is its first step. The free
functions `read_parquet`, `read_csv` and `read_json` start a frame; the same
methods on a frame are a step that replaces the data. The steps before it
stay in the chain, so a later join can refer to an earlier point (a Power
Query self join).

### Eager and lazy

The mode says when steps run, not what they are.

- Eager: a step runs when it is added.
- Lazy: steps are recorded and run on `collect`, saving, a statistic or
  reading rows, reading the file as needed. Only the columns that are
  needed are read; a step that needs its whole input (sort) writes a temp
  file past half the memory budget. `collect` runs every pending step, so
  a formula's error shows there.

A filter on a file read as needed first asks the file's statistics (each
row group's, or with a page index each page's, lowest and highest value,
nulls and NaNs) which of them its condition can hold in
(`Function::bound`: comparisons with a value or another column,
`between`, `is_in`, `is_null`, `starts_with`, `& | !`, `all`, `any`),
through steps that keep rows in place (picking, renaming, formulas on
other columns) and steps that pick or reorder rows (filters, keeping rows,
sorts in memory, reverse), whose rows are mapped back to the file's groups
(`Groups::kept`, `Groups::reordered`). Rows in the others aren't read: a
window partly ruled out reads only its other rows (`Node::read_runs`),
which skips the file's pages in between; anything it can't tell may hold.

A frame switches mode at any time; steps, history and recipes are the same
in both.

### Errors

Each step is checked against the schema when it is added, without reading
data: columns exist, types fit, casts and expressions are valid. Methods
return `Result`, so a recipe on an unknown file stops at the first step that
doesn't fit, before reading any data. Errors that only show up in the data
(a value that doesn't cast, an overflow) follow the step's on-failure
option. Nothing panics.

### Step outputs

A step's output is one of:

- virtual: computed when read, nothing kept (rename, select, reorder, drop);
- stored, in a form that depends on the step:
  - the changed columns only (cast, formula, edit column);
  - a row selection (filter, keep/drop rows, sample, unique), an order
    (sort of data held in memory, reverse) or inserted rows;
  - the cell-edit log;
  - the whole frame (buffer);
- pending: not computed yet.

Stored outputs stay in memory within the memory budget (half of RAM by
default). Past it, the least recently used spill to Arrow IPC temp files,
the current step's and those just before it last.

A sort of data held in memory keeps the order of its rows (4 bytes a row)
and picks them as read; any other input is sorted into a copy (in memory
within half the budget, otherwise in pieces on disk), since picking
scattered rows through the steps before would read everything again.

A buffer step, like Power Query's `Table.Buffer`, stores the whole output up
to that point. Later steps read from it, and it is recomputed when an
earlier step changes.

### History

`with_history(true)` turns history on; `undo()` and `redo()` return the
frame before or after (`let df = df.undo()?;`). History is two stacks of
earlier last nodes, shared between frames; nodes keep their outputs, so
undoing is instant. With it off there are no undo entries.

- `edit_step(k, |before| before.keep_rows(..))`, `move_step` and
  `remove_step` plan the steps after `k` again on the new input; each is
  one undo entry, and the old nodes stay for undo. A later step that no
  longer fits is kept, broken, with its error (`broken_step()`), and the
  steps after it unplanned; reading data or adding steps is refused until
  it is fixed or removed.
- `set(row, column, value)`: edits in a row are one step over the input of
  the first. They go into one append-only log; each frame sees it up to its
  version, so an edit adds one entry and undoing one goes back a version
  (an edit after an undo copies the entries that frame sees). The log also
  keeps the columns edited and the highest row, so checking a new edit
  against the input doesn't go over the earlier ones (#281). Past
  `memory::cell_edits_limit()` (64 MiB) the edits are grouped into a
  snapshot of the edited columns, and their undo entries into one.
- Disk: temp files may take half of what they take plus the free space on
  their disk (`memory::disk_budget`). Past it, the least recently used
  tables that can be rebuilt (files read into memory, grouped cell edits)
  are deleted and rebuilt when read again.

### Progress

`with_progress(&progress)` hands the frame (and those made from it) a
shared `Progress`: the core writes the task (`Reading`, `Writing`,
`Computing`, a code) and the fraction done, and the caller reads them, or
calls `cancel()`, at any time; the work stops at its next piece with
`Error::Cancelled`. Reads in pieces count their rows, so transformations
report without code of their own.

### Methods

Agreed in #198, convention changed in decision 76: one method per
operation. Up to four parameters go in the call (`sort(keys, nulls_first)`,
`quantile(q, Interpolation::Linear)`, `std(sample)`); more go in an options
struct that implements `Default`, always passed
(`cast(column, type, CastOptions::default())`).

| Area | Methods |
|---|---|
| Reading and writing | `read_parquet(path, lazy)`, `read_csv(path, CsvOptions)`, `read_json(path)`, `DataFrame::new()`, `from_batches`; `write_parquet(path, &WriterSettings)` (`writer_settings()`: those of the file read), `write_csv(path, CsvExportOptions)`, `write_json`, `write_ndjson` |
| Inspecting | `num_rows`, `num_columns`, `columns`, `column_types`, `schema`, `column(name or position)`, `value(row, column)`, `rows(range) -> RecordBatch`, `head(n)`, `tail(n)`, `collect`, `describe` |
| Column steps | `keep_columns`, `drop_columns`, `rename([(from, to)])`, `move_column(name, at)`, `move_columns(names, at)`, `reorder_columns(names)`, `insert_column(name, type, at)`, `apply_formula(name, expr, Invalid)`, `cast(column, type, CastOptions)`, `fill_null(column, Fill::Value / Down / Up)`, `replace(column, find, with, ReplaceOptions { whole_cell, case_sensitive })`, `format_text`, `split`, `split_part`, `merge_columns`, `unnest`, `unnest_all`, `combine_columns(columns, name)`, `explode`, `implode`, `add_field`, `remove_field`, `shift(column, n)`, `shift_all(n)` |
| Row steps | `filter(expr)`, `sort(keys, nulls_first)`, `slice(rows, columns)` (like `iloc`: rows and columns each `..`, a range or list, names or positions, or a mask), `keep_rows(rows)`, `sample(fraction, seed)`, `insert_rows(at, count)`, `drop_rows(rows)`, `set(row, column, value)`, `drop_nulls(columns)` (a row goes if any listed column is null; no columns means all), `unique(columns, Keep)`, `reverse`, `buffer` |
| Column statistics | `len` (rows, nulls included), `count_values` (non-null), `count_nulls`, `n_unique`, `min`, `max`, `sum`, `mean`, `median`, `std(sample)`, `var(sample)`, `quantile(q, Interpolation)`, `mode`, `skew(sample)`, `kurtosis(sample)`; later `frequencies` (how often each value appears; also the input for histograms and violin plots) |
| Cell edits from text | `set_text`, `paste(row, column, lines)`, `paste_fields` (into struct fields), `set_at(row, column, path, text)` (a value inside a struct, list or map), `insert_item`, `remove_item`, `set_key` |
| File settings | `metadata`, `set_metadata(FileMetadata)`, `writer_settings`, `set_writer_settings(WriterSettings)` (both steps), `file_info`, `import_report` |
| Modes, steps and history | `lazy`, `collect`, `read_into_memory`, `with_history`, `undo`, `redo`, `ops`, `edit_step`, `move_step`, `remove_step`, `broken_step`, `with_progress` |
| Frame statistics | `describe`, `stats(columns, [Stat])` (several in one pass), `footer_stats(column)` (from the file's footer, no data read) |

`sample(fraction, seed)` is a row step like `filter`: whether a row is kept
depends only on its number and the seed, so every column gets the same rows
and the same seed always picks them again. Statistics on a sample are
statistics on `df.sample(..)?`.

### Step lists and recipes

`df.ops()` gives each step, the source included, as an `Op`: the
`DataFrame` method that adds it and its settings (`Op::Filter { condition
}`, `Op::Sort { keys, nulls_first }`, …), formulas and filters as formula
text. Front ends name and list steps from it; `op.apply(&df)` adds it again
through the method. A `Recipe` (decision 96) is the `Op`s after the last
source, as readable JSON, one entry per step named after its method:

```json
{ "format": "veta-recipe", "version": 2, "name": "sales",
  "created_with": "veta 1.0.0", "source_file": "sales.parquet",
  "steps": [
    { "filter": { "condition": "[amount] > 100" } },
    { "apply_formula": { "name": "net", "formula": "[amount] * 0.79" } },
    { "sort": { "keys": [["net", "desc"]] } },
    "reverse" ] }
```

`Recipe::of(&df, name)`, `recipe.apply(&df)` (stops at the first step
that fails, naming it), `to_json`/`from_json`, `save`/`load`.

### Adding transformations

Each kind of step is one type, in its own file, implementing `Step`:

- `op`: the step as an `Op` (add a variant, and its `apply`);
- `plan`: given the input node (its columns and types), is the step valid,
  what columns come out, and how the output is read (`Effect`): from new
  data (sources), as input columns (picked, renamed, moved), as input rows
  (a selection), derived row for row (`Derived`), or computed whole when
  the step runs (`Later`: explode, fill down/up, later filter and sort);
- `derive`: for `Derived`, the new columns for a range of rows (kept when
  the step runs eagerly, derived as read while lazy);
- `compute`: for `Later`, the output (a table, a row selection, columns
  laid over the input).

Steps that make columns from columns, row for row, implement the smaller
`ColumnOp` instead (which columns they read, the output fields of a schema
and of a batch), and get `Step` from it. A new transformation is a new type
plus its `DataFrame` method; history, memory and temp files, lazy runs and
progress work with it unchanged.

### Statistics

Exact. Each `Column` method (`count_values`, `count_nulls`, `n_unique`,
`min`, `max`, `sum`, `mean`, `median`, `std`, `var`, `quantile`, `mode`,
`skew`, `kurtosis`) computes only what it needs: null counts, extremes, moments up
to the fourth (merged across pieces with Pébay's formulas), every number
(quantiles by selection, not sorting), hashes (distinct counts, split into
parts counted on all cores) or value counts (mode). `stats(columns,
&[Stat])` computes several for several columns in one pass; `describe()`
gives a frame of them as text. On a sample: `df.sample(fraction, seed)?`.
`footer_stats(column)` gives rows, nulls, min and max at once from the
footer of the Parquet file read last, following the column back through
steps that keep its values (`Step::keeps_values`: sort, reverse, buffer;
picking, renaming, formulas on other columns; inserted rows add nulls)
without running pending steps; the Stats pane shows them while the full
pass runs (#226).
`var`, `std`, `skew` and `kurtosis` take `sample: bool`: `false` for the
values as the whole population (dividing by n; m₃/m₂^1.5; m₄/m₂² − 3),
`true` for a sample (n − 1; bias-corrected, as pandas).
