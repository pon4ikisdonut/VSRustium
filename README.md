# VSRustium

A native, pure-Rust desktop code editor inspired by Visual Studio Code — built with `eframe`/`egui`, `ropey`, `tree-sitter`, `portable-pty`, `vt100`, and `tokio` — with zero Electron, zero Node.js runtime, and `unsafe_code = "forbid"` enforced across the workspace via `[workspace.lints.rust]`.

> **Status:** Early v0.1 (Phase 2 parity pass complete, 104 tests passing). VSRustium delivers the VS Code Dark Modern workbench shell, virtualized rope-backed editor with soft wrap / folding / rainbow brackets, 13 Tree-sitter 0.25 grammars + lexical fallback, workspace explorer/search, native Git integration (incl. branch switch, amend, stash, fetch/pull/push, inline blame, side-by-side diff), multi-tab PTY terminal with scrollback/bracketed paste/selection, live LSP client integration, and DAP/extension foundations. It is **not** yet a drop-in replacement for VS Code's full Extension Host ecosystem; see the honest comparison and roadmap below.

---

## Architecture

```mermaid
flowchart TD
    app["vsr-app (eframe/egui desktop shell)"]
    core["vsr-core (domain types, commands, errors, paths, events)"]
    config["vsr-config (JSONC settings, partial updates, themes, keybindings, snippets)"]
    editor["vsr-editor (ropey buffer, UTF-8 decoder, undo/redo, multi-cursor, find/replace, folding)"]
    syntax["vsr-syntax (tree-sitter + lexical fallback highlighter)"]
    workspace["vsr-workspace (file tree, glob exclude, atomic locked save, parallel search, watcher)"]
    git["vsr-git (async git CLI service, porcelain v2 -z, diff & gutter marks)"]
    terminal["vsr-terminal (portable-pty + vt100 multi-tab terminal)"]
    lsp["vsr-lsp (cancellation-safe LSP/DAP stdio client & extension manifest registry)"]

    app --> config
    app --> editor
    app --> syntax
    app --> workspace
    app --> git
    app --> terminal
    app --> lsp
    app --> core

    config --> core
    editor --> core
    syntax --> core
    workspace --> core
    git --> core
    terminal --> core
    lsp --> core
```

### Crate Overview

| Crate | Responsibility |
| --- | --- |
| `vsr-core` | Shared primitives (`DocumentId`, `Position`, `Range`, `Selection`, `TextEdit`, `LanguageId`, `Diagnostic`), VS Code-style command registry (`CommandId`), `VsrError`, `AppPaths`, async `VsrEvent` enums. |
| `vsr-config` | JSONC `settings.json` parser with lossless unknown-key round-tripping and explicit omitted/`null`/supplied partial update semantics; built-in VS Code themes (`Default Dark Modern`, `Default Dark+`, `Default Light Modern`, `Default High Contrast Dark`) plus external theme JSON loader; `keybindings.json` and snippet parsers. |
| `vsr-editor` | `ropey::Rope`-backed `TextBuffer`, incremental UTF-8 byte decoder, grouped undo/redo transactions, multi-cursor selections, bracket pair matching, find/replace (literal/case/word/regex), code folding ranges, `EditorDocument`. |
| `vsr-syntax` | `tree-sitter` 0.25 syntax highlighting engine (Rust, JS/JSX, TS/TSX, JSON/JSONC, Python, HTML, CSS, TOML, Go, C, C++, Bash/Shell, YAML) with incremental `InputEdit` reparsing, safe UTF-8 boundaries, nested capture precedence, viewport range queries, and lexical fallback (SQL, Markdown, PlainText). |
| `vsr-workspace` | Lazy sorted file explorer tree, `globset` `files.exclude` matching, OS-locked atomic file writes (`fs2`), parallel workspace search (`ignore` + `rayon`), `notify` filesystem watcher, recent folders persistence. |
| `vsr-git` | Non-blocking `git` subprocess service (no shell invocation, no `libgit2`/`openssl-sys` dependency): repo discovery, `porcelain=v2 -z` status, stage/unstage/discard/commit, branches, log, unified diffs, and editor gutter diff marks. |
| `vsr-terminal` | Real PTY shell sessions via `portable-pty` parsed with `vt100` (256-color/RGB cells, cursor, resize, clean shutdown) managed in multi-tab `TerminalManager`. |
| `vsr-lsp` | Cancellation-safe `Content-Length` framed JSON-RPC 2.0 client over stdio for LSP (`initialize`, `didOpen`/`didChange`/`didSave`/`didClose`, `hover`, `completion`, `gotoDefinition`, diagnostics), `DapSession` foundation, and VS Code `package.json` extension manifest/registry scanner. |
| `vsr-app` | GPU-accelerated `eframe`/`egui` workbench implementing the VS Code Dark Modern layout, virtualized code editor viewport, gutter, minimap, overlays, integrated terminal panel, and headless `--smoke-test` CLI flag. |

---

## VSRustium vs. VS Code (Honest Roadmap)

| Area | VSRustium v0.1 (Implemented) | VS Code | Phase 2 Roadmap |
| --- | --- | --- | --- |
| Runtime & UI | Native Rust binary (`eframe`/`egui`), no Electron/JS | Electron (Chromium + Node.js) | Custom GPU glyph atlas / shaping & Wayland polish |
| Layout & Themes | Title Bar/Command Center, Activity Bar, Sidebar, Editor Tabs, Breadcrumbs, Bottom Panel, Status Bar; 4 built-in themes + JSON theme loader | Full workbench, customizable layouts, marketplace themes | Multi-window detach, full grid split layouts, icon themes |
| Editor Core | `ropey` buffer, virtual viewport, soft word wrap, true code folding collapse, rainbow bracket colorization, custom scrollbars, undo/redo, multi-cursor, find/replace, minimap, 1:1 line/block editing | Monaco Editor | Inline ghost text/inlay hints, sticky scroll, Tab snippet expansion UI |
| Syntax Highlighting | 13 `tree-sitter` 0.25 grammars + incremental `InputEdit` reparsing + lexical fallback (viewport-scoped) | TextMate grammars + semantic tokens | LSP semantic tokens overlay, TextMate fallback |
| Explorer & Search | Lazy tree with propagated Git status badges, `files.exclude`, atomic locked save, parallel search (`ignore`/`rayon`), filtered file watcher; replace-in-files & external-change snapshot library APIs | Built-in ripgrep + workspace trust | Wire replace-in-files & external conflict reload banner into UI, drag-and-drop move, OS Trash |
| Source Control | Async native `git` CLI: status, stage/unstage/discard, commit/amend, branch switch, fetch/pull/push, stash/pop, side-by-side & inline diff, gutter bars, inline blame toggle, log | Built-in Git extension + merge editor | Interactive rebase, 3-way merge conflict editor, hunk-level staging |
| Integrated Terminal | Real PTY (`portable-pty` + `vt100`), multi-tab, 256-color/RGB, resize, app cursor mode, F1–F12/Ctrl/Alt encoding, bracketed paste, wheel scrollback, drag selection & copy/paste | xterm.js + node-pty | Hyperlink click, split terminals, shell profiles |
| Language Servers (LSP) | Live auto-spawned `LspClient` per language/workspace root (`didOpen`/`didChange`/`didSave`/`didClose`, diagnostics squigglies/Problems, hover popover, `Ctrl+Space` completion, `F12` Go to Definition, `Shift+Alt+F` format) | Full LSP feature matrix | Signature help popover, references/rename/code-action/document-symbol UI |
| Debugging (DAP) | Cancellation-safe DAP framing & `DapSession` foundation (`scopes`/`variables`/`evaluate`); UI discovers & selects adapters (`codelldb`, `lldb-dap`, `debugpy`, `dlv`) | Full interactive debugger UI | Wire live `DapSession` launch, Variables/Call Stack/Watch panels, live stepping, Debug Console REPL |
| Extensions | VS Code `package.json` manifest parser, read-only `~/.vscode/extensions` scanner, external extension theme loading in Theme Picker | Full Node.js Extension Host & Marketplace | Open VSX / `.vsix` installer, WASM/sandboxed extension API |
| Configuration | JSONC `settings.json` with partial updates & unknown-key preservation, `.vscode/settings.json` merging, save whitespace/format hooks, `keybindings.json` & `when`-clause evaluator, snippet expander (library) | Settings sync, profiles, workspace settings | Wire `ContextKeys`/`eval_when` & snippet Tab expansion into UI, keybinding remapper UI |

---

## Prerequisites

- **Rust toolchain:** stable `rustc`/`cargo` (MSRV `1.91`; developed with `1.100.1`)
- **`git`:** required on `PATH` for Source Control features
- **Linux system libraries** (Debian/Ubuntu):

```bash
sudo apt-get update && sudo apt-get install -y --no-install-recommends \
  pkg-config \
  libx11-dev \
  libxcb1-dev \
  libxcb-render0-dev \
  libxcb-shape0-dev \
  libxcb-xfixes0-dev \
  libxcursor-dev \
  libxi-dev \
  libxrandr-dev \
  libxkbcommon-dev \
  libxkbcommon-x11-dev \
  libwayland-dev \
  libgtk-3-dev \
  libfontconfig1-dev \
  libgl1-mesa-dev
```

---

## Build & Run

```bash
# Build the entire workspace (debug)
cargo build --workspace

# Run VSRustium opening the current directory
cargo run -p vsr-app -- .

# Run CLI checks without requiring a display server
cargo run -p vsr-app -- --version
cargo run -p vsr-app -- --smoke-test

# Build optimized release binary
cargo build --release -p vsr-app
./target/release/vsr-app /path/to/project
```

### Developer Checks (`Makefile`)

```bash
make fmt             # cargo fmt --all -- --check
make lint            # cargo clippy --workspace --all-targets -- -D warnings
make test            # cargo test --workspace
make check-features  # independent cargo check -p <crate> for every crate
make smoke           # run --version and --smoke-test
make release         # build optimized vsr-app binary
```

---

## Configuration & Paths

VSRustium stores its configuration, data, and cache in standard XDG/platform directories (via `dirs`):

- **Config:** `~/.config/vsrustium/` (`settings.json`, `keybindings.json`)
- **Data:** `~/.local/share/vsrustium/` (`extensions/`, recent folders)
- **Cache:** `~/.cache/vsrustium/`

Existing `~/.config/Code/User/settings.json` and `~/.vscode/extensions` paths are detected **read-only** when present; VSRustium never modifies your VS Code installation.

---

## Keyboard Shortcuts

| Action | Shortcut |
| --- | --- |
| Command Palette | `Ctrl+Shift+P` / `F1` |
| Quick Open | `Ctrl+P` |
| Go To Line | `Ctrl+G` |
| Settings | `Ctrl+,` |
| Toggle Primary Sidebar | `Ctrl+B` |
| Toggle Bottom Panel / Terminal | `Ctrl+J` / `` Ctrl+` `` |
| Explorer / Search / Source Control / Debug / Extensions | `Ctrl+Shift+E` / `F` / `G` / `D` / `X` |
| Save | `Ctrl+S` |
| Find / Replace in Editor | `Ctrl+F` / `Ctrl+H` |
| Toggle Line / Block Comment | `Ctrl+/` / `Ctrl+Shift+A` |
| Delete / Select Line | `Ctrl+Shift+K` / `Ctrl+L` |
| Insert Line Below / Above | `Ctrl+Enter` / `Ctrl+Shift+Enter` |
| Trigger Suggest (LSP) | `Ctrl+Space` |
| Go to Definition (LSP) | `F12` |
| Format Document | `Shift+Alt+F` |
| Undo / Redo | `Ctrl+Z` / `Ctrl+Y` (`Ctrl+Shift+Z`) |
| Terminal Copy / Paste | `Ctrl+Shift+C` / `Ctrl+Shift+V` |

---

## CI

GitHub Actions (`.github/workflows/ci.yml`) runs on every push and pull request to `main`:

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`
4. Independent `cargo check -p <crate> --locked` for every crate (preventing workspace feature unification from hiding missing feature declarations)
5. Headless `vsr-app --version` and `vsr-app --smoke-test`

### `[BUILD]` release flow

When a push to `main` has `[BUILD]` in the commit message, the `check` job runs first, and if it passes, a `release-build` job:

1. Bumps the workspace patch version via `scripts/bump-version.py` (e.g. `0.1.0` → `0.1.1`) — only the root `Cargo.toml` `[workspace.package].version` is changed; crate manifests use `version.workspace = true` and are untouched.
2. Builds the release binary (`cargo build --release -p vsr-app`, without `--locked` so `Cargo.lock` is updated for the new version) and smoke-tests it (`--version`, `--smoke-test`).
3. Uploads the release binary as a workflow artifact (`vsr-app-release-X.Y.Z`).
4. Commits **only** `Cargo.toml` and `Cargo.lock` with message `chore: bump version to X.Y.Z [skip ci]` and pushes to `main`.

Ordinary pushes (without `[BUILD]`) and pull requests skip the release job entirely.

**Requirements & safety notes:**

- The `release-build` job needs `contents: write` permission to push the version commit.
- The `[skip ci]` marker in the bump commit message tells GitHub Actions to ignore that push, preventing an infinite workflow loop.
- The version is committed and pushed **only after** the release build and smoke test pass, so a failed build never bumps the repo.
- The push is never forced; if the remote rejects it (e.g. non-fast-forward), the job fails and reports the error.

---

## License & Credits

VSRustium is licensed under the [MIT License](LICENSE) © 2026 pon4ikisdonut.

Built on the Rust ecosystem, including `eframe`/`egui`, `ropey`, `tree-sitter`, `tokio`, `rayon`, `ignore`, `globset`, `notify`, `fs2`, `portable-pty`, `vt100`, `serde`, `thiserror`, `tracing`, `rfd`, and `arboard`.

*Visual Studio Code is a trademark of Microsoft Corporation. VSRustium is an independent open-source project inspired by its workflow and aesthetic.*
