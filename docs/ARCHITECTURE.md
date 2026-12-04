# Veta — Architecture

## Overview

```
                ┌──────────────┐     ┌──────────────┐
   Views        │  veta-gui    │     │  veta-cli    │
                │  (iced)      │     │  (clap)      │
                └──────┬───────┘     └──────┬───────┘
                       │  Commands          │  Commands
                ┌──────▼────────────────────▼───────┐
   Controller   │  veta-core::controller             │
                │  validates + applies commands,     │
                │  records undo/redo history         │
                └──────┬─────────────────────────────┘
                ┌──────▼─────────────────────────────┐
   Model        │  veta-core::model                  │
                │  Document = Source + Steps +       │
                │  Metadata + WriterSettings         │
                └──────┬─────────────────────────────┘
                ┌──────▼─────────────────────────────┐
   Storage      │  veta-core::files                  │
                │  parquet read (in-memory / paged), │
                │  parquet write, CSV/JSON import/   │
                │  export, recipes                   │
                └────────────────────────────────────┘
```

## Workspace layout

```
crates/
  veta-core/   library: model, controller, io, steps, stats. No UI deps, no
               user-facing wording or translation (decision 53).
  veta-fmt/    library: display formatting shared by the GUI and the CLI.
  veta-gui/    library: iced application (views + message → command mapping).
  veta-cli/    library: clap definitions + command runners.
  veta/        binary: no args → GUI, subcommand → CLI.
  veta-testkit/ dev-only: Parquet fixture generators, temp dirs.
```

`veta-core` never depends on `iced` or `clap`. Everything that the GUI can do
to a file is a `Command` in core, so the CLI gets it for free.

## File map

Folders group files by purpose, at most two levels below `src/`. A folder's
`mod.rs` says what it holds and re-exports what callers use; every file
starts with a `//!` comment saying what it is for.

```
veta-core/src/
  lib.rs                 module list; short paths (io, command, rows, …)
  error/                 Error; rejected input as Invalid { code, args,
                         cause } built with invalid!(Code, name = value);
                         codes.rs: ErrorCode and each code's English
  parallel.rs            independent work on all cores
  memory.rs              the memory budget (half of RAM by default)
  profile.rs             timings of the parts of a pass (VETA_PROFILE=1)
  frame/                 the new core (#196): DataFrame (sources, modes,
                         inspecting, row and column methods), Column,
                         write.rs (Parquet, CSV, JSON), history.rs (undo,
                         redo), steps.rs (list as Ops, edit, move,
                         remove steps), cells.rs (set), value.rs
                         (values for set)
  recipe/                Op (each step as its DataFrame method and
                         settings: step lists, recipes), Recipe (JSON
                         version 2), text.rs (types, columns, rows,
                         paths and values as recipe text)
  plan/                  nodes (a step each, pointing to the one before),
                         the Step trait and Effect, row selections
                         (ranges, list or mask), stored tables (memory,
                         spilled to Arrow IPC temp files), the cell-edit
                         log, history stacks, Progress
  sources/               source steps: Parquet, CSV, JSON, batches
  ops/                   transformations: rows, columns (keep, drop,
                         rename, move, insert), derive.rs (ColumnOp: a
                         step making columns from columns, row for row),
                         convert (cast, replace, format, fill value),
                         split, nested, shift, fill (down/up), cells,
                         formula.rs (apply_formula, filter)
  expr/                  expressions (#205): Expr (col, lit, all, any,
                         when), function.rs (the Function trait every
                         operation implements, Eval, Invalid::Fail
                         checks), types.rs (which types go together),
                         arith.rs (+ - * / %), logic.rs (comparisons,
                         is_in, & | ^ !), nulls.rs (is_null, fill_null,
                         fill_nan, when, cast), whole.rs (operations
                         over a whole column: computed first over the
                         step's input, Prepared), prune.rs (which
                         row groups a condition may hold in, from the
                         file's statistics), math.rs (the math
                         module), stats/ (across values, totals,
                         running and ranking, distributions), norm.rs,
                         text.rs, date/ (calendar: wall clock and
                         instants; arith: + and - with durations),
                         list.rs, structs.rs (.field, structs::of),
                         formula/ (text: syntax.rs reads it, lower.rs
                         and functions.rs turn it into an Expr,
                         print.rs writes one back),
                         tests/ (one file per module)
  model/                 Document (document/), Workbook, metadata, undo
                         history
  controller/            the only way to change a Document
    command.rs           the Command enum (AddStep adds any step)
    mod.rs               execute / amend / undo / redo, settle (after a
                         full pass); plan() hands each command
                         to its area: cells, nested, metadata, steps
                         (adding steps; columns.rs renames), rows.rs
                         (rows by place, for the GUI and the CLI)
  steps/                 Step, Pipeline (lazy evaluation), transform.rs
                         (the Transform trait every kind of step
                         implements, and the one match over Step),
                         read.rs (caches, then the step's transform),
                         level (shape after a step), full passes
                         (compute: the job a transform's pass runs on),
                         checkpoints (temporary files, private temp
                         folder), cell edits, row steps
  transforms/            what steps do: cast/, filter/, sort/ (in memory,
                         and buckets.rs for paged files), fill, text,
                         split (and merge), columns (add, remove, keep,
                         rename, move, remove if empty), nested/ (values;
                         steps.rs: expand, explode, collect, combine,
                         fields)
  formulas/              custom column expressions: parser, eval, functions
  stats/                 column statistics (summary.rs)
  files/                 parquet.rs (open, save), source/ (in memory /
                         paged), writer/ (parallel Parquet writer),
                         replace.rs (write beside a file, rename over it),
                         recipe/ (JSON), convert/ (CSV, JSON, encodings,
                         export)
  values/                display/ (cell text, types, paths), node (one
                         value and its children, at any depth), parse/
                         (text to values, nested edits), clipboard
veta-core/tests/         integration tests: workflows, recipes, large
                         files, import/export, edge files

veta-gui/src/
  lib.rs                 module list; run()
  app/                   the iced application
    mod.rs               startup, update, the Message dispatcher
    state.rs             App and the types it holds (Tab, Dialog, Edit, …)
    messages.rs          Message
    actions.rs           the ribbon Action dispatcher; panes, theme
    view.rs              the window
    documents.rs editing.rs clipboard.rs rows.rs columns.rs steps.rs
    filter.rs stats.rs menus.rs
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
    load.rs              row windows, background reads, filter view
    input.rs             the Grid widget and its event handling
    draw.rs              drawing
  panes/                 formula bar, status bar, right-click menu,
                         side_pane/ (steps, stats, file)
  dialogs/               one file per dialog; mod.rs has the shared
                         widgets and the StepDialog trait
  settings/              Settings dialog, config.toml, themes
  platform/              native file dialogs, single instance, system
                         language, icon font
  ribbon/                the ribbon: mod.rs (Actions, tabs, what is
                         enabled), layout.rs (each tab's groups), view.rs
  fonts.rs               installed fonts, interface font and size, text
                         widgets that use them
  i18n/                  translations: mod.rs (tag → language → text, tr),
                         model.rs (step names, option labels, summaries),
                         errors.rs (core errors through ERR_ tags)
veta-gui/translations/   translations_<locale>.json, one per language
veta-gui/tests/          translations: every tag has a text, switching

veta-cli/src/
  lib.rs                 clap definitions, run(), execute()
  commands/              inspect, edit, meta, convert, apply; shared
                         helpers in mod.rs
  table.rs               text tables
  names.rs               English names for steps (the core has none)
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

## MVC mapping

iced uses the Elm architecture (`state`, `update(message)`, `view(state)`).
We map it onto MVC as follows:

- **Model** (`veta-core::model`): `Workbook` (open documents) and `Document`.
  Plain data, no I/O side effects beyond reading through `io`.
- **Controller** (`veta-core::controller`): the only way to change a
  `Document`. Takes a `Command`, validates it, applies it, pushes it onto the
  undo history. Returns an error or a change summary.
- **View**:
  - GUI: iced `view` functions render the model. iced `Message`s that change
    data are translated to `Command`s and sent to the controller; messages
    that only affect presentation (scroll position, selection, open ribbon
    tab, theme, zoom) change GUI state only: `App` (`app/state.rs`) and each
    tab's `GridView`.
  - CLI: each subcommand builds one or more `Command`s, runs them through
    the controller and prints the result.

## Document model

```
Document
├── path: Option<PathBuf>       // where it is saved; None for new/imported
├── source_file                 // the file the data is read from, and how
├── pipeline: Pipeline          // the source (a DataSource) and the steps
├── info, footer                // the file's layout and Parquet footer
├── metadata: FileMetadata      // key/value metadata, created_by, ...
├── writer: WriterSettings      // row group size, compression, encodings...
├── history: History            // undo/redo stacks of Changes
└── revision                    // bumped when the data shown may change
```

### DataSource
- A trait (`files/source/`): schema, row count, `read(range)`, and
  `read_columns(range, names)` for sources that store columns apart.
- `MemorySource` when the file decodes to no more than the memory budget
  (checked while reading: the footer's sizes aren't trusted, #157).
- `PagedSource` otherwise: chunks of 64K rows within row groups, decoded on
  demand into an LRU cache of a quarter of the budget, the columns of a
  chunk decoded on several cores.
- Both binaries use `mimalloc` as their allocator (decision 46): with the
  Windows system heap, the multi-GB allocations of sorts and saves were
  several times slower. Only visible on Windows.
- The memory budget (`memory.rs`) defaults to half of RAM; Settings and the
  CLI's `--memory` change it.
- Paged sorts sort by key range (`transforms/sort/buckets.rs`): sampled
  keys cut the range into buckets of ~48 MB, rows go to their bucket as
  they are read, and buckets are sorted on all cores and come out in order
  (no merge). Buckets stay in memory when the input fits half the budget,
  compacted every 64 input batches (a slice of every input batch made a
  large sort far slower); otherwise they go to temporary part files
  whenever they hold a quarter of the budget.
- Full passes and saves (save, filter, stats, CSV/JSON export) read the
  output in pieces of 1M rows, several at once on all cores
  (`Pipeline::read_parallel`, results in order); the paged source keeps a
  reader per piece being read and shares the cores between them. The writer
  gathers each row group and encodes every column chunk as a task on a
  pool of threads, several row groups at once (up to 1/8 of the memory
  budget), so few or uneven columns still use all cores.

### Translations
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
  names (from the `Step` data; the core has no step names),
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

### Steps
Every data change is a `Step`, Power Query style:

- Cell edits: consecutive edits collapse into one `EditCells` step holding a
  sparse map `(row, column) → value`.
- Row/column changes: `InsertRows`, `DeleteRows`, `AddColumn`,
  `KeepColumns`, `RemoveColumns`, `RenameColumn`, `MoveColumn`,
  `RemoveEmptyColumn`.
- Transformations: `Cast`, `Filter`, `Sort`, `Replace`, `FormatText`,
  `Fill`, `Split`, `Merge`, `CustomColumn` (formulas).
- Nested values: `ExpandStruct`, `ExplodeList`, `AddField`, `RemoveField`,
  `CollectList`, `CombineStruct`.

Each step transforms the output of the previous one. Each kind of step
answers for itself through the `Transform` trait (`steps/transform.rs`):
the shape after it (checking it), how to read a window of its output (by
default, computing it on the same window of its input), whether it needs
a full pass and that pass, whether it refers to rows by position, and
whether a column's values pass through it unchanged (so the file's footer
statistics still hold). The
pipeline only delegates, through `Step::with_transform`, the one match
over every kind of step. A new kind of step needs its `Step` variant and
transform, its recipe form (`files/recipe/`), its names (GUI
`i18n/model.rs`, CLI `names.rs`) and, to edit it, a `StepDialog`.

A list of steps saved
as JSON (`files/recipe/`, a `type` and `settings` per step) is a recipe the
GUI and the CLI can replay.

Reads of some columns (filter tests, statistics, sort keys) read only what
those columns need, down to the file: rows map through row steps, names
through renames, and columns a step doesn't compute pass through it; a
column a step computes (a formula, a cast) needs that step's whole input.

Evaluation is lazy and windowed: to display rows `a..b` the steps are
evaluated only for that window when each is row-preserving (map-like) or
knows where its rows come from (insert / delete rows). Steps that need a
full pass cache their result: a filter its kept row ranges, sort, fill,
collect and explode a materialized source (in memory, or a temporary
Parquet file for paged documents). Paged sorts are external (see
DataSource).

### Undo/redo
The controller turns each `Command` into a `Change` that knows how to apply
and revert itself (e.g. with the previous value of an edited cell, or the
removed step). `History` keeps applied changes on the undo stack; undoing
moves them to the redo stack. Merging consecutive cell edits into one step
is undone one edit at a time.

### Saving
- Data is produced by streaming the evaluated steps piece by piece into the
  writer, so large files never need to fit in memory. Steps still waiting
  for a full pass are computed first; a last filter or sort writes its
  output as it produces it.
- `WriterSettings` is read from the source file's metadata on open (row group
  size, per-column compression/encoding, dictionary, statistics, page size,
  format version) and reused on save. New documents get defaults.
- `ParallelWriter` (`files/writer.rs`) encodes column chunks on all cores.
  It opens the file once the first row group is gathered and turns the
  dictionary off for plain columns whose distinct values there outgrow the
  dictionary page (parquet would drop it for plain values anyway).
- Saving (and export) writes a new, owner-only temp file in the same
  directory and renames it over the target once complete, with the
  target's permissions (`files/replace.rs`, #162); the original is still
  being read during the write. A target that is a link is replaced where
  it points.
  Steps and undo history survive the save: the document keeps reading its
  source data from the old file through the open handle (or from memory),
  so undoing past the save works. The old file's disk space is freed when
  the document is closed.

## GUI layout

```
┌──────────────────────────────────────────────────────────┐
│ Ribbon: [Home] [Rows] [Columns] [Nested] [View]           │
├────────────────────────────────────────┬─────────────────┤
│                                        │ Side pane:      │
│   Data grid (virtualized)              │ Steps /         │
│                                        │ Statistics /    │
│                                        │ File            │
├────────────────────────────────────────┴─────────────────┤
│ File tabs: [sales.parquet] [users.parquet] [+]            │
├──────────────────────────────────────────────────────────┤
│ Status bar: rows, columns, memory mode, selection, zoom   │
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
veta-cli stats <file> [-c NAME]... [--json]
veta-cli convert <in> <out> [--from F] [--format parquet|csv|json|ndjson]
          [--delimiter C] [--quote C|none] [--decimal C] [--no-header]
          [--encoding utf8|latin1|windows1252|utf16le|utf16be] [--date-format F]
          [--on-error column|null|fail]
veta-cli apply <recipe.json> <file>        # run steps saved from the GUI
```

Rows and positions are numbered from 1, as in the GUI. Commands that modify
write in place unless `-o FILE` is given.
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

## Step status

Steps are evaluated in order until one fails or needs a full pass over its
input (filter, sort, fill). The pipeline's status is `Ready`, `Computing
{ step }` or `Broken { step, error }`; the document shows the output of the
last evaluated step. Changing a step in the middle (`RemoveStep`, `MoveStep`,
`ReplaceStep`) keeps the evaluated steps before it and re-evaluates the rest;
later steps that no longer apply are marked broken. Adding steps and saving
need status `Ready`. The GUI warns before changing a step when later steps
refer to rows by position (cell edits, row insert/delete).

## Full passes

A step needing a full pass leaves the pipeline `Computing`. `compute_job()`
detaches a `ComputeJob` (a pipeline clone) that runs on a worker thread,
reading its input in batches (the filter in 1M-row pieces on all cores) and
reporting progress; its result is a cache (kept row ranges for filters; a
materialized source for sort, fill, collect and explode) that
`install()` stores if the steps are unchanged (checked by step ids, the job's
`key`). The GUI runs one job at a time after every update, drops a job whose
key went stale, and cancelling undoes the change that started it. Saving
computes pending steps itself.

## Core rewrite (target design)

`veta-core` is being rewritten (#196) into a library that Rust code imports
like a polars or pandas script. The current code is replaced area by area on
`dv`, with no wrappers around it. This section is the design agreed in #197;
the methods to include, their names and parameters are reviewed in #198.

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
  computes them over all of its input, in pieces on all cores, and keeps
  their results (one value, or one per row) for its input
  (`Expr::prepare`); a lazy formula computes them once, on its first read.
  Formula text (decision 95) is Excel's operators over the Rust function
  names: `expr::parse("IF([score] >= 5, \"pass\", \"fail\")", &schema)`
  gives an `Expr` that keeps its text, and `Expr::to_formula` writes any
  expression back (recipes and the GUI's formula box hold this text).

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
row group's lowest and highest value, nulls and NaNs) which row groups its
condition can hold in (`Function::bound`: comparisons with a value,
`between`, `is_in`, `is_null`, `& | !`, `all`, `any`), through steps that
keep rows in place (picking, renaming, formulas on other columns). Rows in
the others aren't read; anything it can't tell may hold.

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
  (an edit after an undo copies the entries that frame sees). Past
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
| Column steps | `keep_columns`, `drop_columns`, `rename([(from, to)])`, `move_column(name, at)`, `move_columns(names, at)`, `reorder_columns(names)`, `insert_column(name, type, at)`, `apply_formula(name, expr, Invalid)`, `cast(column, type, CastOptions)`, `fill_null(column, Fill::Value / Down / Up)`, `replace(column, find, with, ReplaceOptions { whole_cell, case_sensitive })`, `format_text`, `split`, `merge_columns`, `unnest`, `explode`, `implode`, `add_field`, `remove_field`, `shift(column, n)`, `shift_all(n)` |
| Row steps | `filter(expr)`, `sort(keys, nulls_first)`, `slice(rows, columns)` (like `iloc`: rows and columns each `..`, a range or list, names or positions, or a mask), `keep_rows(rows)`, `sample(fraction, seed)`, `insert_rows(at, count)`, `drop_rows(rows)`, `set(row, column, value)`, `drop_nulls(columns)` (a row goes if any listed column is null; no columns means all), `unique(columns, Keep)`, `reverse`, `buffer` |
| Column statistics | `len` (rows, nulls included), `count_values` (non-null), `count_nulls`, `n_unique`, `min`, `max`, `sum`, `mean`, `median`, `std(sample)`, `var(sample)`, `quantile(q, Interpolation)`, `mode`, `skew(sample)`, `kurtosis(sample)`; later `frequencies` (how often each value appears; also the input for histograms and violin plots) |
| Frame statistics | `describe`, `stats(columns, [Stat])` (several in one pass) |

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
  "created_with": "veta 0.7.0", "source_file": "sales.parquet",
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
`var`, `std`, `skew` and `kurtosis` take `sample: bool`: `false` for the
values as the whole population (dividing by n; m₃/m₂^1.5; m₄/m₂² − 3),
`true` for a sample (n − 1; bias-corrected, as pandas).
