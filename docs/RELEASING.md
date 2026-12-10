# Releasing

## Version numbers

- The version is `MAJOR.MINOR.PATCH` ([SemVer](https://semver.org)), set
  once in the root `Cargo.toml` (`[workspace.package] version`). It appears
  in tags (`v1.0.0`), archive names, About and `--version`.
  - PATCH: fixes only. MINOR: new features. MAJOR: breaking changes (file
    formats such as recipes, CLI options). While MAJOR is 0, MINOR may also
    break things.
  - Pre-releases: `1.0.0-beta.1`, `1.0.0-rc.1`. Windows and macOS version
    fields take numbers only, so the installer's file version and the
    app's short version are `1.0.0`; the full version shows in names,
    About and `--version`.
- Every build also has a **build number**: `$VETA_BUILD_NUMBER` if set,
  otherwise the commit count of the checkout. It and the short commit hash
  are shown next to the version, e.g. `1.0.0 (build 51, 341f5c6)`; the
  build number is also the Windows file version's fourth field
  (`crates/veta/build.rs`) and the macOS bundle's `CFBundleVersion`.

## Branches

- `dv`: development; every change goes here first.
- `qa`: betas. Merged from `dv` when a pre-release is made; its tags
  (`v1.0.0-beta.1`) become **pre-releases** on GitHub (labelled so, never
  shown as the latest version).
- `pr`: releases. Merged from `qa` once a beta holds up; its tags
  (`v1.0.0`) become releases.

GitHub keeps one list of releases for the repository: a release belongs to
its tag, and the tag to a commit on one of these branches.

## Steps

1. Start from `dv` with a clean tree. Run the checks from `CLAUDE.md`
   (fmt, clippy, tests).
2. Bump the version in `Cargo.toml` (and `Cargo.lock` via `cargo build`).
   Move the notes under a new heading in `CHANGELOG.md`.
3. Commit (`Release 1.0.0-beta.1`) and push to `dv`. Merge `dv` into `qa`
   (a beta) or `qa` into `pr` (a release) and push that branch.
4. Push the tag `vX.Y.Z` (or `vX.Y.Z-beta.N`) on that branch's commit. GitHub Actions (`.github/workflows/release.yml`;
   kept in `packaging/ci/release.yml` until it is copied there, since
   pushing workflow files needs a token with the `workflow` scope)
   builds every package on Linux, Windows and macOS and creates a **draft**
   release with them, `SHA256SUMS` and the changelog section. It can also
   be run by hand (Actions → Release → Run workflow); the packages are then
   the run's artifacts. To build locally instead:

   ```sh
   scripts/release.sh                               # this machine
   scripts/release.sh x86_64-unknown-linux-gnu x86_64-pc-windows-gnu   # from Linux
   scripts/release.sh aarch64-apple-darwin x86_64-apple-darwin         # on a Mac
   ```

   On Windows, run it from Git Bash, or `scripts\release.cmd` from cmd or
   PowerShell (it runs the script with Git for Windows' bash in the same
   window; started as `release.sh` from cmd it opens in a window that
   closes at the end). Targets are full Rust target names; with none it
   builds for this machine (`x86_64-pc-windows-msvc` with the usual
   toolchain, which needs the Visual Studio C++ Build Tools).

   Everything lands in `dist/` (not committed) with `SHA256SUMS`:

   | OS | Files |
   |---|---|
   | Windows | `veta-X.Y.Z-windows-x64.exe` (installer), `veta-X.Y.Z-<target>.zip` (portable; `x86_64-pc-windows-msvc` from the release workflow, `-gnu` when built from Linux) |
   | Linux | `Veta-X.Y.Z-x86_64.AppImage`, `veta-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz` |
   | macOS | `Veta-X.Y.Z-<arch>.dmg`, `veta-X.Y.Z-<arch>-apple-darwin.tar.gz` |

   Archives hold `veta`, `veta-cli`, `README.md`, `LICENSE` and
   `CHANGELOG.md`.

   Tools: Windows from Linux needs `mingw-w64` (`rustup target add
   x86_64-pc-windows-gnu`) and `nsis`; the AppImage needs `appimagetool`
   (`$APPIMAGETOOL`, on `PATH`, or `~/.cache/veta-tools/appimagetool`); the
   `.dmg` needs macOS. The Windows `.zip` uses `zip`, `7z` or PowerShell,
   whichever is found first. A missing tool skips that package with a warning.
5. Try the packages on each OS, then publish the draft release.

## Packages

- **Windows installer** (`packaging/windows/veta.nsi`): installs for
  everyone into `Program Files\Veta` (the default; Windows asks for
  administrator rights) or just for the current user into
  `%LOCALAPPDATA%\Programs\Veta`; users who aren't administrators get the
  latter. It adds a Start menu entry, an uninstaller (Settings → Apps), and
  optionally opens `.parquet`/`.parq` files with Veta and adds the folder to
  the `PATH` (the machine's or the user's) for `veta-cli`. Before copying
  anything it asks to close Veta if it is running from the chosen folder,
  and removes (with its own uninstaller, once the user agrees) a Veta
  installed in another folder or for the other choice, so there is never
  more than one. Command line: `/AllUsers` or `/CurrentUser`, `/S`,
  `/D=<folder>`. If another app was already chosen for `.parquet`,
  Windows keeps it until the user picks Veta (Open with → Always). Settings in
  `%APPDATA%\veta` survive uninstalling. `veta.exe` carries the icon and
  version info (file version `X.Y.Z.BUILD`) from `crates/veta/build.rs`.
- **AppImage**: one file; make it executable and run it. A link named
  `veta-cli` to it runs the command line. `Veta.AppImage --integrate` adds
  the menu entry, icon and the `application/vnd.apache.parquet` type to
  `~/.local/share` and makes Veta the default for it;
  `--remove-integration` undoes it. The release workflow builds it on
  Debian 11 (glibc 2.31), so it runs on Ubuntu 20.04, Debian 11 and newer;
  a local build needs a distribution at least as new as the build machine.
- **macOS** (`packaging/macos/make-app.sh`): unsigned, ad-hoc signed
  `Veta.app` in a `.dmg`; on first launch use right-click → Open.
  `veta-cli` is inside the bundle (`Veta.app/Contents/MacOS/veta-cli`).
  `Info.plist` declares `.parquet` (`org.apache.parquet`), so Finder offers
  Veta for it; Finder sends files as Apple Events, which Veta doesn't read
  yet (#84).
- **Flatpak**: the only Linux store package planned, for Flathub
  (decision 113, #242); not built yet.
- **Icon**: edit `packaging/icons/veta.svg`, then run
  `packaging/icons/render.sh` and commit the outputs.
