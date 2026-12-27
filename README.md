# VSRustium

A native, pure-Rust desktop code editor inspired by Visual Studio Code — built with `eframe`/`egui`, `ropey`, `tree-sitter`, `portable-pty`, `vt100`, and `tokio` — with zero Electron, zero Node.js runtime, and `unsafe_code = "forbid"` enforced across the workspace via `[workspace.lints.rust]`.

> **Status:** Early v0.1 foundation. VSRustium delivers the core workbench shell, rope-backed editor, syntax highlighting, workspace explorer/search, native Git integration, integrated PTY terminal, and async LSP/DAP foundations. It is **not** yet a drop-in replacement for VS Code's full Extension Host ecosystem; see the honest comparison and roadmap below.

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
| `vsr-syntax` | `tree-sitter` 0.25 syntax highlighting engine (Rust, JS/JSX, TS/TSX, JSON/JSONC, Python, HTML, CSS, TOML, Go, C) with safe UTF-8 boundaries, nested capture precedence, viewport range queries, incremental reparsing, and lexical fallback (YAML, SQL, Shell, Markdown, C++, PlainText). |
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
| Editor Core | `ropey` buffer, virtual viewport, undo/redo, multi-cursor, bracket matching, find/replace, folding, minimap | Monaco Editor | Soft-wrap layout engine, inline ghost text/inlay hints, sticky scroll |
| Syntax Highlighting | `tree-sitter` grammars + lexical fallback (viewport-scoped) | TextMate grammars + semantic tokens | More bundled grammars, LSP semantic tokens overlay, TextMate fallback |
| Explorer & Search | Lazy tree, `files.exclude`, atomic locked save, parallel search (`ignore`/`rayon`), file watcher | Built-in ripgrep + workspace trust | Replace-in-files across workspace, drag-and-drop move, trash integration |
| Source Control | Async native `git` CLI: status, stage/unstage/discard, commit, diff view, gutter bars, log, branches | Built-in Git extension + merge editor | Interactive rebase, 3-way merge conflict editor, blame annotations, stash UI |
| Integrated Terminal | Real PTY (`portable-pty` + `vt100`), multi-tab, 256-color/RGB, resize | xterm.js + node-pty | Scrollback selection/copy, hyperlink click, split terminals, shell profiles |
| Language Servers (LSP) | `vsr-lsp`: async stdio JSON-RPC client, cancellation-safe framing, diagnostics, hover/completion/definition APIs; `vsr-app` currently wires binary discovery & status bar indicator | Full LSP feature matrix | Spawn lifecycle + autocomplete popup UI, hover popover, code actions, rename symbol, format-on-save hook |
| Debugging (DAP) | `vsr-lsp`: cancellation-safe DAP framing & `DapSession` foundation; `vsr-app` currently shows adapter discovery & breakpoint list | Full interactive debugger UI | Variables/Call Stack/Watch panels, live stepping, conditional breakpoints, debug console eval |
| Extensions | VS Code `package.json` manifest parser & read-only `~/.vscode/extensions` metadata scanner | Full Node.js Extension Host & Marketplace | Open VSX / `.vsix` theme & snippet installer, WASM/sandboxed extension API |
| Configuration | JSONC `settings.json` with partial updates & unknown-key preservation, `keybindings.json`, snippets | Settings sync, profiles, workspace settings | Per-workspace `.vscode/settings.json` layering, live reload watcher, keybinding remapper UI |

---

## Prerequisites

- **Rust toolchain:** stable `rustc`/`cargo` (MSRV `1.82`; developed with `1.100.1`)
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
| Toggle Line Comment | `Ctrl+/` |
| Undo / Redo | `Ctrl+Z` / `Ctrl+Y` (`Ctrl+Shift+Z`) |

---

## CI

GitHub Actions (`.github/workflows/ci.yml`) runs on every push and pull request to `main`:

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace`
4. Independent `cargo check -p <crate> --locked` for every crate (preventing workspace feature unification from hiding missing feature declarations)
5. Headless `vsr-app --version` and `vsr-app --smoke-test`
6. Release build (`cargo build --release -p vsr-app --locked`) and smoke check

---

## License & Credits

VSRustium is licensed under the [MIT License](LICENSE) © 2026 VSRustium contributors.

Built on the Rust ecosystem, including `eframe`/`egui`, `ropey`, `tree-sitter`, `tokio`, `rayon`, `ignore`, `globset`, `notify`, `fs2`, `portable-pty`, `vt100`, `serde`, `thiserror`, `tracing`, `rfd`, and `arboard`.

*Visual Studio Code is a trademark of Microsoft Corporation. VSRustium is an independent open-source project inspired by its workflow and aesthetic.*
