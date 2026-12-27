# VSRustium engineering handoff

Updated **2026-12-27**. Repository [pon4ikisdonut/VSRustium](https://github.com/pon4ikisdonut/VSRustium). Work on the `dev` branch and track `origin/dev`. Read [TODO.md](TODO.md) for acceptance criteria, [README.md](README.md) for end-user controls and [CHANGELOG.md](CHANGELOG.md) for release history.

Use an absolute `VSRUSTIUM_USER_DATA_DIR` for isolated GUI and test runs on every platform. This cycle started from [8cc3c02](https://github.com/pon4ikisdonut/VSRustium/commit/8cc3c02) on `main`. The current development branch is `dev`. Check for concurrent upstream changes before integrating.

## Start here

**Next update task — maintainer key enrollment.** U1 checks GitHub Releases via system curl. **View Release** is the last action. U2 has offline auditing, signing and verification tools, including a Rust verifier with an intentionally empty trust anchor. Read [update signing](docs/update-signing.md) before planning any enrollment. U3–U5 still need download, authenticated staging, installation, restart and rollback tests. Open VSX uses its own explicitly requested checks.

The product is a native Rust workbench inspired by VS Code, designed for responsive daily editing with low resource usage. Prioritize working behavior, close visual correspondence, accessibility and data safety. Keep AI chat, Copilot, agents, AI completion and related UI out of the application. Normal language tools, debugging and snippets remain in scope. Parallel development agents are welcome.

| Baseline | Verified state |
| --- | --- |
| Latest stable release | [v0.2.1](https://github.com/pon4ikisdonut/VSRustium/releases/tag/v0.2.1) at [e1f8f74](https://github.com/pon4ikisdonut/VSRustium/commit/e1f8f74241f4430654b07fef6bf12660b05f2c86) on dev. All eight public files matched the SHA-256 digests of the reviewed tag artifacts. No maintainer signature or automatic installation. |
| Withheld tag | Keep [v0.2.0](https://github.com/pon4ikisdonut/VSRustium/tree/v0.2.0) at 718b766 for history only. A post-tag regression test caught an unreviewed cross-line replacement. No release was published for that tag. Version 0.2.1 limits replacements to the previewed rows and rechecks the file under the write lock. |
| Release coverage | 0.2.1 covers 67.5% of the [20 non-AI workflows](docs/PARITY.md), up 15 percentage points from 0.1.6. Seven are usable for everyday work and thirteen remain partial. Profiles and manual file sync are two of the partial workflows. |
| Workbench | [73a105b](https://github.com/pon4ikisdonut/VSRustium/commit/73a105b) uses exact replacement previews. [34ba449](https://github.com/pon4ikisdonut/VSRustium/commit/34ba449) routes keyboard and pointer input to the selected pane and projected row. [4b79207](https://github.com/pon4ikisdonut/VSRustium/commit/4b79207) prompts for untitled files on Save All. |
| CI | The [release commit](https://github.com/pon4ikisdonut/VSRustium/actions/runs/52178310614) and [annotated tag](https://github.com/pon4ikisdonut/VSRustium/actions/runs/52180616590) each passed all ten checks. Windows x64 MSVC and Linux x86_64 artifacts are built from the same revision. macOS runs source tests only. |
| Local verification | Version 0.2.1 passed 568 tests on Windows GNU and 578 on Debian 12 under WSL2 with optional providers. Smoke checks found 10 themes, 9 language server specs, 105 Windows commands and 106 Linux commands in clean profiles. X11 checks covered two profiles, grouped editing, rapid input around Save and Quit, Quick Open and stale multi-root replacements. |
| Environments | Windows x64 GNU, Debian 12 under WSL2 with Xvfb, Docker and FUSE. Visual comparison against VS Code 1.144.1 on Windows included title and tab height, breadcrumb spacing, the active line and editor density. Checked the new profile dialog at 1360×840 and 640×420, including 125% at the narrow size. |
| Package checks | Clean installs and AppImage smoke checks passed on Debian 12, Ubuntu 24.04, Arch and Artix. The 0.1.6 → 0.2.1 → 0.1.6 → 0.2.1 cycle preserved settings in separate portable Windows directories and in disposable Ubuntu 26.04, Arch and Artix installations. Ubuntu also recovered and saved a draft on the first upgrade. These were manual operations. |
| Open validation gaps | Native Wayland and macOS visual review, signed updates, automatic install and rollback, lossy network reconnects and full extension compatibility. A working Xvfb session does not test every compositor. |

The old Phase 2/3 ownership lists, stale task numbers and old test counts have been retired. The [complete historical handoff](https://github.com/pon4ikisdonut/VSRustium/blob/425a6e563267d2bf02c9207663e77bd6caf411e6/HANDOFF.md) remains available for archaeology. There are no standing agent assignments from that snapshot.

Workspace replacement uses a single line-based preview across all roots. Keep the snapshots from the same reads, the global line and memory limits and the under-lock check at apply. Verify mixed line endings, zero-width matches, captures and a changed second root when modifying this code.

Global shortcuts run before editor widgets. The raw input queue separates preceding edits from a later command or pointer click and defers a native close until the queue drains. Keep the desktop test that suspends only its own editor while typing into two groups. It reproduced a misplaced edit and a stale save that intermittent, normally paced runs missed.

Quick Open needs a layout pass for its text field before the query arrives. Test Ctrl+P, the entire filename, Enter and the first character together. The saved text and checkpoint must belong to the selected file even when all four arrive before the next frame.

The Search sidebar uses workspace names for display only. Duplicate names have an ordinal. Keep the original absolute paths as click and replacement targets. Preview offsets are cached by generation and change index. A Unicode edit beyond the first screen and a stale second folder are important regression cases.

## Development after 0.2.1

Use the Git SHA to distinguish a development package from the stable 0.2.1 files. Check the [dev workflow](https://github.com/pon4ikisdonut/VSRustium/actions/workflows/ci.yml?query=branch%3Adev) for the current build. Do not redistribute an artifact as a stable release. GitHub sometimes cancels macOS arm64 jobs before assigning a runner. Check the job annotations and retry a capacity failure separately from a compilation or test failure.

Manual Linux desktop checks reproduced two identical filenames in separate roots. Rename kept the dirty buffer, Save wrote the new path, Undo restored the original UTF-8 BOM and CRLF, and the second root did not change. Saving a renamed workspace folder and a hidden User JSON draft on exit preserved comments and root metadata. Discard left both files intact. The updated native close tests passed on Windows and Linux.

These changes are on `dev`. No new Cargo dependencies are required. See the [changelog](CHANGELOG.md) for the user-facing summary.

- **Workspace files** — `multi/file.rs` binds each folder object to its canonical directory. `multi/layout.rs` patches spans from the shared `jsonc.rs` scanner. A workspace save rechecks source and destination under the destination lock. Keep the BOM, mixed comments, vanished roots, link retargeting and open-editor tests in `multi/tests/metadata.rs`. Changes outside `folders` carry over from disk. A comment inside a deleted object leaves with it.
- **Python test coverage** — `testing/coverage/selection.rs` captures the provider, local root and exact test locations. `testing/runner/measured.rs` uses an isolated Python driver with a 120-second timeout and private results outside the project. It disables pytest addopts, cov, cacheprovider and xdist. Use `VSRUSTIUM_TEST_COVERAGE_PYTHON` with pytest and coverage.py to test a single parameter, a failing group and stale results.
- **Workspace extensions** — `install/workspace.rs` stores exclusions by canonical local folder or workspace file in the profile’s `data/extension-workspaces-v1.json` (1 MiB limit). Package and scope locks protect required dependencies. An unreadable file blocks managed packages for the selected project. Updates preserve exclusions, uninstall clears the package ID. Recheck `install::workspace`, `host::snapshot_tests` and the sidebar with Node enabled. Extension code still runs with user permissions.
- **Keyboard Shortcuts** — `keybindings/document.rs` patches individual keys using the same JSONC scanner as settings and workspaces. A dirty buffer or stale disk snapshot blocks a write. `keybindings/view.rs` intercepts recording before global dispatch. Unconditional negative rules now suppress built-in fallback commands, including Quit. `scripts/check-linux-desktop.sh` rebinds Quick Open from the keyboard and saves a selected file without restarting.
- **Sequential tasks** — `tasks/plan.rs` rejects cycles, repeated labels, ambiguous sources, parallel or background execution, more than 64 nodes and expansions over 4 MiB. `tasks/runner.rs` owns one plan per window. It tracks the PTY by TerminalId and rechecks the source, folder and pinned route between steps. Closing an owned PTY cancels pending steps. Detached descendants can outlive it. Test the host and `VSRUSTIUM_TEST_DEVCONTAINER=1` routes before touching the queue.
- **Breakpoint conditions** — `vsr-editor/src/document/breakpoints.rs` tracks marker edits in history. `state/breakpoints.rs` binds the draft to a document. `dap_host/breakpoints.rs` checks declared capabilities and sends changes before stepping or continuing. The adapter interprets expressions. Use an integer count from 1 through 2,147,483,647. Run `state::breakpoints` with `VSRUSTIUM_TEST_DEBUGPY=1` and `debugpy-adapter` on PATH.
- **Semantic highlighting** — `vsr-lsp/src/client/semantic.rs` negotiates full UTF-16 tokens. `lsp_host/semantic.rs` validates document, path, version, language and server identity. It waits 220 ms, allows two concurrent requests, caches six documents and caps each at 512 KiB, 65,536 tokens and 512 styles. Full foreground colors work. Range-only, delta, dynamically registered providers and semantic font styles remain open. After sending a full didOpen snapshot, drain only LSP edits. Test `VSRUSTIUM_TEST_RUST_ANALYZER=1` on a renamed second root.
- **Extension commands** — `host/on_command.rs` reads only managed manifest entries and deduplicates by package and command. Command IDs must be visible, unescaped, whitespace-free and at most 512 bytes. `host.rs` validates the selection and dependencies, then asks for approval. The Node bridge exposes a read-only snapshot during deferred activation and a separate edit transaction for the registered command. Avoid generic command routing for manifest IDs. Run `host::` and `deferred_commands_keep_their_source` with `VSRUSTIUM_TEST_NODE=1`.
- **Language servers in a Dev Container** — `containers/language/transport.rs` checks Docker identity, project labels and bind mount before `docker exec --interactive`. `lsp_host/container.rs` keeps the per-window host fallback disabled for the chosen root until requested. `vsr-lsp/src/client/workspace.rs` maps only in-project paths, rejects links and checks session lifetime. Test `containers::live::disposable_docker_project` on Linux with `VSRUSTIUM_TEST_DEVCONTAINER=1`. The fixture launches a protocol test server in Debian and checks UTF-16 diagnostics, unsaved changes, navigation, stop and rebuild.
- **JavaScript and TypeScript coverage** — `testing/runner/node/driver.cjs` receives JSON arrays of suite and test names. Shared skip patterns prevent an unrelated generated suite from matching a leaf. Exact dynamic duplicates may execute before Node emits their identities. `coverage.cjs` checks per-line counts against saved sources and UTF-16 strip offsets. The coverage action requires the inspector, one local file, at most 8 KiB of arguments and 120 seconds. Run `testing::` with `VSRUSTIUM_TEST_NODE=1` and check cancellation and omitted modules. The driver accepts Node 22.18+. Use Node 24 or 26 for the measured tests.
- **Folder exclusions** — `folder_settings.rs` shares lazy folder layers between workers. Folder values override matching workspace and user patterns. No disk reads during tab painting. New settings cancel outstanding index, search and preview requests while preserving an active apply summary. `vsr-workspace` prunes directory matches during traversal. Run `folder_settings::` for the concurrent search and preview, stale index and on-disk replacement checks. `files.exclude` also accepts a `when` object. One `$(basename)` expands to the final filename without its last extension. Conditions compare exact directory entries, including hidden files. The Explorer uses its existing listing. Search and Quick Open cache names by traversal depth only for matching patterns. The preview carries its compiled filters to `ReplacePlan::apply`, which checks files and parent directories with a fresh cache. Changes during the apply itself can still race with the directory read. Preserve `replace_rechecks_new_siblings` and the folder test that disables an inherited condition in only one root.
- **Watch expressions** — `state/watches.rs` stores up to 16 expressions per session, each a single line up to 1,024 UTF-8 bytes. `dap_host.rs` serializes watch evaluations separately from control requests with `context=watch`. Session, stop and frame checks reject old replies even if the adapter reuses IDs. Deleting a row cannot undo an evaluation already sent. Check `watches` with `VSRUSTIUM_TEST_DEBUGPY=1`, including the delayed test adapter and narrow layout.
- **Merge Editor** — `merge/source.rs` reads standard seven-character Git markers. `merge/compare.rs` caps alignment at 262,144 cells, then pairs differing lines by position. `merge/grid.rs` virtualizes comparison rows. `merge/session.rs` checks tab, document, path, revision and source text. For a result over 128 KiB or 2,048 lines, choose sides and continue editing in the main document. Keep the native close guard in `app/input_queue.rs`. Test `merge` with a dirty draft, window close, Undo, Unicode and mixed input markers. A native X11 run with two real diff3 conflicts and 80 ms Auto Save verified that edits and Undo left disk bytes unchanged until Finish. The saved Unicode file matched both chosen sides. All three unmerged Git index stages remained intact. Recheck `app/autosave.rs` when changing dialog state.
- **Cancellation and duplicate IDs** — `testing.rs` discards replies queued before Cancel without changing diagnostics or history. Preserve the more specific notification when a discovery or coverage target changes. `runner/node/discovery.rs` only carries duplicate flags across matching entry-file revisions. On Unix, keep the launcher unreaped while draining pipes so that cancellation reaches its process group. Detached children and Windows descendants that outlive the launcher can survive. Linux ran 49 Test Explorer tests with Node, Python, Docker and debugpy enabled.
- **File save rules** — `folder_settings.rs` caches the user’s write preferences before loading the workspace. `app/autosave.rs` determines the correct mode, delay and trigger for each dirty editor. Use the destination path when applying whitespace and final newline rules, including Save As. Run `folder_settings`, `autosave`, `state::saving` and `merge` together. The Linux run of these checks and multi-root tests passed 43 cases.
- **Explorer rename** — `state/rename.rs` checks workspace membership and source identity, takes the existing save locks for affected open editors and checks the destination again just before `std::fs::rename`. File snapshots, tab IDs, Undo and breakpoint state follow the move. LSP uses close and open. External processes can still create a destination between the last check and the system call. A case-only change is rejected when the filesystem treats it as an occupied name. Linux passed 44 related tests including five rename regressions.
- **Workspace changes at exit** — Route Open Folder, Open Workspace and Recent through `multi/guard.rs`. `ui/settings_view/drafts.rs` visits dirty JSONC scopes even after closing their tab. Always recheck editor recovery after saving preferences or changing the workspace identity. Invalid JSON blocks this transition. Writes use separate per-file revision checks, so earlier saves survive a later conflict. Unwritten drafts remain in memory until the user saves or discards them. SSHFS has a separate leave check. The Linux run passed 108 related tests. The dedicated X11 test queues typing and Quit in the same frame with Hot Exit on and off.
- **Desktop update timer** — Skip the automatic start timer when the loaded user preference is `manual` or `none`. The worker still checks settings on disk. Test a manual request with checks disabled, and switch back to `default` in Settings. This change removes a one-time idle wake-up five seconds after launch. Keep signing and installation disabled until a maintainer enrolls a key.

## First ten minutes in a new checkout

Clone once if needed. Run subsequent commands from the repository root. Inspect local changes before syncing an existing clone. Preserve unrelated edits and user files.

```sh
git clone --branch dev https://github.com/pon4ikisdonut/VSRustium.git
cd VSRustium
git status -sb
git remote -v
git fetch origin --tags
git log -10 --oneline --decorate
git diff --stat v0.2.1..HEAD
rustc --version
cargo --version
gh auth status
gh release view --json tagName,assets,url
gh run list --branch dev --limit 8
```

If already on a clean dev, fast-forward with `git pull --ff-only origin dev`. Run GitHub CLI commands outside any test shell that overrides XDG settings. If authentication is unavailable, local implementation and tests can proceed. Report the exact publication blocker.

Use Rust stable with the 2021 edition and keep MSRV 1.91. Workspace lint policy forbids unsafe code. Preserve Cargo.lock. Install native Linux build dependencies from the current apt step in [ci.yml](.github/workflows/ci.yml). These include pkg-config, X11/XCB, Wayland, xkbcommon, GTK, fontconfig and OpenGL development packages. For macOS use the README source build instructions and select the dev branch for development. Run the GUI in a graphical session.

### Reproduce the baseline

The subshell isolates settings, extensions and hot-exit data. Keep test output outside the checkout. On Windows, set the same variable to an absolute path in a temporary directory.

```sh
(
  set -eu
  scratch=$(mktemp -d)
  echo "Test directory $scratch"
  export VSRUSTIUM_USER_DATA_DIR="$scratch/profile"
  cargo fmt --all -- --check
  cargo check --workspace --all-targets --locked
  cargo clippy --workspace --all-targets --locked -- -D warnings
  cargo test --workspace --locked
  cargo run -p vsr-app --locked -- --version
  cargo run -p vsr-app --locked -- --smoke-test
)
git diff --check
```

- Some lock tests spawn filtered test processes. Sum only test summaries reporting zero filtered tests to reproduce the count. Keep the date, commit and optional integrations alongside any new number.
- **Local providers** — set `VSRUSTIUM_TEST_PYTHON` to Python with pytest, `VSRUSTIUM_TEST_COVERAGE_PYTHON` to Python with coverage.py and `VSRUSTIUM_TEST_JUPYTER_PYTHON` to Python with jupyter_client and ipykernel. Enable `VSRUSTIUM_TEST_DEBUGPY=1` with `debugpy-adapter` on PATH, `VSRUSTIUM_TEST_NODE=1` with Node 22.18+ and `VSRUSTIUM_TEST_RUST_ANALYZER=1` with rust-analyzer. The notebook app itself uses `VSRUSTIUM_JUPYTER_PYTHON`.
- **Online checks** — with curl installed, `VSRUSTIUM_TEST_OPEN_VSX=1` installs a theme in temporary storage and `VSRUSTIUM_TEST_RELEASE_API=1` queries public metadata. Both ran locally. Tests behind environment variables can return early and still count as passed.
- **Offline release tests** — set `VSRUSTIUM_TEST_MANIFEST_FIXTURE` to a signed disposable fixture as described in [update signing](docs/update-signing.md). Run `python3 scripts/test-update-manifest.py` and `python3 scripts/test-release.py` with Python 3.11+ and OpenSSL 3.
- **Real GUI** — run `cargo run -p vsr-app --locked -- .` or pass a local `.code-workspace` path. Use `--new-window` to bypass project restoration. Run `cargo run -p vsr-app --example workbench_snapshot -- /tmp/vsr.png sticky 1360 840 1 .` on a display. Repeat with `profiles 640 420 1.25 .` and `split 1820 940 1 .`. Snapshots ignore interaction. Check keyboard, focus and mouse separately. See [performance measurements](docs/PERFORMANCE.md).

## Application updates on dev

The desktop shell owns startup scheduling and cancellation. The settings editor exposes `update.mode` only for User. Check and offer locks, ETag, a bounded cache, suppression and backoff live under `data/updates-v1`. Run `cargo test --locked -p vsr-app updates::`. Set `VSRUSTIUM_TEST_RELEASE_API=1` only for an explicit live metadata test. The next steps build on this boundary.

1. **Model and transport.** Preserve injected time and fixture responses when extending the state machine to download, verification, installation and recovery. Closing a window cancels its request.
2. **User policy.** Look at `vsr-core/src/paths.rs` and `vsr-config/src/settings.rs`. Keep the update mode, skipped version, last check and backoff per user. Do not let a repository's settings choose the update source, signing key or installer. Avoid network calls during construction of test state, smoke mode and CLI version checks.
3. **Workbench.** Help, the palette and User settings share the same update state. Keep offers actionable after closing the panel. A profile maintains its own cache.
4. **Distribution.** `scripts/update-manifest.py check` audits the complete ordinary asset set. `sign` and `verify` support detached signatures. `vsr-app --verify-update DIRECTORY` refuses a missing project key. Keep the signing key outside build and client environments. Publish authenticated metadata only after verifying every asset.
5. **Restart and recovery.** Trace `app.rs`, `session.rs`, `app/autosave.rs` and Save All before adding restart. Check dirty untitled documents, conflicting changes, multiple windows, project locks and failed writes. Test interruption and rollback in disposable installations.
6. **Dependencies.** The app uses semver 1 for versions, sha2 0.10 for hashes and ed25519-dalek 2.2 for offline signature verification. Tree-sitter is shared with test discovery. tempfile is now also a runtime dependency for isolated writes. No Node runtime is bundled.

**Debug on dev.** Multi-root launch discovery runs in the background. `launch.rs` and `ui/sidebar/debug.rs` distinguish profiles by source path and name. The resolved launch must still match its review on approval. Set `VSRUSTIUM_TEST_DEBUGPY=1` with `debugpy-adapter` on PATH for the opt-in second-root DAP test.

## Repository map

Paths below are relative to `crates/`. Start with `vsr-app/src/main.rs` for CLI and desktop startup, `lib.rs` for module registration and `app.rs` for the event loop.

| Crate | Code to inspect | Main responsibilities |
| --- | --- | --- |
| vsr-core | src/command.rs, paths.rs, event.rs, diagnostic.rs | Shared command IDs, application directories, events and primitives. |
| vsr-config | src/settings.rs, jsonc.rs, keybindings.rs, context.rs, snippets.rs, theme/ | JSONC patches, key chords and when clauses, snippet expansion, theme data. |
| vsr-editor | src/document.rs, buffer.rs, cursor.rs, history.rs, find.rs, brackets.rs, folding.rs | Rope-backed editing, undo, selections, search, brackets and folds. |
| vsr-syntax | src/ | Tree-sitter parsing and syntax highlighting. Preserve incremental edits and fallback handling. |
| vsr-workspace | src/tree.rs, watcher.rs, search.rs, recent.rs, lock.rs, snapshot.rs | Explorer tree, background filesystem work, search, recent entries, locked writes and snapshots. |
| vsr-git | src/service.rs, parse.rs, types.rs | Git execution, parsing and typed status. Test paths literally in temporary repositories. |
| vsr-terminal | src/manager.rs, session.rs, keys.rs, color.rs | PTY ownership, input translation, session shutdown and rendering data. |
| vsr-lsp | src/client.rs, codec.rs, servers.rs, dap.rs, extensions.rs | Protocol transport, language server specs, debugging and manifest support. |
| vsr-app | src/state.rs, actions.rs, app.rs, ui/ | State transitions, command dispatch, async results, native eframe/egui views and integration with all other crates. |

### Integration boundaries

- `VsrAppState` owns document tabs, workspace identity, selections and tool state. Check the command path from registry to handler to rendered menu, palette or shortcut. Avoid a button without an execution path. Check modal Escape handling, focus and shortcut interception in `app.rs`.
- Long operations run outside the UI thread. Return bounded results, request repaint, discard obsolete generations on root or document changes and cancel subprocesses on shutdown. Exercise race conditions with small deterministic fixtures.
- `AppPaths` resolves OS-specific config, data and cache roots under `vsrustium`. Under config use `User/settings.json`, `User/keybindings.json` and `User/snippets/`. Under data look for `extensions/`, `recent_workspaces.json`, `sessions-v1/` and `history-v1/`. Use `AppPaths::from_root_dirs` for isolated tests. Never rely on paths from the previous contributor's machine.
- Distinguish UTF-8 byte columns used by parser edits, editor character positions and protocol UTF-16 offsets. Include emoji, combining marks, CRLF, BOM and non-ASCII paths in regressions.
- Treat workspace configuration, extension code, test discovery, kernel cells, tasks and container lifecycle hooks as potentially executable. Preserve explicit trust prompts. The local Node process is unsandboxed. Store no credentials in the repository or logs.

## Current behavior and remaining gaps

### Workflow assessment

The [20-workflow checklist](docs/PARITY.md) gives **67.5%** on `dev`, with 7 everyday and 13 partial workflows. The main snapshot at `8cc3c02` scored 62.5% and v0.1.6 scored 52.5%. Each of the four main additions, local profiles and manual file sync earned half a point. There is no integrated sync service. This score measures breadth only. Updater work, packaging, visual changes and speed have no separate weight.

### Recent development on dev

- `vsr-app/src/multi.rs` handles local JSONC workspaces. Save folder changes explicitly. Save As records the new session identity in Recent. Workspace settings override user settings, then each file uses its own folder's editor settings. Tasks and launch configurations are qualified by source. Terminals, tests and containers use the active folder. Quick Open, search, replace, watchers, LSP initialization and Node workspace folders cover all roots. Reject nested, duplicate and URI roots.
- `git_roots.rs` discovers distinct Git worktrees and routes status by canonical path and session. Source Control and branch actions use the selected repository. Decorations and history use the file's repository. Run `cargo test -p vsr-app --lib --locked git_roots::` with Git installed. Tests exercise separate indexes, drafts, remotes, diffs and stale replies.
- `testing.rs` and `testing/` share a trusted Cargo, unittest, pytest and node:test runner. Cargo identity includes package and target. Output is capped at 512 KiB per stream. Static Node discovery uses Tree-sitter on demand or a debounced watcher with the panel open. Nested groups use path components. Cached dynamic results require the same declaring file and bytes. Imported dependencies can still change independently. Debug Test runs one reviewed local Python case with debugpy. LCOV imports line data from the selected folder. Run with Coverage measures selected local Python and node:test cases. Extension test adapters remain open.
- `marketplace/registry.rs` queries Open VSX via curl and checks SHA-256 before extraction. `install/lifecycle.rs` keeps managed packages locked against running hosts, remembers enablement and rolls back a failed swap. Review required dependencies separately from packs. Detected VS Code installations stay read-only. Local VSIX files remain unsigned. Keep explicit approval for Node execution.
- `containers.rs` delegates to the Dev Container CLI and Docker. Inventory uses the local folder label. Verify the selected ID before running a task or terminal. Explicitly approved process and `/bin/sh` tasks support Linux overrides. Test Explorer has separate trust. Files, Git and debugging use the host. A container language server requires an explicitly confirmed single-folder Linux route. With Docker, the CLI and `debian:bookworm-slim`, run `VSRUSTIUM_TEST_DEVCONTAINER=1 cargo test -p vsr-app --lib --locked containers::live::disposable_docker_project -- --nocapture`. The test exercises a disposable project and removes only its own labeled containers.
- `profiles.rs` and `vsr-core/src/paths.rs` isolate configuration, data and caches. `ui/settings_view/sync.rs` previews individual changes from a user-selected file. Only 13 editor preferences are transferable. Preserve unrelated JSONC, recheck both sides before writing and never copy project paths or commands.
- `lsp_host/sessions.rs` rejects stale responses when a session or document version changes. Check that an unsaved buffer in the second root survives renaming the root and reconnecting. Keep the Windows home and Linux XDG paths isolated in tests.

### Regression scenarios for the latest changes

1. **Workspace.** Create two sibling directories with identical file names and a third directory for a JSONC workspace file. Add named roots, a comment and a workspace setting. Open it through File and the CLI. Check Quick Open, edits, external changes, find/replace preview and apply. Remove one root through Explorer, save explicitly, check the directory still exists, then Save As and reopen through Recent. Verify the original file is intact. Check that surviving objects keep comments and unknown fields. An unsaved open JSONC buffer or a changed folder list must block the write. Run `cargo test -p vsr-app --locked roundtrip_and_search_sibling_folders`.
2. **Testing.** Use a disposable Cargo package with identical case names in two targets, a Python project with parameterized cases and nested node:test suites. Review trust before executing project code. Verify independent runs, failure filters, cancellation, debugger breakpoints and LCOV line navigation. Modify a JS test on disk, check the refresh and reset trust on folder changes. Run `cargo test -p vsr-app --locked testing::`.
3. **Extensions.** Open Extensions → Browse Marketplace. Search Open VSX and install a small theme, then repeat with a local VSIX. Close the modal during a download, verify completion in the background and inspect the registry. Ensure duplicate installs, invalid identities, traversal, links and Windows device names fail safely. Installing must never execute Node code. Run `cargo test -p vsr-app --locked vsix`. The online provider is Open VSX. Microsoft Marketplace integration and full extension compatibility are absent.
4. **Containers.** Use Docker plus the Dev Container CLI on PATH. Open Terminal → Dev Containers in a disposable local repository. Create the default config or edit an existing one. Review scripts before trusting. Start, inspect terminal output, open a shell, enable container terminals and run tests using the separate container option. Confirm the image actually contains the selected tools. Verify return to local terminals and explicit rebuild confirmation. Run `cargo test -p vsr-app --locked containers::`. These unit tests verify command construction and file handling. A real daemon is required for end-to-end testing.

5. **Profiles and sync.** Open the same workspace in two named profiles. Confirm independent recovery and settings. Export preferences, preview and import only one key. Change the file on disk before applying another selection and check that a new preview is required. Save the workspace before reopening a modified folder list.

### Established features to preserve

- **Session safety.** Desktop recovery checkpoints changed tabs at roughly two-second intervals. `files.hotExit` can disable it. One window owns the workspace lock. A second window must prompt for saves. Conflicts recover into detached unsaved tabs. Do not copy checkpoints across unrelated workspaces. Save All requests paths for untitled editors. Failed or cancelled saves block normal exit. Local history stores up to 20 prior UTF-8 versions per file up to 1 MiB each and restores a copy. Recovery files are plain local data.
- **Navigation and settings.** Ctrl+R opens recent projects. Ctrl+Shift+T reopens a closed file. Ctrl+K Ctrl+S opens Keyboard Shortcuts. Open JSON edits the JSONC file. Ctrl+K Ctrl+T previews themes and Escape restores the original. Ten built-ins plus custom JSON/JSONC themes, per-theme colors and [Borealis](docs/themes/Borealis.json) are supported. `folder_settings.rs` layers user settings, the saved workspace and resource options for the file's own folder. A malformed folder layer warns and falls back to the workspace defaults. Test both narrow and wide settings panes with `cargo test -p vsr-app --lib --locked -- folder_settings:: settings_view::`.
- **Merge and Git.** Source Control → Merge Changes supports editable per-hunk resolution, current/incoming choices, diff3 base, undo and guarded finish for standard seven-character markers. Stage separately. Use genuine conflicting branches in a temporary repo to test. Preserve literal file paths, dirty-buffer checks and explicit staging.
- **Tasks and debugging.** Ctrl+Shift+B offers shell and process tasks from `.vscode/tasks.json` with confirmation, variables, cwd, environment, defaults and platform overrides. Test Windows quoting. `launch.rs` and `dap_host.rs` handle launch profiles and stdio debugging through lldb-dap or debugpy-adapter. F5 starts or continues, F9 toggles breakpoints, Shift+F5 stops. Attach, TCP and complete task integration remain gaps.
- **Extensions.** `host.rs` and `extension_host.cjs` support an explicitly trusted CommonJS extension, one per window. Commands, messages, workspace folders, limited active editor snapshots and guarded edits are supported. Preserve tab/version checks. Stop the host from the palette. Multiple extensions, webviews and API compatibility require further work.
- **Notebook and SSH.** `notebook.rs` and `notebook_kernel.py` run trusted Python cells with a persistent local kernel, limited text output and explicit Apply Cell. Rich output and other kernels remain gaps. `remote.rs` and `remote/mount.rs` use strict host verification and Linux mount IDs. Recovery is disabled while mounted. `remote/session_tests.rs` can exercise real SSHFS with `VSRUSTIUM_TEST_SSHFS=1` and `VSRUSTIUM_TEST_SSHFS_PATH` set to a disposable canonical folder shared with `vsrfixture@vsr-loopback`. Provide a regular `note.txt` containing `original`, a pinned host key, noninteractive authentication and FUSE. This test writes, undoes, disconnects, detaches externally and saves a local recovery copy. Never point it at user data.
- **Rendering.** Check `ui/code_editor/`, `ui/editor_area.rs`, `ui/sidebar/`, `ui/panel/` and `ui/overlays/` together. Large files use viewport-limited highlighting and sampled minimaps. Preserve responsive typing and search. Linux and Windows use custom window controls. Check resizing, maximization and closing with dirty files. See [asset notices](crates/vsr-app/assets/NOTICE.md) for bundled fonts.
- **Markup.** `preview.rs` supports a limited Markdown subset including tables. `emmet.rs` handles HTML abbreviations with attributes and text. Check nested expansions, CSS and Tab support before advertising parity.

## Git, builds and release operations

Use `dev` and push to `origin/dev`. Never force-push or change the default branch. Inspect `git status -sb`, `git diff --cached --check` and the staged diff. Verify the SHA after each push. Ordinary pushes and pull requests targeting dev and main run checks. Only a branch push with the literal `[BUILD]` marker in the head message, a `v*` tag push or a manual CI run requests packages. Keep that marker out of documentation and intermediate commit messages.

Both release jobs use the same checked-in version and SHA. Linux builds on Debian 12, checks glibc and Debian metadata and packages an AppImage using the pinned type-2 runtime and deterministic SquashFS. A disposable Arch build uses the generated recipe. `scripts/check-linux-install.sh` verifies packages and the AppImage on Debian 12, Ubuntu 24.04, Arch and Artix. Windows tests an extracted ZIP. Packaging does not wait for macOS. The checked-in PKGBUILD follows the latest published package. Use the generated recipe for a particular build. Workflow permissions are read-only. Publishing requires a separate authorized action.

To repeat the [keyboard and recovery check](scripts/check-linux-desktop.sh), run `bash scripts/check-linux-desktop.sh target/release/vsr-app` with Xvfb, xauth, xdotool, software OpenGL and Python 3. The script creates its own display, folder and profile, checks the exact Unicode file bytes, interrupts its own editor process after a checkpoint, reopens the folder and saves the restored document. It then opens a second file via Quick Open, verifies Ctrl+1, Ctrl+2 and Ctrl+S in each pane, edits both through the mouse and checks Ctrl+K S byte for byte. A session without `right_pane_active` restores the earlier left-side default.

### Stable release checklist

1. Confirm the requested release scope, target SHA and clean tree. Inspect `gh release list`, `git tag --list` and the workspace version. Update Cargo.toml, Cargo.lock, README package URLs, CHANGELOG, HANDOFF and package metadata consistently. Distinguish the published assessment from main.
2. Run locked checks, `cargo build --release --locked`, `./target/release/vsr-app --version` and `./target/release/vsr-app --smoke-test`. Check the actual glibc requirements before promising compatibility. The v0.1.6 standalone needed glibc 2.43.
3. Build the Debian package with `make deb` or `python3 scripts/package-deb.py` after building the release executable. Inspect metadata, extract into a temporary directory, compare the binary with the standalone file and run the extracted version and smoke commands.
4. Update [packaging/arch/PKGBUILD](packaging/arch/PKGBUILD) with pkgver, pkgrel and the SHA-256 of the **exact final Debian package**. It extracts the Debian data archive. Place that verified file alongside a copy of the PKGBUILD in a temporary build directory for prepublication testing. Run `makepkg` as a normal user there. Inspect pacman metadata, extract and smoke-test the binary. Ensure the published Debian asset name matches the PKGBUILD URL.
5. Check the exact eight files in a clean, reviewed Linux checkout using the [audit procedure](docs/update-signing.md). The Linux set contains `vsr-app`, Debian amd64 and Arch/Artix x86_64 packages, AppImage, PKGBUILD and SHA256SUMS. The Windows set contains the x64 ZIP and its separate `.zip.sha256`. Verify both checksums, the contents of each package and the tag SHA.
6. For an authorized release, tag the verified revision on dev and check the resulting builds. Upload the eight reviewed files to a draft. Compare the uploaded hashes, publish release notes with progress and limitations, then download and compare the public assets in isolation. Refresh the checked-in recipe with the published Debian checksum and record the results. Never advertise a signed release without the additional authenticated metadata.

## End-of-session checklist

- Update [TODO.md](TODO.md) with completed checks and remaining concrete work. Add user-visible changes to Unreleased. Revisit coverage only when evidence changes a workflow classification.
- Refresh the baseline near the top of this file with the last functional SHA, verification commands, opt-in tests, CI links, remaining risks and the next recommended change. Keep release history in CHANGELOG.
- Commit and push completed units. Verify `git rev-parse HEAD` against `git ls-remote origin refs/heads/dev`, then use `gh run list --commit "$(git rev-parse HEAD)"`. Distinguish pending jobs from passes. Mention any uncommitted changes owned by others without modifying them.
