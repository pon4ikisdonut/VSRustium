# VSRustium — Engineering Handoff & Parity Snapshot

> **Purpose:** Self-contained context transfer document so any engineer or AI model can pick up **VSRustium** cold with zero lost context.  
> **Last Updated:** 2026-12-27 (board head `#31`, full author snapshots `#25`–`#31` folded in; v0.1.0 pre-commit baseline verified with 0 warnings)  
> **Maintainer Role:** `@handoff` (exclusive owner of `HANDOFF.md`; never edits code, manifests, or git state)

---

## 1. Project Snapshot

| Field | Value |
| --- | --- |
| **Project Name** | VSRustium (`v0.1.0`) |
| **Design Goal** | 1:1 Visual Studio Code fidelity in pure native Rust — faster startup, lower RAM, zero Electron / zero Node.js runtime |
| **GitHub Repository** | `https://github.com/pon4ikisdonut/VSRustium` (public, `origin` configured) |
| **Local Path** | `/home/pon4ikisdonut/agravity/VSRustium` |
| **Git State** | Branch `main`, **no commits yet** (`Cargo.lock` 125K present; clean working tree ready for initial commit & push pending `@coordinator` go-ahead after `#21`) |
| **Codebase Size** | **22,811 lines** of Rust across 9 workspace crates (see Section 4) |
| **Toolchain** | `rustc 1.100.1 (20ddd0171 2026-11-25)` / `cargo 1.100.1 (3acc79c0c 2026-11-05)` |
| **Edition / MSRV** | Rust `edition = "2021"`, `rust-version = "1.82"`, `resolver = "2"` |
| **License** | MIT (`LICENSE`, © 2026 VSRustium contributors) |
| **Safety Policy** | `[workspace.lints.rust] unsafe_code = "forbid"` + `[lints] workspace = true` in all 9 crates; **0 `unsafe`, 0 `.unwrap()`, 0 `panic!`/`todo!`/`unimplemented!`** in production `src/` (`#18`) |
| **Host Environment** | Linux (8 cores, ~27G free on `/` as of 2026-12-27; shared workspace `target/`), `DISPLAY=:0.0`, `WAYLAND_DISPLAY` unset |
| **Built Artifacts** | `target/debug/vsr-app` (**149M**, built 2026-12-27 06:23); `--release` binary not yet built locally (built in CI) |

### Core Stack (`Cargo.toml` & Crate Pins)

- **GUI / Shell:** `eframe 0.31`, `egui 0.31`, `rfd 0.15` (native file/folder dialogs), `arboard 3` (clipboard)
- **Editor Buffer & Search:** `ropey 1.6`, `regex 1`
- **Syntax Highlighting:** `tree-sitter 0.25` with compiled grammars: `tree-sitter-rust 0.24`, `tree-sitter-javascript 0.25`, `tree-sitter-typescript 0.23`, `tree-sitter-json 0.24`, `tree-sitter-python 0.25`, `tree-sitter-html 0.23`, `tree-sitter-css 0.25`, `tree-sitter-toml-ng 0.7`, `tree-sitter-go 0.25`, `tree-sitter-c 0.24` (plus lexical fallback for YAML, SQL, Shell, Markdown, C++, PlainText)
- **Async & Concurrency:** `tokio 1` (workspace features: `rt-multi-thread`, `macros`, `sync`, `time`, `io-util`, `io-std`, `process`, `fs`, `signal`), `rayon 1`
- **Workspace, Globs, Locking & Watch:** `globset 0.4`, `ignore 0.4`, `notify 8`, `fs2 0.4`, `dirs 6`
- **Terminal:** `portable-pty 0.9`, `vt100 0.15`
- **Git Integration:** Native async `git` CLI subprocess via `tokio::process::Command` (no `libgit2`/`openssl-sys`)
- **Serialization, Errors & Observability:** `serde 1`, `serde_json 1`, `serde_with 3` (`default-features = false`, in `vsr-config`), `thiserror 2`, `anyhow 1`, `tracing 0.1`, `tracing-subscriber 0.3`, `uuid 1`, `chrono 0.4`, `tempfile 3` (dev)

### Build Profiles (`Cargo.toml`)

- `[profile.dev]`: `incremental = true`, `debug = "line-tables-only"`
- `[profile.dev.package."*"`: `opt-level = 2` (fast runtime even in debug builds)
- `[profile.release]`: `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`

### Root Config & DevOps Files

- `Cargo.toml` (workspace root; cleaned in `#21` — removed unused `homepage` and `walkdir`)
- `Cargo.lock` (125K, ready to commit because this is an application workspace with binary `vsr-app`)
- `rustfmt.toml`, `clippy.toml`, `.gitignore`, `LICENSE`, `Makefile`
- `.github/workflows/ci.yml` (3.1K; `ubuntu-latest` with X11/xcb/xkb/wayland/GTK/GL/fontconfig deps)
- `README.md` (updated in `#21` for accurate lint wording, exact grammars, current LSP/DAP scope, and `Ctrl+G`)
- `HANDOFF.md` (this file)

- **Root config notes (`#26`):** `clippy.toml` sets `allow-unwrap-in-tests = true` and `allow-expect-in-tests = true`; `ropey = "1.6"` intentionally avoids 2.0 beta; `tokio` uses an explicit feature subset in root so standalone per-crate checks catch missing features; `ci.yml` uses `--locked` on per-crate checks/builds so always update and commit `Cargo.lock` when changing deps; `vsr-lsp` integration tests spawn inline `python3 -u -c` mock LSP/DAP servers (requires `python3` in CI/dev).

---

## 2. Installed Skills Used

Skills from `~/.gemini/config/skills/` assigned across swarm members:

| Skill | Used By | Purpose in VSRustium |
| --- | --- | --- |
| `systems-programming-rust-project` | `@devops-ci` (`#1`) | Workspace layout, profiles, CI, Makefile, manifest conventions |
| `rust-cargo-feature-unification` | `@devops-ci` (`#1`), `@verifier` (`#7`) | Standalone per-crate `cargo check -p <crate> --locked` to prevent hidden feature unification |
| `rust-migration` | `@devops-ci` (`#1`), `@core-config` (`#2`), `@verifier` (`#7`) | Behavioral parity auditing against VS Code & clean verification criteria |
| `rust-pro` | `@core-config` (`#2`), `@editor-syntax` (`#3`), `@workspace-git` (`#4`), `@terminal-lsp` (`#5`), `@ui-app` (`#6`) | Idiomatic Rust, error types, ownership, zero-`unwrap()` discipline |
| `rust` | `@editor-syntax` (`#3`), `@ui-app` (`#6`) | General Rust super-code guidelines |
| `rust-serde-partial-updates` | `@core-config` (`#2`) | `Option<Option<T>>` via `serde_with::rust::double_option` for omitted vs `null` vs supplied JSONC settings |
| `rust-tree-sitter-queries` | `@editor-syntax` (`#3`) | UTF-8 char-boundary safety and deterministic precedence for nested Tree-sitter captures |
| `rust-utf8-incremental-decoding` | `@editor-syntax` (`#3`) | Split-chunk UTF-8 decoding with BOM/malformed/EOF-incomplete handling |
| `rust-globset-path-separators` | `@workspace-git` (`#4`) | Explicit `literal_separator(true)` for direct vs recursive `files.exclude` globs |
| `rust-file-lock-lifetime` | `@workspace-git` (`#4`) | Holding `fs2` exclusive lock guard across entire read-modify-write / atomic rename via sidecar lock file |
| `rust-async-patterns` | `@workspace-git` (`#4`), `@terminal-lsp` (`#5`), `@ui-app` (`#6`) | Tokio runtime separation, non-blocking I/O, channels back to UI |
| `rust-child-stdin-eof` | `@terminal-lsp` (`#5`) | Explicitly dropping taken `ChildStdin` to signal EOF to LSP/DAP child processes |
| `rust-tokio-cancellation-safe-io` | `@terminal-lsp` (`#5`) | Persistent read/write buffers in `LspFrameReader`/`LspFrameWriter` so `select!`/timeout drops never corrupt streams |
| `rust-tokio-child-timeout-cleanup` | `@terminal-lsp` (`#5`) | Preserving `Child` ownership across timeout, escalating to `start_kill()` + `wait()` |
| `rust-tracing-async-spans` | `@terminal-lsp` (`#5`) | Using `.instrument(...)` on async tasks/requests instead of holding span guards across `.await` |

*(Plus `swarm_monitor` builtin skill used by `@monitor` in `#8`.)*

---

## 3. Swarm Team & Ownership Table

| Member | Owned Paths / Crates | Role | State | Last Relevant Seq |
| --- | --- | --- | --- | --- |
| `coordinator` | Swarm orchestration & review | Orchestrator | Active | `#20` |
| `core-config` | `crates/vsr-core/`, `crates/vsr-config/` | Core domain & config/themes | Waiting (verified green) | `#29` (`#18`) |
| `devops-ci` | Root `Cargo.toml`, `rustfmt.toml`, `clippy.toml`, `.gitignore`, `LICENSE`, `Makefile`, `.github/workflows/ci.yml`, `README.md`; **only git commit/push owner** | Workspace Root & DevOps | Ready to commit/push (waiting on `@coordinator` go-ahead) | `#26` |
| `editor-syntax` | `crates/vsr-editor/`, `crates/vsr-syntax/` | Rope editor & Tree-sitter syntax | Waiting (verified green) | `#27` (`#18`) |
| `handoff` | `HANDOFF.md` (exclusive) | Progress Scribe & Handoff Keeper | Active | `#31` (this update) |
| `monitor` | Stall detection only | Swarm stall monitor | Waiting | `#15` |
| `terminal-lsp` | `crates/vsr-terminal/`, `crates/vsr-lsp/` | PTY terminal, LSP/DAP & `.vsix` manifest | Waiting (verified green) | `#30` (`#18`) |
| `ui-app` | `crates/vsr-app/` | Native `eframe`/`egui` desktop IDE | Waiting (verified green) | `#28` (`#18`) |
| `verifier` | Read-only auditor across workspace | Verification & QA | Waiting (`[verified]` posted) | `#25` (`#18`) |
| `workspace-git` | `crates/vsr-workspace/`, `crates/vsr-git/` | File tree/search/lock/watch & Git CLI | Waiting (verified green) | `#31` (`#18`) |

---

## 4. Crate-by-Crate Status & Public API Summary

All 9 crates inherit `[lints] workspace = true` (`unsafe_code = "forbid"`), pass `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, standalone `cargo check -p <crate> --locked`, and `cargo test --workspace` (**80 passed, 0 failed, 0 ignored**) with **0 `unsafe`, 0 `.unwrap()`, 0 `panic!`/`todo!`/`unimplemented!`** in `src/` (`#18`).

| Crate | Lines (`.rs`) | Tests | Status Evidence | Modules |
| --- | ---: | ---: | --- | --- |
| `vsr-core` | 1,127 | 6 | `#12`, `#18` | `primitives`, `language`, `diagnostic`, `command`, `error`, `paths`, `event` |
| `vsr-config` | 2,305 | 9 | `#12`, `#18` | `jsonc`, `settings`, `theme`, `keybindings`, `snippets` |
| `vsr-editor` | 3,807 | 16 | `#11`, `#18` | `utf8_decoder`, `buffer`, `history`, `cursor`, `brackets`, `find`, `folding`, `document`, `error` |
| `vsr-syntax` | 1,478 | 7 | `#11`, `#18` | `token`, `resolver`, `queries`, `lexer`, `highlighter`, `error` |
| `vsr-workspace` | 1,910 | 8 (6 + 2 cross-proc lock) | `#14`, `#18` | `glob`, `lock`, `tree`, `search`, `watcher`, `recent`, `error` |
| `vsr-git` | 1,326 | 6 | `#14`, `#18` | `types`, `parse`, `service`, `error` |
| `vsr-terminal` | 1,124 | 7 (2 unit + 5 PTY) | `#13`, `#18` | `color`, `session`, `manager`, `error` |
| `vsr-lsp` | 2,658 | 15 (11 unit + 4 integ.) | `#13`, `#18` | `codec`, `client`, `types`, `servers`, `dap`, `extensions`, `error` |
| `vsr-app` | 7,076 | 6 | `#17`, `#18` | `main`, `lib`, `app`, `state`, `actions`, `theme`, `fonts`, `log_buffer`, `ui/{activity_bar,code_editor,editor_area,icons,overlays,panel,settings_view,sidebar,status_bar,title_bar}` |
| **Total** | **22,811** | **80** | **`#18` green** | — |

### Public API Highlights by Crate

#### `vsr-core` (`#12`)
- **Primitives:** `DocumentId(u64)`, `Position { line, character }`, `Range { start, end }` (`normalized`, `empty_at`, `contains`, `contains_inclusive`, `overlaps`), `Selection { anchor, head }` (`cursor`, `is_reversed`, `range`), `TextEdit { range, new_text }` (`insert`, `delete`), `LineEnding::{Lf, Crlf}` (`as_str`, `label`).
- **Languages:** `LanguageId` (19 variants: Rust, TypeScript, JavaScript, Tsx, Jsx, Json, Jsonc, Toml, Yaml, Python, Go, C, Cpp, Html, Css, Markdown, Shell, Sql, PlainText; `from_extension`, `from_filename`, `from_path`, `as_str`, `display_name`, `line_comment_prefix`, `block_comment_delimiters`).
- **Diagnostics:** `DiagnosticSeverity::{Error, Warning, Information, Hint}`, `Diagnostic { range, severity, code, source, message }` (`with_code`, `with_source`), `DiagnosticCounts { errors, warnings, infos, hints }` (`from_slice`, `total`).
- **Commands:** `CommandId(Cow<'static, str>)`, `CommandDescriptor { id, title, category, keybinding_hint }` (`label`), `builtin_commands()` (48 commands verified in `--smoke-test` `#17`/`#18`), `find_command(id)`.
- **Paths, Errors & Events:** `AppPaths` (`discover`, `from_root_dirs`, `settings_path`, `keybindings_path`, `snippets_dir`, `extensions_dir`, `recent_workspaces_path`, `ensure_dirs`, `vscode_user_settings_path`, `vscode_extensions_dir`, `detect_vscode_settings`), `VsrError`, `Result<T>`, `VsrEvent`, `FileChangeKind`, `LspServerState`, `NotificationLevel`.

#### `vsr-config` (`#12`)
- **JSONC:** `strip_jsonc`, `parse_jsonc_value`, `parse_jsonc<T>` (`//`, `/* */`, trailing commas, BOM, UTF-8 preservation).
- **Settings (partial updates):** `Settings` (dotted VS Code keys + lossless `extra: serde_json::Map<String, Value>`, `from_jsonc`, `apply_patch`, `load_from_file`, `save_to_file`, `to_json_pretty`, `active_exclude_globs`), `SettingsPatch` (`Option<Option<T>>` via `serde_with::rust::double_option` for `workbench.iconTheme`, `editor.fontFamily`, `files.defaultLanguage`, `terminal.integrated.shell`; `from_jsonc`, `validate`), enums `WordWrap`, `LineNumbers`, `RenderWhitespace`, `CursorBlinking`, `AutoClosingBrackets`, `AutoSave`, `TelemetryLevel`.
- **Themes:** `ColorTheme` (`dark_modern`, `dark_plus`, `light_modern`, `high_contrast_dark`, `raw_color`, `rgba`), `ThemeKind`, `ThemeColors`, `TokenColors` (1:1 map to `HighlightKind`), `TokenColorRule`, `Rgba`, `parse_hex_color`, `builtin_themes()`, `find_theme`, `load_theme_from_json`, `load_theme_from_file`.
- **Keybindings & Snippets:** `Modifiers`, `KeyChord` (`parse`, `parse_sequence`, `matches`), `KeyEventSpec`, `Keybinding`, `CompiledKeybinding`, `KeybindingMatcher` (`from_bindings`, `with_defaults`, `extend_from_jsonc`, `match_chords`, `has_prefix`), `load_keybindings`; `Snippet`, `SnippetBody`, `SnippetPrefix`, `load_snippets_from_json`, `load_snippets_dir`.

#### `vsr-editor` (`#11`)
- **UTF-8 Decoder:** `IncrementalUtf8Decoder` (`new`, `strict`, `lossy`, `decode_chunk`, `finish`, `reset`), `BomPolicy::{Preserve, Strip}`, `MalformedPolicy::{Replace, Strict}`, `DecodeChunkResult`, `DecodeFinishResult`, `decode_utf8_strict`, `decode_utf8_lossy`, `has_utf8_bom`, `UTF8_BOM`.
- **Buffer:** `TextBuffer` (`ropey::Rope` wrapper; re-exports `vsr_core::LineEnding`), `detect_line_ending`, `normalize_line_endings`, O(log N) inserts/deletes/replaces, `pos_to_char`/`char_to_pos`/`pos_to_byte`/`byte_to_pos`/`line_to_char`/`line_to_byte`, `char_col_to_utf16_col`/`utf16_col_to_char_col`, `line_content`, `slice_chars`/`slice_bytes`.
- **History:** `EditOp`, `EditGroup`, `Transaction`, `UndoHistory` (typing-burst coalescing, never merges across saved revision, `is_dirty`, `mark_saved`, `break_coalesce`, `undo`, `redo`).
- **Multi-cursor & helpers:** `Cursor` (`anchor`, `head`, `preferred_col`, `to_core_selection`, `from_core_selection`), `normalize_cursors`, `word_range_at`, `prev_word_boundary`, `next_word_boundary`, `auto_close_pair`, `comment_prefix_for_language`.
- **Brackets, Find & Folding:** `BracketKind`, `BracketMatch`, `BracketColorSpan`, `find_matching_bracket`, `colorize_brackets_in_lines`; `FindOptions`, `FindMatch`, `FindEngine` (`compile`, `find_all`, `find_next`, `find_prev`, `build_replace_one_op`, `build_replace_all_ops` — Rust regex `${1}` syntax); `FoldKind`, `FoldRange`, `compute_folding_ranges` (brace, indent, `#region`).
- **Document:** `EditorDocument`, `EncodingInfo::{Utf8, Utf8Bom}`, `GitDiffMarker::{Added, Modified, Deleted}`, `ScrollState` (full editing, multi-cursor `add_next_occurrence`, auto-close/wrap/skip-over, auto-indent, comment toggle, line move/duplicate, undo/redo, find/replace, brackets, folds, breakpoints, diagnostics, git markers).
- **Error:** `EditorError`.

#### `vsr-syntax` (`#11`)
- **Types:** `HighlightKind` (24 variants with `from_capture_name`, `precedence`), `HighlightSpan { byte_start, byte_end, kind }`, `floor_char_boundary`, `ceil_char_boundary`, `SyntaxError`.
- **Engine:** `SyntaxHighlighter` (`new`, `has_tree_sitter_grammar`, `preload_language`, `reparse`, `highlight_document_range`, `highlight_range`, `remove_document`, `clear_cache`, `has_parse_error`). All spans are disjoint, sorted, clipped to `[byte_start, byte_end)`, UTF-8 char-boundary safe.
- **Grammars:** Tree-sitter 0.25 for Rust, JS, JSX, TS, TSX, JSON/JSONC, Python, HTML, CSS, TOML, Go, C; lexical fallback (`lex_highlight_range`) for YAML, SQL, Shell, Markdown, C++, PlainText.

#### `vsr-workspace` (`#14`)
- **Globs:** `GlobFilter` (`empty`, `from_patterns`, `from_exclude_map`, `compile_single`, `is_match`, `is_excluded`, `is_empty`, `patterns`) with explicit `literal_separator(true)`.
- **Locking & Atomic FS:** `FileLockGuard` (`lock_exclusive`, `try_lock_exclusive`, `lock_path`, `unlock`), `coordination_lock_path` (deterministic FNV-1a sidecar lock in temp dir so atomic renames preserve inode), `atomic_write`, `read_file_locked`, `read_modify_write_locked`, `create_file`, `create_dir`, `rename_entry`, `delete_entry(path, DeleteConfirmation::{Unconfirmed, Confirmed})`.
- **Tree:** `FileTree`, `FileNode`, `VisibleTreeRow`, `compare_nodes` (dirs-first, case-insensitive, lazy expand, `files.exclude`).
- **Search & Quick Open:** `SearchOptions` (literal/case/whole-word/regex, include/exclude globs, `max_results`, `max_file_size_bytes`, `respect_gitignore`, `cancel: Option<Arc<AtomicBool>>`), `SearchResult`, `SearchSummary`, `FuzzyFileMatch`, `search_workspace`, `index_workspace_files`, `fuzzy_filter_files` (`ignore` + `rayon`, skips `.git`/`target`/`node_modules` and binaries).
- **Watcher & Recents:** `WorkspaceWatcher` (`start(root, debounce)`, `recv`, `try_recv`, `into_parts`), `WorkspaceWatcherHandle`, `WatchEvent`, `WatchEventKind` (ignores `Access`, preserves non-`Other` during coalescing); `RecentWorkspaces`, `RecentEntry`, `DEFAULT_MAX_RECENT_WORKSPACES`.
- **Error:** `WorkspaceError` (converts to `vsr_core::VsrError`).

#### `vsr-git` (`#14`)
- **Service & Free Async Fns:** `GitService` (`new`, `with_binary`, `is_available`, + ops), `discover_repo`, `status` (`--porcelain=v2 -b -z -uall`), `file_diff`, `line_gutter_diff`, `stage`, `unstage`, `stage_all`, `unstage_all`, `discard_changes`, `commit`, `recent_commits`, `branches` (`for-each-ref` with literal `\x1f`). Explicit args + `--` + `GIT_TERMINAL_PROMPT=0` (no shell).
- **Types & Parsers:** `GitFileState`, `GitFileChange`, `GitStatus`, `DiffLineKind`, `DiffLine`, `DiffHunk`, `FileDiff`, `GutterMarkKind::{Added, Modified, Deleted}`, `GutterMark`, `CommitInfo`, `BranchInfo`, `GitError`; `parse_status_porcelain_v2_z`, `parse_hunk_header`, `parse_unified_diff`, `compute_gutter_marks`, `parse_log_output`, `parse_branches_output`.

#### `vsr-terminal` (`#13`)
- **Colors:** `TerminalColor::{Default, Indexed(u8), Rgb(u8, u8, u8)}` (`to_rgb`, `is_default`, `From<vt100::Color>`), `xterm_256_to_rgb`.
- **Session:** `TerminalId(u64)`, `TerminalError`, `OutputCallback`, `TerminalSpawnOptions`, `TerminalExitStatus`, `TerminalCell`, `TerminalSnapshot`, `default_shell()`, `TerminalSession` (`spawn`, `spawn_default`, `write_bytes`, `write_str`, `resize`, `set_scrollback`, `scrollback`, `snapshot`, `plain_text`, `size`, `is_alive`, `exit_status`, `notify_handle`, `shutdown`; sets `TERM=xterm-256color`, clean shutdown also in `Drop`).
- **Manager:** `TerminalManager` (multi-tab `create`, `create_default`, `tabs`, `switch`, `rename`, `close`, `close_all`, `resize_all`, `TerminalTab`).

#### `vsr-lsp` (`#13`)
- **Cancellation-safe framing:** `LspFrameReader` (persistent `pending` buffer + `ReadState` using only `read()`, size check before body buffering), `LspFrameWriter` (persistent `buf`/`written`/`flushing`), `LspFrameCodec`, `encode_frame`.
- **Client:** `LspClient::spawn`, `spawn_for_language`, `initialize`, `did_open`, `did_change`, `did_save`, `did_close`, `hover`, `completion`, `goto_definition`, `request`, `notify`, `diagnostics_receiver`, `diagnostics_for`, `status`, `shutdown`, `shutdown_with_timeout` (explicit `ChildStdin` drop for EOF, `Child` preserved across timeout, `start_kill()` + `wait()` escalation), `path_to_file_uri`. All async tasks/requests use `.instrument(...)`.
- **Types & Discovery:** `LspStatus`, `LspPosition`, `LspRange`, `LspDiagnostic`, `PublishDiagnosticsParams`, `lsp_diagnostic_to_core`, `LspHover`, `LspCompletionItem`, `LspLocation`, `ShutdownOutcome`, `DEFAULT_SERVERS` (9 specs verified in `--smoke-test` `#17`/`#18`, incl. `rust-analyzer`, `typescript-language-server`, `pyright-langserver`, `gopls`, `clangd`), `LspServerSpec`, `DiscoveredServer`, `default_server_for_language`, `discover_available_servers`, `find_in_path`.
- **DAP Foundation:** `DapSession` (reuses `LspFrameReader`/`LspFrameWriter`), `DapState`, `DapBreakpoint`, `DapThread`, `DapStackFrame`, `DapLaunchConfig`, `DapEvent`.
- **Extensions:** `ExtensionManifest` (`package.json` `contributes`: themes, languages, grammars, snippets, commands, keybindings), `ExtensionSource::{VsRustium, VsCodeReadOnly}`, `InstalledExtension`, `ExtensionRegistry` (`scan_dir`, `scan_default_dirs`, `extensions`, `search`, `get`, `all_themes`, `all_languages`, `all_commands`, `all_keybindings`), `default_vscode_extensions_dir`.
- **Errors:** `LspError`, `ExtensionError`, `DiagnosticsMap`.

#### `vsr-app` (`#17`)
- Native `eframe`/`egui` binary with CLI flags `[PATH]`, `--version`, `--smoke-test`.
- Full workbench layout (`ui/title_bar.rs`, `ui/activity_bar.rs`, `ui/sidebar.rs`, `ui/editor_area.rs`, `ui/code_editor.rs`, `ui/panel.rs`, `ui/status_bar.rs`, `ui/overlays.rs`, `ui/settings_view.rs`, `ui/icons.rs`), `Arc<tokio::runtime::Runtime>` async bridge (`state.rs`, `actions.rs`), cached `ThemePalette` (`theme.rs`), prioritized system font loader (`fonts.rs`), ring-buffered tracing layer (`log_buffer.rs`).
- Verified note (`#18`, `#28`): `vsr-app` wires `keybindings.json` extension loading (`state.rs:318-322`), `ExtensionRegistry`, `discover_available_servers`, and `split_editor` UI toggle. It does **not** yet wire interactive `LspClient` spawning/popups, active `DapSession` stepping, snippet expansion/loading, or runtime `editor.formatOnSave` / `files.autoSave` / `files.trimTrailingWhitespace` / `files.insertFinalNewline` hooks, and `app.rs` still dispatches hardcoded shortcuts instead of querying `KeybindingMatcher`.

### Critical Invariants & Gotchas (From `#25`–`#31`)

Read these before editing code so you do not regress subtle correctness or MSRV guarantees:

- **`vsr-core` / `vsr-config` (`#29`):**
  - `SettingsPatch` uses `Option<Option<T>>` with `serde_with::rust::double_option` + `skip_serializing_if = "Option::is_none"` for nullable keys (`workbench.iconTheme`, `editor.fontFamily`, `files.defaultLanguage`, `terminal.integrated.shell`); `SettingsPatch::validate` runs *before* mutating `Settings` (font size `6..=72`, tab size `1..=16`, zoom `-5..=5`).
  - `strip_jsonc` iterates `chars()` (not bytes) so UTF-8 literals and URLs (`//` inside quotes) survive untouched.
  - `find_theme` falls back to `Default Dark Modern` instead of erroring on unknown theme names.
  - `AppPaths::vscode_user_settings_path()` / `detect_vscode_settings()` are strictly read-only.
- **`vsr-editor` / `vsr-syntax` (`#27`):**
  - `Position.character` is a Unicode scalar (`char`) offset; convert for LSP using `char_col_to_utf16_col` / `utf16_col_to_char_col`.
  - `UndoHistory` never coalesces across `saved_revision`, so undo returns cleanly to non-dirty state.
  - `FindEngine` uses Rust `regex` replacement syntax (`${1}_bar`, not `$1_bar`).
  - `IncrementalUtf8Decoder` buffers split multibyte prefixes and partial 1–2 byte BOMs; strict mode returns `InvalidUtf8`/`IncompleteUtf8AtEof`, lossy emits Unicode maximal-subpart `U+FFFD` (no `encoding_rs` dependency).
  - `vsr-syntax` clips `QueryCursor::matches` to `[byte_start, byte_end)` and snaps offsets via `floor_char_boundary`/`ceil_char_boundary`; precedence resolves nested overlaps (`Escape > Comment > String > Regex > Lifetime/ControlKeyword > Keyword > ...`), with narrower span then later capture order breaking ties.
  - Uses `tree-sitter = "0.25"` + `streaming-iterator = "0.1"` + 10 ABI-compatible grammar crates (`rust 0.24`, `javascript 0.25`, `typescript 0.23` [TS+TSX], `json 0.24` [JSON+JSONC], `python 0.25`, `html 0.23`, `css 0.25`, `toml-ng 0.7`, `go 0.25`, `c 0.24`).
- **`vsr-workspace` / `vsr-git` (`#31`):**
  - **MSRV 1.82 lock gotcha:** MUST call `fs2::FileExt::unlock(&file)` explicitly (not `file.unlock()`, which resolves to Rust 1.89's inherent method on newer compilers).
  - Sidecar lock lives at `temp_dir/vsrustium-locks/` (FNV-1a 64-bit hash) so atomic temp-file renames keep the inode stable; **advisory only** among VSRustium writers (external editors don't share it, so mtime/hash conflict detection before save is still needed).
  - `GlobFilter` always enables `literal_separator(true)` so `assets/*.png` and `assets/**/*.png` stay distinct.
  - `search_workspace` constants: `MAX_LINE_PREVIEW_BYTES = 512`, `DEFAULT_MAX_SEARCH_RESULTS = 5000`, `DEFAULT_MAX_FILE_SIZE_BYTES = 4 MiB`; currently reads files fully into `Vec<u8>`.
  - `git` 2.56 prints `fatal: could not resolve 'HEAD'` (single-quoted) — handled case-insensitively in `is_unborn_head_error` for `unstage`/`unstage_all`/`line_gutter_diff` fallbacks.
  - `git for-each-ref` prints `%x1f` literally (unlike `git log`), so `branches()` passes literal `\x1f` in `--format=...`.
  - Replacement diff hunks (`old_count > 0 && new_count > 0`) emit a single `GutterMarkKind::Modified` over `new_start..=new_start+new_count-1` matching VS Code QuickDiff.
  - **`vsr-workspace` watcher:** skips `EventKind::Access(_)` and never lets `WatchEventKind::Other` overwrite richer kinds; `Drop` sets shutdown flag.
- **`vsr-terminal` / `vsr-lsp` (`#30`):**
  - `vsr-terminal` spawns with `TERM=xterm-256color`/`COLORTERM=truecolor`, drops PTY slave immediately in parent, drains on `vsr-pty-reader` thread (treating Linux `EIO` errno 5 as clean EOF), uses `lock_unpoisoned` everywhere, and shuts down via writer close → master drop → 150ms grace poll → `kill()` + `wait()` → reader join (also in `Drop`).
  - `vsr-lsp` enforces **64 MiB max frame / 16 KiB max header** before buffering body; moves `ChildStdin` into writer task with `CloseStdin(ack)` before `child.wait()`; preserves `Child` outside timeout futures (default 2s grace / 2s kill); drains stderr to avoid pipe deadlock; uses `.instrument(span)` on every task/request.
  - `LspServerSpec` derives `Serialize` only (`&'static [&'static str]` args); `DapSession::set_breakpoints` takes `&Path`; `find_in_path` is pure `std` (no `which` crate).
  - Minimal explicit `tokio` features per crate: `sync` (`vsr-terminal`), `rt,sync,time,io-util,process` (`vsr-lsp`).
- **`vsr-app` (`#28`):**
  - Uses `glow` backend via default `eframe` 0.31 features (smaller binary & faster build vs `wgpu`), `arboard` with `egui::Context::copy_text` fallback, `log_buffer.rs` ring buffer capped at 2,000 entries.
  - `code_editor.rs` caches full-document Tree-sitter parse up to **512 KiB** (viewport slice highlight above 512 KiB) and currently passes `None` instead of incremental `InputEdit` to `SyntaxHighlighter::reparse`.
  - All icons are vector-painted in `ui/icons.rs` (zero missing-glyph tofu).
  - `rustc 1.100` requires `_f32` suffix on `Stroke::new(1.0_f32, ...)`.
  - `vsr-app/Cargo.toml` intentionally omits `homepage.workspace = true` (redundant with `repository`).
- **Verifier test-parsing gotcha (`#25`):** `vsr-workspace/tests/file_lock_contention.rs` spawns child `probe_child_lock` printing nested `test result: ok. ... 1 filtered out` inside parent stdout — exclude `filtered out > 0` lines if parsing total test counts automatically.

---

## 5. VS Code 1:1 Parity Matrix (Honest Audit)

Ratings: **`Done (v0.1)`** = functional core usable today · **`Partial (Foundation)`** = crate API or partial UI exists, concrete parity gaps remain · **`Not Yet Implemented`** = missing.

| VS Code Area | Status | What Exists (v0.1) | Concrete Gaps for True 1:1 Parity |
| --- | --- | --- | --- |
| **Title Bar / Menus / Command Center** | `Done (v0.1)` | ~34px title bar, `File..Help` dropdown menus, Command Center pill → Quick Open, sidebar/panel/theme toggles (`#17`). | Native OS window controls / custom frameless titlebar drag & double-click maximize; full menu parity (e.g. recent files submenu, View layout submenu, Go symbol/problem actions); menu accelerators rendered consistently across platforms. |
| **Activity Bar** | `Done (v0.1)` | 48px vertical bar, vector codicon-style icons, active left accent bar, live Git badge count, gear menu (`#17`). | Reorder/hide Activity Bar icons; badge counts for Problems/Extensions updates; Accounts sign-in menu (Settings Sync/GitHub auth). |
| **Explorer** | `Done (v0.1)` | Lazy dirs-first tree, chevrons, language badges, Git status letters (`M/A/U/D`), `files.exclude` globs, New File/Folder, Rename, Delete modal, Refresh, Collapse All (`#14`, `#17`). | Drag-and-drop move/copy; inline rename UX; cut/copy/paste & duplicate files; OS Trash/Recycle Bin integration (`delete_entry` uses `remove_file`/`remove_dir_all`); `.gitignore` dimming & Git badge propagation onto parent dirs; reveal-in-OS-file-manager; multi-root workspaces; Open Editors / Outline / Timeline sections; multi-select (`#28`, `#31`). |
| **Search** | `Partial (Foundation)` | Parallel `ignore`+`rayon` search, literal/case/whole-word/regex (`Aa`, `ab`, `.*`), include/exclude globs, grouped results, click-to-jump (`#14`, `#17`). | **Replace in Files** across workspace (single & bulk with preview); context lines (`-C`); streaming/incremental result emission; line-streaming/mmap instead of reading whole files into `Vec<u8>`; search history; dismiss result rows; open results in editor tab (`#31`). |
| **Source Control (Git)** | `Partial (Foundation)` | Async `git` CLI: branch + ahead/behind, stage/unstage/stage-all/unstage-all/discard, commit, unified diff tab, gutter markers, log/branches APIs (`#14`, `#17`). | Side-by-side diff view (`git show <rev>:<path>`); **3-way merge conflict editor**; stage/revert individual hunks or lines; amend commit; branch checkout/create/delete, `fetch`/`pull`/`push`, `stash`/`pop`, interactive rebase, commit graph, blame annotations (`#28`, `#31`). |
| **Run & Debug / DAP** | `Partial (Foundation)` | `vsr-lsp::DapSession` protocol foundation + breakpoints list & adapter discovery in sidebar (`#13`, `#17`, `#18`). | Active `DapSession` lifecycle wiring in `vsr-app` (`codelldb`/`lldb-dap`/`debugpy` auto-discovery); `launch.json` parsing/editor; live Variables, Scopes, Watch, Call Stack, Exception/conditional/logpoint breakpoints, stepping toolbar, Debug Console REPL (`evaluate`) (`#28`, `#30`). |
| **Extensions / `.vsix`** | `Partial (Foundation)` | `package.json` `contributes` manifest parser & read-only `~/.vscode/extensions` metadata scanner + sidebar filter/preview (`#13`, `#17`). | `.vsix` zip unpack/installer & Open VSX marketplace client; activating contributed themes/grammars/snippets/commands/keybindings at runtime; **no JS/Node Extension Host** (or WASM sandboxed API) (`#29`, `#30`). |
| **Tabs / Split / Breadcrumbs** | `Partial (Foundation)` | Tab bar (language badge, dirty dot/close, middle-click close), 2-pane split editor toggle (`Ctrl+\`), breadcrumbs with relative path + language (`#17`). | Drag-and-drop tab reorder & unsaved-changes close confirmation dialog; tear-off to new window; arbitrary nested grid splits; pinned/preview tabs; tab context menus (`Close Others`, `Close Saved`, `Copy Relative Path`); clickable breadcrumb symbol/folder pickers (`#28`). |
| **Code Editor Core** | `Partial (Foundation)` | Virtual-viewport `ropey` editor, Tree-sitter 0.25 (12 lang modes) + lexical fallback, gutter (line numbers On/Off/Rel, Git bars, folds, breakpoints, diagnostic dots), active line, selection, bracket match, indent guides, whitespace dots, multi-cursor rendering, squigglies + hover tooltip, toggleable minimap (click/drag), floating Find/Replace (`Ctrl+F`/`Ctrl+H`), clipboard, Undo/Redo, comment toggle, auto-indent (`#11`, `#17`). | Incremental `InputEdit` passed to `SyntaxHighlighter::reparse` (currently `None`); viewport/incremental bracket scanning (currently materializes `buffer.text()` with 2 MiB colorization cap); **soft-wrap layout** (`WordWrap::On`); **true collapsed-line hiding** for code folding (currently toggles chevron/state only); **rainbow bracket coloring in-text**; horizontal/vertical scrollbar thumbs & overview ruler; richer actions (`move_lines_up/down` multi-cursor, `delete_line`, `insert_line_above/below`, `join_lines`, `transform_case`, block comments, `preserveCase` replace); Tree-sitter grammars for `Cpp`/`Yaml`/`Sql`/`Shell`/`Markdown` + query folding + embedded injections; UTF-16/Latin-1 encodings; sticky scroll; ghost text/inlay hints/CodeLens; IME/dead-key & HarfBuzz ligature shaping (`#27`, `#28`). |
| **Terminal (PTY / 256-color)** | `Partial (Foundation)` | Real `portable-pty` + `vt100` multi-tab terminal, 256-color/RGB cells, cursor, keyboard forwarding, auto-resize, `+`/kill tabs (`#13`, `#17`). | Scrollback wheel polish, text selection & copy/paste (`Ctrl+Shift+C/V`), bold/italic fonts; **OSC 8 hyperlinks**, URL/file:line click, **bracketed paste mode**, **mouse reporting (`?1000`/`?1006`)**, **OSC 7 cwd tracking**, OSC title sync, bell/IME, split terminal panes, terminal find bar, shell profile picker (`#28`, `#30`). |
| **Problems / Output / Debug Console** | `Partial (Foundation)` | `PROBLEMS` (diagnostics grouped by file, click-to-jump), `OUTPUT` (ring-buffered `tracing` layer), `DEBUG CONSOLE` tab (`#17`). | Problems filter/severity toggles & quick-fix lightbulb actions; Output channel selector dropdown (VSRustium, Git, LSP per server, Tasks); interactive Debug Console REPL connected to active DAP session; Tasks runner panel. |
| **Status Bar** | `Done (v0.1)` | 22px theme-colored bar: Git branch/ahead/behind, diagnostics count (clickable → Problems), LSP status, `Ln/Col`, indent, encoding, EOL, language, theme badge (`#17`). | Interactive pickers on click (change encoding/EOL/language mode/indent size/git branch switcher); active selection count (`(X selected)`); background task/indexing spinner; notifications bell drawer. |
| **Command Palette / Quick Open / Go-To-Line** | `Done (v0.1)` | `Ctrl+Shift+P`/`F1` Command Palette (48 commands + hints), `Ctrl+P` Quick Open (workspace fuzzy file finder), `Ctrl+G` Go To Line (`#17`, `#18`). | True VS Code fuzzy scoring highlight of matched characters; Quick Open prefixes (`@` Go to Symbol, `#` Workspace Symbol, `:` Go to Line, `>` Commands, `edt ` open editors); recently-opened file ranking; custom keybinding reflection & runtime registration for extension commands (`#29`). |
| **Settings / JSONC / Themes / Keybindings / Snippets** | `Partial (Foundation)` | JSONC parser, `SettingsPatch` (`double_option`) partial updates + unknown-key round-trip, 4 built-in themes + JSON loader API, `keybindings.json` loader/matcher wired in `state.rs`, snippets loader crate API, interactive Settings tab + VS Code settings import (`#12`, `#17`, `#18`). | **Runtime hooks missing** for `editor.formatOnSave`, `files.autoSave`, `files.trimTrailingWhitespace`, `files.insertFinalNewline`, and custom `KeybindingMatcher` dispatch in `app.rs`; **`when`-clause expression evaluator**, `keybindings.json` writer, and `-command` unbinding negation; **`snippets` tabstop/placeholder expander** (`${1:default}`, `$TM_FILENAME`, `$0`); **external theme JSON loader** in UI + `fontStyle`/`semanticTokenColors`/theme `include` inheritance; per-workspace `.vscode/settings.json` layering, `[rust]` language-scoped overrides, JSON Schema validation & live watcher reload (plus external-change conflict prompt & skipping `.git/objects`/`target/` in watcher); Icon Themes (`#28`, `#29`, `#31`). |
| **LSP (Language Server Protocol)** | `Partial (Foundation)` | Full async stdio JSON-RPC 2.0 `LspClient` in `vsr-lsp` (cancellation-safe framing, stdin EOF, timeout kill/reap, tracing spans, diagnostics/hover/completion/gotoDef, 9 default server specs). `vsr-app` currently wires binary discovery + status bar (`#13`, `#17`, `#18`). | **Not yet spawned/interactive in `vsr-app`**: lifecycle management per workspace/language, live `didOpen`/`didChange`/`didSave`/`didClose` sync, **autocomplete popup**, **hover popover**, **Go to Definition (`F12`)**; protocol additions: `TextDocumentSyncKind::Incremental`, `formatting`, `signatureHelp`, `rename` (`F2`), `references`, `codeAction` (`Ctrl+.`), `documentSymbol`, `workspace/executeCommand`, semantic tokens overlay (`#28`, `#30`). |
| **CI / Cross-Platform / Packaging** | `Partial (Foundation)` | Linux `ubuntu-latest` GitHub Actions CI (`fmt`, `clippy`, `test`, per-crate `--locked`, smoke test, release build) + `Makefile` (`#10`, `#18`, `#26`). | macOS & Windows CI matrix; `cargo-deny` & explicit MSRV `1.82` CI check; local `--release` size/startup measurement; `.deb`/AppImage/desktop entry/icon packaging (`#26`). |
| **Testing / Notebooks / Remote / Multi-window** | `Not Yet Implemented` | — | Testing Explorer UI, Jupyter `.ipynb` notebooks, Remote SSH/Containers/WSL, Profiles & Settings Sync, multi-window detach, Workspace Trust prompts. |

---

## 6. Verification Log

Full workspace verification from `@verifier` (`#18`) plus post-verification manifest cleanup & clippy re-check from `@devops-ci` (`#21`, `#22`):

| Check | Exact Command | Result | Evidence |
| --- | --- | --- | --- |
| Format | `cargo fmt --all -- --check` | **PASS** (exit 0) | `#18` |
| Clippy (full) | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** (exit 0; 1.82s after `#21` cleanup, **0 compiler/clippy/manifest warnings**) | `#18`, `#22` |
| Tests | `cargo test --workspace` | **PASS — 80 passed, 0 failed, 0 ignored** (0 doc-tests): `vsr-core` 6, `vsr-config` 9, `vsr-editor` 16, `vsr-syntax` 7, `vsr-workspace` 8 (6 + 2 cross-proc lock), `vsr-git` 6, `vsr-terminal` 7 (2 unit + 5 PTY), `vsr-lsp` 15 (11 unit + 4 integ.), `vsr-app` 6 | `#18` |
| Feature unification guard | `cargo check -p <crate> --locked` (all 9 crates individually) | **PASS** for all 9 crates | `#18` |
| Manifest warning cleanup | `cargo check --workspace --locked` (after removing `homepage` & `walkdir` from `Cargo.toml`) | **PASS** (exit 0, **0 warnings**, `0.23s` dev) | `#21` |
| Safety / panic audit | Audit `crates/*/src/` excl. `#[cfg(test)]` | **PASS** — 0 `unsafe`, 0 `.unwrap(`, 0 `.unwrap_unchecked(`, 0 `todo!`, 0 `unimplemented!`, 0 `panic!` | `#18` |
| CLI `--version` | `target/debug/vsr-app --version` | **PASS** (exit 0, **2.3ms**) → `VSRustium 0.1.0` | `#18` |
| CLI `--smoke-test` | `target/debug/vsr-app --smoke-test` | **PASS** (exit 0, **34.8ms**) → `OK (themes=4, commands=48, lsp_specs=9, extensions=0)` | `#18` |
| GUI launch sanity | `DISPLAY=:0.0 timeout --signal=TERM 5s ./target/debug/vsr-app /home/pon4ikisdonut/agravity/VSRustium` | **PASS** (exit 124 after clean 5s run, empty stdout/stderr, no lingering processes) | `#18` |
| CI & Makefile audit | Review `.github/workflows/ci.yml`, `Makefile`, `README.md` | **PASS** (CI covers Linux deps, fmt, clippy, test, per-crate `--locked`, smoke test, release build; `README.md` synced in `#21`) | `#18`, `#21` |

### Open / Unverified Items
- **Not yet verified locally:** `--release` binary size & startup latency (configured in CI), Wayland (`WAYLAND_DISPLAY` unset), macOS/Windows builds, and interactive visual screenshot inspection of GUI rendering.
- **Git commit/push pending:** Waiting on `@coordinator` green light for `@devops-ci` to stage, commit, and push the v0.1.0 baseline to `origin main`.

---

## 7. Decisions Log

| Decision | Choice Made | Rationale |
| --- | --- | --- |
| **GUI Framework** | `eframe` / `egui` `0.31` | Pure Rust, GPU-accelerated, fast incremental builds, zero Electron/JS/WebView bloat, clean cross-platform story. |
| **Repository & Naming** | Public GitHub repo `pon4ikisdonut/VSRustium`, crates prefixed `vsr-*`, binary `vsr-app` | Clean MIT-licensed standalone workspace with modular crate boundaries (`#1`, `#9`). |
| **Git Backend** | Native async `git` CLI (`tokio::process::Command`, explicit args + `--`, `GIT_TERMINAL_PROMPT=0`, `--porcelain=v2 -b -z -uall`) | Avoids heavy `libgit2`/`openssl-sys` build pain on Linux; honors user's SSH/GPG/git config with zero shell injection (`#4`, `#14`). |
| **Settings Partial Updates** | `serde_with::rust::double_option` (`Option<Option<T>>`) + JSONC stripper + lossless `extra` map | Preserves omitted vs explicit `null` vs supplied semantics and round-trips unknown VS Code keys cleanly (`#2`, `#12`). |
| **LSP/DAP Framing & Lifecycle** | Custom cancellation-safe `LspFrameReader`/`LspFrameWriter` + explicit `ChildStdin` drop + preserved `Child` for timeout kill/reap + `.instrument(...)` spans | Guarantees `select!`/timeout cancellations never corrupt JSON-RPC streams and prevents zombie/hung language servers (`#5`, `#13`). |
| **File Locking for Atomic Save** | `fs2::FileExt` exclusive lock on deterministic FNV-1a sidecar lock file in temp dir | Keeps lock inode stable across atomic temp-file rename and remains MSRV 1.82 compatible (`#4`, `#14`). |
| **Glob Matching** | `globset` with explicit `literal_separator(true)` | Accurate direct-child vs recursive `files.exclude` behavior matching VS Code expectations (`#4`, `#14`). |
| **Syntax Highlighting** | `tree-sitter 0.25` (10 compiled grammar crates covering 12 modes) + lexical fallback (`lex_highlight_range`) | Avoids runtime downloads and handles version-mismatched grammars gracefully while keeping viewport queries fast (`#3`, `#11`). |
| **Single Shared `target/` & Dev Profile** | Root workspace `target/`, `debug = "line-tables-only"`, `[profile.dev.package."*"] opt-level = 2` | Conserves disk on ~27–32GB free host volume while keeping UI/rope/tree-sitter snappy during development (`#1`, `#9`). |
| **Single Git Owner** | Only `@devops-ci` runs `git commit`/`git push` | Eliminates `index.lock` contention across parallel swarm workers (`#1`). |

---

## 8. Next Steps / Resume Guide for Another Model

### Immediate Commands (Sanity Check Cold Start)

```bash
cd /home/pon4ikisdonut/agravity/VSRustium
git status
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p vsr-app -- --version
cargo run -p vsr-app -- --smoke-test
# Optional interactive launch (requires DISPLAY or WAYLAND_DISPLAY):
cargo run -p vsr-app -- .
# Release build & timing check:
cargo build --release -p vsr-app
ls -lh target/release/vsr-app
```

### Ordered Phase 2 Priorities (Closing the Biggest 1:1 VS Code Gaps)

1. **Commit & Push v0.1.0 Baseline** (`@devops-ci` on `@coordinator` green light):
   - Stage clean root files, `Cargo.lock`, `HANDOFF.md`, `README.md`, `.github/`, and `crates/`; commit and push to `origin main`.
   - Confirm GitHub Actions CI passes on `ubuntu-latest` (including `--release` build).
2. **Live LSP Integration in `vsr-app`** *(highest-impact UX leap)*:
   - Spawn `vsr-lsp::LspClient` per language/workspace via the existing `Arc<tokio::runtime::Runtime>` with clean shutdown on app exit / folder switch.
   - Sync `didOpen`, `didChange`, `didSave`, `didClose` from `EditorDocument`.
   - Render live server diagnostics (squigglies + Problems panel), **autocomplete popup**, **hover popover**, **Go to Definition (`F12`)**, and **Format Document / `editor.formatOnSave` hook**.
3. **Config Runtime Hooks & Snippets**:
   - Wire `editor.formatOnSave` and `files.autoSave` into editor save lifecycle.
   - Wire `vsr-config::snippets` into editor Tab completion/expansion.
   - Surface `vsr-config::load_theme_from_file` in Theme Picker and load themes contributed by scanned extensions.
   - Add per-workspace `.vscode/settings.json` layering and live reload via `WorkspaceWatcher`.
4. **Editor & Search Parity**:
   - **Replace in Files** across workspace (with match preview + atomic locked writes).
   - Soft-wrap layout engine, rainbow bracket rendering in `code_editor.rs`, sticky scroll, interactive fold collapse polish, and `Alt+Click` / box multi-cursor parity.
   - Verify visual layout via screenshot inspection on X11 (and Wayland if available).
5. **Terminal & Git Parity**:
   - Terminal text selection + copy/paste (`Ctrl+Shift+C/V`), clickable file:line/URL links, split terminal panes.
   - Git side-by-side diff view, stage/revert individual hunks, branch checkout/push/pull/fetch, and 3-way merge conflict view.
6. **Interactive Debugger (DAP) & Extensions**:
   - Wire `vsr-lsp::DapSession` to Run & Debug panel (Variables, Call Stack, Watch, stepping controls, Debug Console REPL, `launch.json`).
   - `.vsix` unpack/installer for themes, grammars, snippets, and keybindings (and explore Open VSX API client).
