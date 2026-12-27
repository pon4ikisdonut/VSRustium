# VSRustium — Engineering Handoff & Parity Snapshot

> **Purpose:** Self-contained context transfer document so any engineer or AI model can pick up **VSRustium** cold with zero lost context.  
> **Last Updated:** 2026-12-27 (Phase 4 in progress, release `0.1.6`)
> **Maintainer Role:** `@handoff` (exclusive owner of `HANDOFF.md`; never edits code, manifests, or git state)

---

## Current work — Phase 4 (2026-12-27)

This section supersedes older task lists and historic test counts below. The target is a lightweight native Rust workbench with VS Code Dark Modern appearance and editing workflows. Exclude AI features, assistants, chat, Copilot commands and related UI. Keep ordinary language servers, diagnostics, completions and debugging. Commit verified changes in small groups and keep this section current. Development commits are local until publication is requested.

### Main after 0.1.6 — unreleased

The four additions count as partial workflows. The README checklist now gives main 12.5/20 (62.5%). Published 0.1.6 remains at 10.5/20 (52.5%).

- `vsr-app/src/multi.rs` handles local JSONC workspaces. Save folder changes explicitly. Save As records the new session identity in Recent. Workspace settings override user settings and the first folder overrides both. Git/debug use that first root. Terminals, tasks, tests and containers use the active folder. Quick Open, search, replace, watchers, LSP initialization and Node workspace folders cover all roots. Reject nested, duplicate and URI roots.
- `testing.rs` shares a runner between the dock and modal. Cargo and Python unittest discovery require trust. Output is capped at 512 KiB per stream. Follow up with test binary identity and adapter support.
- `marketplace.rs` uses curl for Open VSX. `install.rs` validates VSIX paths and package identity, stages extraction using zip 4.6 and renames into the registry. Duplicates are rejected. No signatures, updates or automatic code activation. Keep explicit approval for Node execution.
- `containers.rs` delegates to devcontainer and Docker via PTY. Optional container terminals and tests use the CLI. Files, tasks, Git, debug and language servers stay on the host. The generated Ubuntu configuration parsed with the CLI using a stub for Docker discovery. Docker socket unavailable locally. Verify start, shell, tests, lifecycle and rebuild on a Docker host.
- Linux verification at cc38adf passed 377 tests with `cargo test --workspace --locked`, Clippy with warnings denied and the smoke test. Use isolated XDG config/data directories, `VSRUSTIUM_TEST_OPEN_VSX=1` for live download and `VSRUSTIUM_TEST_JUPYTER_PYTHON` pointing to an interpreter with jupyter_client and ipykernel. The live test installed a GitHub theme in temporary storage.

### Release 0.1.6

- Windows portable workflow builds release x64 ZIP and SHA-256 on main, version tags, manual dispatch and published releases. Only release events upload assets to Releases. The script checks the extracted executable. This does not retrofit the published 0.1.5 binaries.
- Custom JSON/JSONC themes import as local declarative packages. Settings and Quick Input include imported themes. Workbench color overrides accept global keys and exact bracketed names. Borealis example and screenshot live in docs/themes.
- Recovery is locked per workspace. A second window uses save prompts and cannot take over until reopened or switched. Save All asks for paths for untitled editors and cancels exit if saving fails. Ctrl+R opens recent folders. Ctrl+Shift+T reopens closed files. User setting window.restoreWindows set to one opts into restoring the latest local folder.
- Linux passed 364 tests with Node and Jupyter integration enabled, formatting and strict Clippy. The 20-workflow assessment now scores 52.5% with settings and shortcuts in everyday use. Debian and Arch/Artix packages matched the standalone binary and passed smoke tests with 10 themes, 94 commands and 9 language server specifications. Verify Windows ZIP and its separate SHA-256 on each release.

### Release 0.1.5

- The README lists commands, setup and limits. Merge Editor supports editable per-hunk results, diff3 base, undo and guarded finish. No automatic staging. Standard seven-character markers only.
- Settings now includes breadcrumbs and local history. Emmet handles text and HTML attributes. Markdown renders pipe tables up to 12 columns without alignment. Tasks merge workspace defaults and host overrides. Test PowerShell execution on Windows.
- Declarative folder installation is separate from the opt-in Node process in host.rs and extension_host.cjs. Explicit trust, no sandbox. Command snapshots use tab and version guards. Improve API compatibility, extension lifecycle and multi-extension hosting next.
- notebook.rs and notebook_kernel.py implement explicitly trusted local Python execution for nbformat 4. Set VSRUSTIUM_TEST_JUPYTER_PYTHON for the real kernel test. No rich media or alternative kernels yet.
- remote.rs provides interactive SSH and Linux SSHFS. Saves go through the normal editor pipeline. Verify remote atomic replacement, disconnect and cleanup on a FUSE-capable Linux host. The local test mount against an OpenSSH SFTP subprocess failed at fusermount3 with Operation not permitted. No live remote connection tested.
- Linux passed 357 tests including real Node and Jupyter runs, strict Clippy and formatting. CI 52136450922 passed Linux, macOS, Windows and Rust 1.91 on d4d6146 after the Windows CommonJS path fix. The 0.1.5 Linux release was built locally. The extracted Debian and Arch/Artix executables matched the standalone binary and passed smoke tests. All require glibc 2.43 or newer. The README and changelog estimate 50% workflow coverage using 20 equally weighted non-AI scenarios.

### Release 0.1.4

- Ten built-in themes. Ctrl+K Ctrl+T previews with arrows, Esc rolls back, selection updates JSONC. Check Orchid and Glacier for dark/light regressions.
- Terminal menu and Ctrl+Shift+B open a confirmation picker for shell and process tasks from .vscode/tasks.json. Supports variables, cwd, environment and default build groups. No task chains, platform overrides, custom shells or problem matchers yet.
- Desktop sessions checkpoint changed tabs at two-second intervals. Set `files.hotExit` to `off` before startup to disable recovery. Conflicting edits recover as separate unsaved tabs. Backups are plain local JSON under sessions-v1. Concurrent windows on one workspace can replace each other's checkpoint. Test cross-window coordination next.
- Local History stores up to 20 prior UTF-8 versions per path up to 1 MiB each under history-v1. Disable with `workbench.localHistory.enabled` set to false. Restore opens an unsaved copy.
- Markdown preview (Ctrl+Shift+V in Markdown) renders a limited subset up to 128 KiB. Links and images remain literal. Emmet command supports single-caret HTML tags, classes, IDs, children, siblings and repetition. No CSS or Tab expansion.
- Linux workspace tests passed (335), strict Clippy passed. The Linux x86-64 binary passed smoke checks with 10 themes, 84 commands and 9 language server specifications. Debian and Arch/Artix packages contain identical executables and require glibc 2.43 or newer. See CHANGELOG.md.
- Outstanding parity work includes extension execution and distribution, workspace trust, multi-root, remote environments, notebooks, test discovery, profiles and sync, merge editor, updates and localization. Continue testing editor, Git, terminal, language tooling and debug workflows against VS Code.

### Published release 0.1.3

The release push includes workbench keyboard and mouse regression tests, literal Git file operations, bounded PTY reader shutdown, multicursor edits, regex replacement, DAP event ordering and LSP server requests. The Linux workspace suite passed 318 tests, along with formatting and strict Clippy. The CI fixes use canonical paths for autosave conflicts and isolated Python mocks for debugger tests. GitHub Actions run 52075830103 passed Linux, macOS, Windows and Rust 1.91. Release v0.1.3 at 2454deb includes the Linux executable, Debian package, Arch/Artix x86_64 package, PKGBUILD and SHA256SUMS. The Arch package was built using makepkg and checked using pacman metadata, dependency checks and a smoke test of the extracted binary. Update the version and Debian checksum in packaging/arch/PKGBUILD for future releases.

### Earlier 0.1.2 development snapshot on Artix Linux x86-64, X11

- `cargo test --workspace --locked` passed 301 tests with zero failures and zero ignored. Count only test summaries with zero filtered tests. Four subprocess reports from the file-lock test otherwise inflate the total. The DAP control test now waits for the entry stop before checking session state. It passed 20 consecutive reruns.
- Formatting, strict Clippy for all targets, individual locked checks for all nine crates and `git diff --check` passed. After rebuilding the debug core, the debug and optimized smoke tests each reported 4 themes, 79 commands and 9 language server specifications.
- Optimized `target/release/vsr-app` is 30,993,536 bytes. The local amd64 .deb is 9,839,268 bytes and requires glibc 2.43 or newer. Unpacked with GNU ar and tar, compared the executable byte for byte, and ran its version and smoke commands. This build has not been installed or published. A release GUI launch with this repository open used 132,464 KiB RSS after two seconds, including 33,268 KiB anonymous memory. This is one measurement on this machine.
- Frame captures were checked at 1360×840 and 640×420. The snapshot example ignores user input. Other operating systems and Wayland still need visual and interaction checks.

### Changes and remaining gaps

- New work starts from the actual Git HEAD. The Phase 2 comparison and older Phase 3 TODOs below are historical. See README.md for current controls and local builds. The desktop editor is still missing a compatible extension host, remote workspaces, notebooks, a three-way merge editor and arbitrary editor group layouts. A local extension manifest and theme scanner cannot execute VS Code extensions. Appearance varies with OS fonts, scaling and the window manager.
- The sidebar now includes workspace search and previewed replacements, Source Control, local extensions and live debugger controls. Long-line search previews include the first hit and retain document columns and counts. Use `git.checkout` from the palette to choose a local branch. Editor Find and Replace supports keyboard navigation and a compact layout. Use the `find` snapshot view for regression checks.
- User and workspace settings are edited separately. Settings supports filtering, reset, JSONC, and guarded writes. Ctrl+K Ctrl+S opens the user keybindings file. Saving a valid file reloads defaults plus overrides. Auto Save supports afterDelay, onFocusChange and onWindowChange with conflict checks. The default remains off. Test with an isolated XDG data and config directory.
- Signature help now uses the server's trigger and retrigger characters and respects `editor.parameterHints.enabled`. Ctrl+Shift+Space works on demand. Parameter labels use UTF-16 offsets. Document notifications are queued in order and precede the signature request. The keyboard editing path skips full-text LSP snapshots with no server or with an incremental server and a populated journal.
- Workspace monitoring initializes asynchronously. Each new root invalidates previous watcher events, cancels outdated file indexing and drops stale results. Keep the tests for switching folders, external edits and Unicode search when changing the indexing path.

- Debugging — JSONC launch profiles, manual mode, explicit F5 launch/continue, Shift+F5 stop, F9 breakpoints and F10/F11/Shift+F11 stepping. The stdio adapters lldb-dap and debugpy-adapter are supported. TCP, attach and task expansion remain out of scope. An actual debugpy 1.8.23 launch through app state exercised entry stop, stack, continue, output and exit. The isolated debug change passed 114 app and 30 protocol library tests.
- Mirrored snippet indices now share edits and undo. Independent repeated indices, Unicode and adjacent fields are covered. Complex edits, undo and redo end the snippet session. Nested placeholder defaults remain plain text.
- The snapshot example captures only the application framebuffer. Run `cargo run -p vsr-app --example workbench_snapshot -- /tmp/editor.png editor` from the repository root on a display. Other views include welcome, panel, palette, quick, search, scm, debug, settings and extensions. Optional width and height follow the view. X11 worked locally this session.
- Bundled Microsoft Codicons and Seti fonts provide the workbench and file glyphs without a network or Node runtime. See `crates/vsr-app/assets/NOTICE.md` for provenance and licenses.
- Linux packaging — `make deb` builds an optimized binary and creates `target/deb/vsrustium_<version>_<arch>.deb` with desktop entry, SVG icon and licenses. Requires Python 3.11+, GNU binutils, tar and gzip. Build on the target distribution to avoid requiring the host glibc. A debug package was unpacked and smoke-tested on Artix, reproducibility checked with different umasks. The host lacks `dpkg-deb`. The existing opt-in [BUILD] workflow now also verifies the extracted package with dpkg-deb and uploads a separate artifact.
- Linux and Windows use custom window controls and resize regions. Check dragging, maximizing and closing with dirty files on each window manager. Other platforms keep native decorations. The activity rail, title and status bars, Explorer with active file reveal, Outline, Git Timeline, Welcome, tabs, breadcrumbs and quick input are updated together. Use the snapshot example above to check layout changes at 1360×840 and 640×420.
- The status bar provides branch, indentation, language, UTF-8 BOM, end of line and cursor controls. Changing line endings is undoable and preserves Unicode selections. The terminal panel supports splits, terminal selection, maximization and restoration. Problems, Output and Debug Console have filters.
- Editor rendering uses a cached glyph minimap and an overview ruler for search, changes, cursor position and diagnostics. Above 512 KiB, syntax rendering is limited to a viewport slice, the minimap samples lines, and search, folding and bracket scans run in the background. Sampled colors can differ from full Tree-sitter results.

---

## 1. Project Snapshot

| Field | Value |
| --- | --- |
| **Project Name** | VSRustium (`v0.1.2`) |
| **Design Goal** | 1:1 Visual Studio Code fidelity in pure native Rust — faster startup, lower RAM, zero Electron / zero Node.js runtime |
| **GitHub Repository** | `https://github.com/pon4ikisdonut/VSRustium` (public, `origin` configured) |
| **Local Path** | `/home/pon4ikisdonut/agravity/VSRustium` |
| **Git State** | Branch `main` tracking `origin/main`; current release **`0.1.2`**, with Phase 3 editor/LSP/DAP integrations and CI fixes committed and pushed |
| **Codebase Size** | **28,962 lines** of Rust across 9 workspace crates (up from 22,811 in v0.1.0; see Section 4) |
| **Toolchain** | `rustc 1.100.1 (20ddd0171 2026-11-25)` / `cargo 1.100.1 (3acc79c0c 2026-11-05)` |
| **Edition / MSRV** | Rust `edition = "2021"`, `rust-version = "1.91"`, `resolver = "2"` |
| **License** | MIT (`LICENSE`, © 2026 pon4ikisdonut) |
| **Safety Policy** | `[workspace.lints.rust] unsafe_code = "forbid"` + `[lints] workspace = true` in all 9 crates; **`SAFETY_AUDIT_HITS=0`** (0 `unsafe`, 0 `.unwrap()`, 0 `panic!`/`todo!`/`unimplemented!`) in production `src/` (`#46`) |
| **Host Environment** | Linux (8 cores, ~27G free on `/` as of 2026-12-27; shared workspace `target/`), `DISPLAY=:0.0`, `WAYLAND_DISPLAY` unset |
| **Built Artifacts** | `target/debug/vsr-app` (**159M**, built 2026-12-27 06:32); `Cargo.lock` (**126K**, updated for Phase 2 grammars); `--release` binary not yet built locally (built in CI) |

### Core Stack (`Cargo.toml` & Crate Pins)

- **GUI / Shell:** `eframe 0.31`, `egui 0.31`, `rfd 0.15` (native file/folder dialogs), `arboard 3` (clipboard)
- **Editor Buffer & Search:** `ropey 1.6`, `regex 1`
- **Syntax Highlighting:** `tree-sitter 0.25` with **13 compiled grammars**: `tree-sitter-rust 0.24`, `tree-sitter-javascript 0.25`, `tree-sitter-typescript 0.23` (TS+TSX), `tree-sitter-json 0.24` (JSON+JSONC), `tree-sitter-python 0.25`, `tree-sitter-html 0.23`, `tree-sitter-css 0.25`, `tree-sitter-toml-ng 0.7`, `tree-sitter-go 0.25`, `tree-sitter-c 0.24`, `tree-sitter-cpp 0.23.4`, `tree-sitter-bash 0.25.1`, `tree-sitter-yaml 0.7.2` (lexical fallback for Markdown, SQL, PlainText)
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

*(Companion public skills repo created in `#61`: `https://github.com/pon4ikisdonut/antigravity-dev-skills` @ `434728c`, containing 42 dev/Rust/testing/security/web/GitHub/MCP skills copied from `~/.gemini/config/skills/`.)*

*(Plus `swarm_monitor` builtin skill used by `@monitor` in `#8`.)*

---

## 3. Swarm Team & Ownership Table

| Member | Owned Paths / Crates | Role | State | Last Relevant Seq |
| --- | --- | --- | --- | --- |
| `coordinator` | Swarm orchestration & review | Orchestrator | Active | `#20` |
| `core-config` | `crates/vsr-core/`, `crates/vsr-config/` | Core domain & config/themes | **Phase 2 ready** (`#43`, 6+14 tests) | `#43` |
| `devops-ci` | Root `Cargo.toml`, `rustfmt.toml`, `clippy.toml`, `.gitignore`, `LICENSE`, `Makefile`, `.github/workflows/ci.yml`, `README.md`; **only git commit/push owner** | Workspace Root & DevOps | Pushed Phase 2 **`d567f36`** (`#50`) | `#50` |
| `editor-syntax` | `crates/vsr-editor/`, `crates/vsr-syntax/` | Rope editor & Tree-sitter syntax | **Phase 2 verified** (`#44`, `#46`) | `#46` |
| `handoff` | `HANDOFF.md` (exclusive) | Progress Scribe & Handoff Keeper | Active | `#50` (this update) |
| `monitor` | Stall detection only | Swarm stall monitor | Waiting | `#15` |
| `terminal-lsp` | `crates/vsr-terminal/`, `crates/vsr-lsp/` | PTY terminal, LSP/DAP & `.vsix` manifest | **Phase 2 verified** (`#42`, `#46`) | `#46` |
| `ui-app` | `crates/vsr-app/` | Native `eframe`/`egui` desktop IDE | **Phase 2 verified** (`#45`, `#46`) | `#46` |
| `verifier` | Read-only auditor across workspace | Verification & QA | **`[verified]` Phase 2** (`#46`) | `#46` |
| `workspace-git` | `crates/vsr-workspace/`, `crates/vsr-git/` | File tree/search/lock/watch & Git CLI | **Phase 2 verified** (`#41`, `#46`) | `#46` |

---

## 4. Crate-by-Crate Status & Public API Summary

All 9 crates inherit `[lints] workspace = true` (`unsafe_code = "forbid"`), pass `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, standalone `cargo check -p <crate> --locked`, and `cargo test --workspace` (**104 passed, 0 failed, 0 ignored**, up from 80 in v0.1.0) with **`SAFETY_AUDIT_HITS=0`** in `src/` (`#46`).

| Crate | Lines (`.rs`) | Tests (Phase 2) | Status Evidence | Modules |
| --- | ---: | ---: | --- | --- |
| `vsr-core` | 1,194 | 6 | `#43`, `#46` | `primitives`, `language`, `diagnostic`, `command`, `error`, `paths`, `event` |
| `vsr-config` | 3,320 | 14 (+5) | `#43`, `#46` | `jsonc`, `context`, `settings`, `theme`, `keybindings`, `snippets` |
| `vsr-editor` | 4,740 | 20 (+4) | `#44`, `#46` | `utf8_decoder`, `buffer`, `history`, `cursor`, `brackets`, `find`, `folding`, `document`, `error` |
| `vsr-syntax` | 1,623 | 8 (+1) | `#44`, `#46` | `token`, `resolver`, `queries`, `lexer`, `highlighter`, `error` |
| `vsr-workspace` | 2,420 | 12 (10 + 2 cross-proc lock, +4) | `#41`, `#46` | `glob`, `lock`, `snapshot`, `tree`, `search`, `watcher`, `recent`, `error` |
| `vsr-git` | 1,764 | 8 (+2) | `#41`, `#46` | `types`, `parse`, `service`, `error` |
| `vsr-terminal` | 1,496 | 12 (6 unit + 6 PTY, +5) | `#42`, `#46` | `color`, `keys`, `session`, `manager`, `error` |
| `vsr-lsp` | 3,471 | 16 (12 unit + 4 integ., +1) | `#42`, `#46` | `codec`, `client`, `types`, `servers`, `dap`, `extensions`, `error` |
| `vsr-app` | 8,934 | 8 (+2) | `#45`, `#46` | `main`, `lib`, `app`, `state`, `actions`, `lsp_host`, `theme`, `fonts`, `log_buffer`, `ui/{activity_bar,code_editor,editor_area,icons,overlays,panel,settings_view,sidebar,status_bar,title_bar}` |
| **Total** | **28,962** | **104** | **`#46` green** | — |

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
  - **Lock call (MSRV 1.91):** `fs2::FileExt::unlock(&file)` remains the explicit form; at MSRV 1.91 the inherent `file.unlock()` (stable since Rust 1.89) is also in scope, but keep the explicit `fs2::FileExt` call for clarity.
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
| **Explorer** | `Done (v0.2)` | Lazy dirs-first tree, chevrons, language badges, Git status letters + **propagated parent-dir badges** (`propagate_git_status_dirs`), `files.exclude` globs, New File/Folder, Rename, Delete modal, Refresh, Collapse All (`#41`, `#45`). | Drag-and-drop move/copy; inline rename UX; cut/copy/paste & duplicate files; OS Trash/Recycle Bin integration; `.gitignore` dimming; reveal-in-OS-file-manager; multi-root workspaces; Open Editors / Outline / Timeline sections; multi-select. |
| **Search** | `Partial (Phase 2)` | Parallel `ignore`+`rayon` search, literal/case/whole-word/regex (`Aa`, `ab`, `.*`), include/exclude globs, grouped results, click-to-jump; **library API ready** for `search_workspace_replace_preview` / `apply_workspace_replacements` (`#41`, `#46`). | **Wire Replace-in-Files UI** in `vsr-app`; context lines (`-C`); streaming/incremental emission; line-streaming/mmap; search history; dismiss result rows; open results in editor tab. |
| **Source Control (Git)** | `Done (v0.2)` | Async `git` CLI: branch switcher dropdown (`checkout_branch`), ahead/behind, stage/unstage/stage-all/unstage-all/discard, commit + **Amend toggle**, **Fetch/Pull/Push/Stash/Pop toolbar**, **side-by-side & inline diff toggle** (`show_file_at_ref`), **inline Git Blame** on active line, gutter markers, log/branches APIs (`#41`, `#45`). | **3-way merge conflict editor**; stage/revert individual hunks or lines; create/delete branch UI; interactive rebase; visual commit graph. |
| **Run & Debug / DAP** | `Partial (Foundation)` | `vsr-lsp::DapSession` (+ `scopes`/`variables`/`evaluate`) + auto-discovered adapters (`codelldb`/`lldb-dap`/`debugpy`/`dlv`) with clickable selector in sidebar (`#42`, `#45`, `#46`). | **Wire live `DapSession` launch/stepping & Debug Console REPL** in `vsr-app`; `launch.json` parsing/editor; live Variables, Scopes, Watch, Call Stack, Exception/conditional/logpoint breakpoints. |
| **Extensions / `.vsix`** | `Partial (Phase 2)` | `package.json` `contributes` manifest parser, read-only `~/.vscode/extensions` metadata scanner, sidebar filter/preview, **external extension theme loading in Theme Picker** (`#13`, `#45`). | `.vsix` zip unpack/installer & Open VSX marketplace client; activating contributed grammars/snippets/commands/keybindings; **no JS/Node Extension Host** (or WASM sandboxed API). |
| **Tabs / Split / Breadcrumbs** | `Done (v0.2)` | Tab bar (language badge, dirty dot/close, middle-click close, **drag-to-reorder**, **tab context menu**: Close/Others/Saved/All/Copy Path/Relative Path), **unsaved close/quit confirmation dialogs**, 2-pane split editor toggle (`Ctrl+\`), breadcrumbs (`#45`). | Tear-off to new window; arbitrary nested grid splits; pinned/preview tabs; clickable breadcrumb symbol/folder pickers. |
| **Code Editor Core** | `Done (v0.2)` | Virtual-viewport `ropey` editor, **Tree-sitter 0.25 (13 grammars incl. C++/Bash/YAML)** + lexical fallback (`Markdown`/`Sql`/`PlainText`), **incremental `InputEdit` reparsing**, **soft word wrap**, **true code folding collapse + clickable `...` pill**, **in-text rainbow bracket coloring**, **draggable H/V scrollbars**, inline Git blame, gutter, active line, selection, indent guides, whitespace dots, multi-cursor + disjoint `move_lines_up/down`, `delete_lines`/`select_line`/`insert_line_above/below`/`join_lines`/`transform_case`/`toggle_block_comment`, squigglies + hover tooltip, minimap, Find/Replace (`Ctrl+F`/`Ctrl+H`), clipboard, Undo/Redo, comment toggle (`#44`, `#45`). | Scrollbar overview ruler; `preserveCase` replace; embedded language injections; UTF-16/Latin-1 encodings; sticky scroll; ghost text/inlay hints/CodeLens; IME/dead-key & HarfBuzz ligature shaping; interactive `editor.action.rename` (`F2`) & `code_action` (`Ctrl+.`). |
| **Terminal (PTY / 256-color)** | `Done (v0.2)` | Real `portable-pty` + `vt100` multi-tab terminal, 256-color/RGB cells, cursor, **`encode_key_event`** (app cursor mode, F1–F12, Ctrl/Alt), **`wrap_paste`** (bracketed paste), **mouse-wheel scrollback + badge**, **drag text selection & `Ctrl+Shift+C`/`V` copy/paste**, auto-resize, `+`/kill tabs (`#42`, `#45`). | **OSC 8 hyperlinks**, URL/file:line click, mouse reporting (`?1000`/`?1006`), OSC 7 cwd tracking, OSC title sync, bell/IME UI, split terminal panes, terminal find bar, shell profile picker. |
| **Problems / Output / Debug Console** | `Partial (Phase 2)` | `PROBLEMS` (**fed by live LSP diagnostics**, grouped by file, click-to-jump), `OUTPUT` (ring-buffered `tracing` layer), `DEBUG CONSOLE` tab (`#45`). | Problems filter/severity toggles & quick-fix lightbulb actions; Output channel selector dropdown; interactive Debug Console REPL wired to live `DapSession`; Tasks runner panel. |
| **Status Bar** | `Done (v0.2)` | 22px theme-colored bar: Git branch/ahead/behind, live diagnostics count (clickable → Problems), LSP status, `Ln/Col`, indent, encoding, EOL, language, theme badge (`#17`, `#45`). | Interactive pickers on click (encoding/EOL/language/indent/branch); active selection count; background task spinner; notifications drawer. |
| **Command Palette / Quick Open / Go-To-Line** | `Done (v0.2)` | `Ctrl+Shift+P`/`F1` Command Palette (**70 commands** + hints), `Ctrl+P` Quick Open (workspace fuzzy file finder), `Ctrl+G` Go To Line (`#43`, `#45`, `#46`). | Fuzzy match character highlighting; Quick Open prefixes (`@`/`#`/`:`/`>`/`edt `); recent ranking; runtime extension command registration. |
| **Settings / JSONC / Themes / Keybindings / Snippets** | `Partial (Phase 2)` | JSONC parser, `SettingsPatch` (`double_option`), **`.vscode/settings.json` merging** (`load_merged_settings`), **save hooks** (`trimTrailingWhitespace`, `insertFinalNewline`, `formatOnSave`), 4 built-in themes + **external extension themes**, `TokenStyle` (`bold`/`italic`/`underline`), **`ContextKeys`+`eval_when` & `expand_snippet` library APIs** (`#43`, `#45`, `#46`). | **Wire `eval_when`/`ContextKeys`** into `app.rs`/`code_editor.rs` key dispatch; **wire `expand_snippet` / `load_snippets`** Tab expansion; **wire `check_external_modification`** conflict-reload banner; per-language `[rust]` override UI; `semanticTokenColors` & theme `include`; Icon Themes; live settings schema validation. |
| **LSP (Language Server Protocol)** | `Done (v0.2)` | **Live interactive LSP host in `vsr-app`** (`src/lsp_host.rs`): auto-spawn per language/root, clean shutdown, `didOpen`/`didChange`/`didSave`/`didClose`, **live diagnostics** → squigglies/Problems/Status Bar, **`Ctrl+Space` completion popup**, **hover popover**, **`F12` Go to Definition**, **`Shift+Alt+F` Format Document**; full Phase 2 `vsr-lsp` API (`did_change_incremental`, `signature_help`, `references`, `rename`, `code_action`, `document_symbol`) (`#42`, `#45`). | Wire `signature_help`, `references`, `rename` (`F2`), `code_action` (`Ctrl+.`), `document_symbol` (`Ctrl+Shift+O`), `did_change_incremental` in `lsp_host.rs`; semantic tokens overlay; end-to-end live `rust-analyzer` GUI verification. |
| **CI / Cross-Platform / Packaging** | `Partial (Foundation)` | Linux `ubuntu-latest` GitHub Actions CI (`fmt`, `clippy`, `test`, per-crate `--locked`, smoke test, release build) + `Makefile` (`#10`, `#18`, `#26`). | macOS & Windows CI matrix; `cargo-deny` & explicit MSRV `1.91` CI check; local `--release` size/startup measurement; `.deb`/AppImage/desktop entry/icon packaging (`#26`). |
| **Testing / Notebooks / Remote / Multi-window** | `Not Yet Implemented` | — | Testing Explorer UI, Jupyter `.ipynb` notebooks, Remote SSH/Containers/WSL, Profiles & Settings Sync, multi-window detach, Workspace Trust prompts. |

---

## 6. Verification Log

Latest full workspace verification — **Phase 2** (`@verifier`, `#46`; v0.1.0 baseline was `#18` with 80/80 tests):

| Check | Exact Command | Result (Phase 2) | Evidence |
| --- | --- | --- | --- |
| Format | `cargo fmt --all -- --check` | **PASS** (exit 0) | `#46` |
| Clippy (full) | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** (exit 0, **0 warnings** incl. 0 Cargo manifest warnings) | `#46` |
| Tests | `cargo test --workspace` | **PASS — 104 passed, 0 failed, 0 ignored** (up from 80; 0 doc-tests): `vsr-core` 6, `vsr-config` 14 (+5), `vsr-editor` 20 (+4), `vsr-syntax` 8 (+1), `vsr-workspace` 12 (10 + 2 cross-proc lock, +4), `vsr-git` 8 (+2), `vsr-terminal` 12 (6 unit + 6 PTY, +5), `vsr-lsp` 16 (12 unit + 4 integ., +1), `vsr-app` 8 (+2) | `#46` |
| Feature unification guard | `cargo check -p <crate> --locked` (all 9 crates individually) | **PASS** for all 9 crates | `#46` |
| Safety / panic audit | Audit `crates/*/src/` excl. `#[cfg(test)]` | **PASS** — `SAFETY_AUDIT_HITS=0` (0 `unsafe`, 0 `.unwrap(`, 0 `.unwrap_unchecked(`, 0 `todo!`, 0 `unimplemented!`, 0 `panic!`) | `#46` |
| CLI `--version` | `target/debug/vsr-app --version` | **PASS** (exit 0, **1.9ms**) → `VSRustium 0.1.0` | `#46` |
| CLI `--smoke-test` | `target/debug/vsr-app --smoke-test` | **PASS** (exit 0, **32.3ms**) → `OK (themes=4, commands=70, lsp_specs=9, extensions=0)` | `#46` |
| GUI launch sanity | `DISPLAY=:0.0 timeout --signal=TERM 5s ./target/debug/vsr-app /home/pon4ikisdonut/agravity/VSRustium` | **PASS** (exit 124 after clean 5s run, empty stdout/stderr, no lingering processes) | `#46` |
| CI & Makefile audit | Review `.github/workflows/ci.yml`, `Makefile`, `README.md` | **PASS** (`Cargo.lock` 126K updated on disk for Phase 2 `--locked` CI) | `#18`, `#46` |

### Open / Remaining Lib→UI Wiring Gaps & Unverified Items (`#46`)
- **Implemented & tested in libraries, not yet wired in `vsr-app`:**
  - `vsr-config`: `eval_when` / `ContextKeys` keybinding context matching & `expand_snippet` / `load_snippets` Tab expansion (keybindings still matched directly in `app.rs`/`code_editor.rs`).
  - `vsr-lsp`: live `DapSession` launch & Debug Console REPL (adapters are discovered & selectable in UI; `DapSession` isn't spawned yet).
  - `vsr-workspace`: `search_workspace_replace_preview` / `apply_workspace_replacements` UI & `check_external_modification` conflict-reload banner.
- **Not yet verified locally:** `--release` binary size & startup latency (configured in CI), Wayland (`WAYLAND_DISPLAY` unset), macOS/Windows builds, live interactive GUI visual inspection, and live end-to-end `rust-analyzer`/DAP sessions inside the GUI.
- **Git status:** Phase 2 pushed as **`d567f36`** (`#50`, parent `1657dde`) on `origin/main`. (This `HANDOFF.md` SHA stamp is local until the next docs/Phase 3 commit.)

---

## 7. Decisions Log

| Decision | Choice Made | Rationale |
| --- | --- | --- |
| **GUI Framework** | `eframe` / `egui` `0.31` | Pure Rust, GPU-accelerated, fast incremental builds, zero Electron/JS/WebView bloat, clean cross-platform story. |
| **Repository & Naming** | Public GitHub repo `pon4ikisdonut/VSRustium`, crates prefixed `vsr-*`, binary `vsr-app` | Clean MIT-licensed standalone workspace with modular crate boundaries (`#1`, `#9`). |
| **Git Backend** | Native async `git` CLI (`tokio::process::Command`, explicit args + `--`, `GIT_TERMINAL_PROMPT=0`, `--porcelain=v2 -b -z -uall`) | Avoids heavy `libgit2`/`openssl-sys` build pain on Linux; honors user's SSH/GPG/git config with zero shell injection (`#4`, `#14`). |
| **Settings Partial Updates** | `serde_with::rust::double_option` (`Option<Option<T>>`) + JSONC stripper + lossless `extra` map | Preserves omitted vs explicit `null` vs supplied semantics and round-trips unknown VS Code keys cleanly (`#2`, `#12`). |
| **LSP/DAP Framing & Lifecycle** | Custom cancellation-safe `LspFrameReader`/`LspFrameWriter` + explicit `ChildStdin` drop + preserved `Child` for timeout kill/reap + `.instrument(...)` spans | Guarantees `select!`/timeout cancellations never corrupt JSON-RPC streams and prevents zombie/hung language servers (`#5`, `#13`). |
| **File Locking for Atomic Save** | `fs2::FileExt` exclusive lock on deterministic FNV-1a sidecar lock file in temp dir | Keeps lock inode stable across atomic temp-file rename and remains MSRV 1.91 compatible (`#4`, `#14`). |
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

### Phase 2 Active Workstreams (Dispatched `#36`–`#40` on `1657dde`)

| Owner | Brief | Key Deliverables In Progress | Status |
| --- | --- | --- | --- |
| `core-config` | `#36` | `vsr-core` (6/6 tests): +22 new VS Code `CommandId`s (editor actions, gotoSymbol, closeOther/Saved, git fetch/pull/push/stash/checkout). `vsr-config` (14/14 tests): `ContextKeys` + `eval_when`; `save_keybindings`, `-command` unbinding negation, `match_chords_with_context`/`has_prefix_with_context`, new default bindings; `load_merged_settings`, `Settings::merge_from_file`, `language_override_map`/`patch`, `for_language`; `expand_snippet` (`$0`/`$1`/`${1:default}`/`$TM_*`/`$CLIPBOARD`, ordered `1,2,...,0`); `TokenStyle`/`parse_font_style`/`TokenStyles` (comments italic by default). Zero `unsafe`/`.unwrap()`, 0 warnings. | **Done (`#43`)** |
| `editor-syntax` | `#37` | `vsr-editor` (20/20 tests): `delete_lines`, `select_line`, `insert_line_above`/`below`, `join_lines`, `transform_case` (`Upper`/`Lower`/`Title`), `toggle_block_comment`, disjoint multi-cursor `move_lines_up`/`down`; rope-streaming bracket matching & colorization (512k-char lookahead cap); `PendingSyntaxEdit` (`Position.character` = UTF-8 byte col) + `take_pending_syntax_edits()` + `UndoHistory::undo_with_edits`/`redo_with_edits`; `apply_save_whitespace_rules`. `vsr-syntax` (8/8 tests): `SyntaxEdit` + `reparse_with_edits`; **+3 Tree-sitter 0.25 grammars** (`tree-sitter-cpp 0.23.4`, `tree-sitter-bash 0.25.1`, `tree-sitter-yaml 0.7.2` — lexical fallback now only `Markdown`/`Sql`/`PlainText`); resolver fix passing `mat.pattern_index` so `@property` overrides `@string` on exact same span (keeping `Comment` protected). Zero `unsafe`/`.unwrap()`, 0 warnings. | **Done (`#44`)** |
| `workspace-git` | `#38` | `vsr-git` (8/8 tests): `show_file_at_ref`, `checkout_branch`/`create_branch`/`delete_branch`, `amend_commit`, `stash_push`/`stash_pop`, `fetch`/`pull`/`push`, `blame` + `parse_blame_porcelain`. `vsr-workspace` (12/12 tests): `propagate_git_status_dirs` (`!`>`M`>`D`>`A`>`R`/`C`/`T`>`U`), `FileSnapshot` (FNV-1a ≤16 MiB) + `check_external_modification`, `should_ignore_watch_path` (`.git/objects`/`index.lock`/`logs`/`target/`/`node_modules/`), `search_workspace_replace_preview` / `apply_workspace_replacements` (`read_modify_write_if_some_locked`). Zero `unsafe`/`.unwrap()`, 0 warnings. | **Done (`#41`)** |
| `terminal-lsp` | `#39` | `vsr-lsp` (16/16 tests): `TextDocumentSyncKind` + `did_change_incremental`, `extract_hover_text`, `core_diagnostic_to_lsp_json`, `parse_lsp_text_edit(s)`, `formatting`, `signature_help`, `references`, `rename`, `code_action`, `document_symbol`, DAP `scopes`/`variables`/`evaluate` + `discover_debug_adapters()` (`codelldb`/`lldb-dap`/`debugpy`/`dlv`). `vsr-terminal` (12/12 tests): `TerminalKey` + `TerminalKeyMods` + `encode_key_event`, `wrap_paste` (strips embedded `\x1b[201~`), `bracketed_paste()`/`application_cursor()`/`bell_count()`. Zero `unsafe`/`.unwrap()`, 0 warnings. | **Done (`#42`)** |
| `ui-app` | `#40` | **8/8 tests**, `--smoke-test` → `OK (themes=4, commands=70, lsp_specs=9, extensions=0)`. Added `src/lsp_host.rs` (auto-spawn per language/root, `didOpen`/`didChange`/`didSave`/`didClose`, live diagnostics, `Ctrl+Space` completion popup, hover popover, `F12`, `Shift+Alt+F`), soft wrap, true code folding collapse + `...` pill, rainbow bracket coloring, draggable H/V scrollbars, incremental `reparse_with_edits`, inline Git blame, unsaved close/quit dialogs, tab context menu + drag reorder, side-by-side Git diff toggle, `.vscode/settings.json` merge, save whitespace/formatOnSave hooks, external extension theme loading, new editing commands/shortcuts, terminal `encode_key_event`/`wrap_paste`/wheel/selection/copy-paste, Git branch switcher/amend/fetch/pull/push/stash/pop + Explorer dir badges, DAP adapter selector. Zero `unsafe`/`.unwrap()`, 0 warnings. | **Done (`#45`)** |

### `@vscode-scout` Exact Dark Modern 1:1 Layout & Theme Deltas (`#62`)

- **Already matching VS Code:** Activity Bar `48px` (`activity_bar.rs:12`), Tab Bar `35px` (`editor_area.rs:72`), Status Bar `22px` (`status_bar.rs:28`), Explorer row `22px` (`sidebar.rs:152`); core Dark Modern colors (`#1F1F1F`, `#181818`, `#2B2B2B`, `#0078D4`, `#9D9D9D`, `#6E7681`, `#2A2D2E`, `#9E6A03`, `#F85149`).
- **Pixel deltas to close:**
  - Title Bar: `34px` (`title_bar.rs:20`) → **`35px`**
  - Sidebar Header / Panel Header: `26px` (`sidebar.rs:96`) / auto (`panel.rs`) → **`35px`**; Panel active underline `1.5px` (`panel.rs:65`) → **`1px`**
  - Tabs: `clamp(110, 240)` (`editor_area.rs:98`) → allow `fit` (~`80px`) or `shrink`; active top border `2px` (`editor_area.rs:130`) → **`1px`** (optional `compact` `22px` density)
  - Breadcrumbs: pin explicit **`22px`** height (`editor_area.rs:322`) + clickable path/symbol dropdowns
  - Quick Open / Command Palette: `560px` (`overlays.rs:98,160`) → **`600px`** wide
  - Minimap: fixed `88px` (`code_editor.rs:21`) → derive from `editor.minimap.maxColumn` (default `120`) × `scale` (`1|2|3`)
  - Activity Bar glyphs: `24×24px` codicons in `48×48px` slot, `2px` left active accent bar
- **Missing Dark Modern theme mappings (`vsr-config/src/theme.rs:819-862, 992-1047`):** `commandCenter.{background,border,foreground}`, `sideBarSectionHeader.background`, `tab.{activeBorder,lastPinnedBorder}`, `panelTitle.{activeForeground,inactiveForeground,activeBorder}`, `editorHint.foreground`, `editorBracketHighlight.foreground{1,2,3}`, `scrollbarSlider.{background,hoverBackground}`, `editorWidget.{background,border}`, plus **`"include"` chaining** (`dark_modern.json` inherits `dark_plus.json`) and **`semanticTokenColors`**.
- **Top missing modern VS Code UX:** Quick Open prefixes (`>`, `@`/`@:`, `#`, `:line[:col]`, `edt `, `ext `), Sticky Scroll, Peek Definition (`Alt+F12`), Scrollbar Overview Ruler, Ghost Text / Inlay Hints / CodeLens, Zen Mode (`Ctrl+K Z`), `F2` Rename, `Ctrl+.` Code Actions lightbulb, `Ctrl+Shift+O` Document Symbols, `Shift+F12` References, Signature Help, Tasks Runner, drag-and-drop Explorer/tabs, pinned/preview tabs.

### Phase 3 working tree update (2026-12-27)

- Implemented, reviewed, committed and pushed. Multiple focused subagents implemented and reviewed the changes; final independent review reported no Critical or Important blockers.
- **Keybindings and snippets:** context-aware `keybindings.json` dispatch with chord/context handling and terminal-focus regressions fixed; snippet loading, scoped expansion, type-then-Tab navigation and offset reconciliation are wired into the editor.
- **Replace and file safety:** Replace in Files preview/apply UI, expected-only checked replacements, per-operation cancellation reporting, snapshot conflict detection, clean-buffer reload and explicit overwrite-anyway flow are implemented. External non-cooperating writers can still race the final rename.
- **LSP/DAP:** ordered full/incremental `didChange` with an exact UTF-16 journal and full-sync fallback; signature help, references, rename, code actions and document symbols have backend/state/UI pickers with stale-request and workspace-edit validation. DAP controls, conditional breakpoint library support, live host, Debug Console REPL, variables/stack UI and real focus handling are wired.
- **Dark Modern/config:** remaining pixel/layout deltas, typed color mappings, minimap settings/UI/width, theme `include` chaining and deterministic `semanticTokenColors` parsing/conservative rendering are implemented.
- **CI:** Linux, macOS, Windows and MSRV `1.91` jobs are green on GitHub Actions. Windows fixes include canonical path/URI handling, deterministic Git line endings, Unix-only PTY integration tests, and Windows lock-contention error mapping. Pushes to `main` with `[BUILD]` in the commit message run the release job: patch version bump, release build/smoke test, artifact upload, and a `[skip ci]` version commit pushed back to `main` (see `README.md`). The `0.1.2` release flow and artifact upload were verified.
- **Verification:** `cargo fmt --all -- --check` passed; `cargo clippy --workspace --all-targets --locked -- -D warnings` passed; `cargo test --workspace --locked` passed with zero failures. Debug and release `--version`/`--smoke-test` passed (`OK (themes=4, commands=70, lsp_specs=9, extensions=0)`). Local release build completed in about 1m12s; `target/release/vsr-app` is 29 MiB, with approximately 2.3ms `--version` and 29.2ms `--smoke-test` startup timings on this host.
- **Remaining limitations:** GUI visual inspection is blocked by the environment's glutin/X11 configuration error; full LSP semantic-token modifiers/fontStyle/server semantic tokens, command-only code-action execution, automatic signature-help triggering, DAP `launch.json` and F5/F10/F11 keybindings, mirrored snippet tabstops, packaging/cargo-deny and cross-platform CI execution remain follow-ups.

### Ordered Phase 3 Priorities (Top Remaining Lib→UI Gaps & Polish)

1. ~~**Commit & Push v0.1.0 Baseline**~~ — **DONE (`1657dde`, `#34`)**.
2. ~~**Phase 2: 1:1 VS Code Parity Across All 9 Crates**~~ — **DONE & PUSHED (`d567f36`, `#50`: 104/104 tests, 0 warnings, 0 `unsafe`/`.unwrap()`)**.
3. **Wire Remaining Ready Library APIs into `vsr-app`:**
   - `vsr-config::eval_when` + `ContextKeys` for context-aware `keybindings.json` dispatch in `app.rs`/`code_editor.rs`.
   - `vsr-config::load_snippets_dir` + `expand_snippet` for Tab snippet expansion & tabstop cycling.
   - `vsr-workspace::search_workspace_replace_preview` / `apply_workspace_replacements` UI in Search sidebar.
   - `vsr-workspace::check_external_modification` conflict-reload banner for open dirty/clean buffers.
   - `vsr-lsp::DapSession` live launch/stepping + `scopes`/`variables`/`evaluate` Debug Console REPL.
   - Extra Phase 2 `vsr-lsp` RPCs in `lsp_host.rs`: `did_change_incremental`, `signature_help`, `references`, `rename` (`F2`), `code_action` (`Ctrl+.`), `document_symbol` (`Ctrl+Shift+O`).
4. **Release Benchmarks & Cross-Platform:**
   - Measure local `--release` binary size & cold-start latency (`cargo build --release -p vsr-app`).
   - Verify live `rust-analyzer` + interactive GUI rendering on X11 (and Wayland when available).
   - Add macOS/Windows CI matrix, MSRV `1.91` job, `cargo-deny`, and packaging (`.deb`/AppImage/desktop icon).
5. **Deep 1:1 Polish (Phase 4+):**
   - 3-way Git merge conflict editor, hunk-level stage/revert, branch create/delete UI.
   - Terminal OSC 8 hyperlinks, URL click, mouse reporting, OSC 7 cwd tracking, split panes.
   - `.vsix` archive installer, Open VSX client, Icon Themes, HarfBuzz/IME shaping, sticky scroll, multi-window detach.
