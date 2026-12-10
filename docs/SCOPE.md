# Veta — Scope

Veta is a desktop application for reading and editing Apache Parquet files,
in the spirit of Microsoft Access / Power Query, with a companion command-line
interface that exposes the same editing capabilities.

## Goals

### Files
- Open Parquet files of any size. A file opens read as needed, so its
  first rows show at once, and moves into memory in the background when it
  fits the memory budget; larger files stay read on demand, in chunks within
  row groups. The budget defaults to half of RAM and is configurable.
- Multiple open files, each in its own tab. Tabs sit at the bottom of the
  window, like Excel sheets.
- Save (in place) and Save As.
- On save, preserve the original writer settings: row-group size, page size,
  per-column compression and encoding, dictionary usage, statistics, format
  version. Defaults apply only to new files.
- A dialog to inspect and change writer settings.
- Import from and export to other formats: CSV and JSON first; others later.

### Editing
- Edit individual cells.
- Add, delete and reorder rows and columns.
- Edit metadata: file key/value metadata, column names, schema/types and
  writer settings.
- Undo/redo for every change, from v1.

### Transformations (applied steps)
- Every change to the data is recorded as a step in an ordered list, like
  Power Query's "Applied Steps": steps can be inspected, edited, removed and
  reordered.
- Changing a column's type (cast) is a transformation with explicit options
  (e.g. decimal separator `.` vs `,`, date formats, what to do on failure).
- Computed columns and filters are Excel-like formulas over a library of
  functions (math, text, dates, statistics, lists, structs).
- Steps can be saved to a recipe file and replayed from the CLI.

### Analytics
- A side pane with per-column statistics: count, null count, distinct count,
  min, max, mean, standard deviation, median and quartiles, the most
  frequent values, text lengths, a histogram and a violin plot.

### Nested types
- Struct, list and map columns, nested to any depth: shown and edited in
  the grid, flattened into columns or rows and nested back.

### User interface
- Ribbon with Home, Rows, Columns, Nested and View tabs (started from Power
  Query's; redesigned in #88). Copy, cut and paste with other apps.
- Configurable themes: font, color scheme, light/dark mode. Themes are TOML
  files; a default light and dark theme ship with the app.
- In English and Spanish; more languages are translation files.

### CLI
- Two binaries: `veta` is the desktop app (`veta [FILE]...`); `veta-cli`
  runs headless commands (e.g. `veta-cli info file.parquet`,
  `veta-cli set-cell ...`, `veta-cli apply recipe.json ...`,
  `veta-cli convert ...`).

### Platforms
- Windows, macOS, Linux. Mobile is out of scope.

## Non-goals (for now)
- Mobile platforms.
- Multi-file datasets / partitioned directories (may come later).
- Remote storage (S3, HTTP, etc.).
- SQL query engine.
- Formulas per cell like Excel; computations happen through steps.

## Stack and constraints
- Rust (stable), Cargo workspace.
- UI: [iced](https://iced.rs) (latest stable, currently 0.14).
- Minimal dependencies. Approved so far:
  - `arrow`, `parquet` — official Apache Arrow/Parquet crates (data, compute
    kernels, CSV/JSON readers and writers).
  - `iced` — GUI.
  - `clap` — CLI argument parsing.
  - `rfd` — native file dialogs.
  - `serde` + `toml` — config and themes; `serde_json` — recipes and nested
    values.
  - `sysinfo` — RAM and free disk for the memory and disk budgets.
  - `mimalloc` — the allocator of both binaries.
  - `statrs` — distributions and special functions; `regex` — text
    patterns in formulas.
  - `uds_windows` — the single-instance socket on Windows;
    `embed-resource` — the Windows icon and version info (build time).
  - Any new dependency must be justified in `docs/DECISIONS.md`.
- A UI-free core library (`veta-core`) that both front ends, and other Rust
  programs, use (see `ARCHITECTURE.md`).
- License: Apache-2.0.

## Process
- Work is tracked in GitHub issues: one parent issue per milestone, with
  sub-issues as tasks.
- Development happens on the `dv` branch with direct pushes; `qa` holds
  betas and `pr` releases (see `RELEASING.md`).
- No CI on pushes: `cargo fmt --check`, `cargo clippy -- -D warnings` and
  `cargo test` are run locally before every push. Release packages are built
  by GitHub Actions on version tags.
