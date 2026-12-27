# VSRustium engineering handoff

Updated **2026-12-27**. Repository [pon4ikisdonut/VSRustium](https://github.com/pon4ikisdonut/VSRustium). Work on the `dev` branch and track `origin/dev`. Read [TODO.md](TODO.md) for acceptance criteria, [README.md](README.md) for end-user controls and [CHANGELOG.md](CHANGELOG.md) for release history.

On dev, set an absolute `VSRUSTIUM_USER_DATA_DIR` for isolated GUI and test runs on every platform. Commit `4f3ac59` passed 365 Windows GNU tests, formatting, strict Clippy, workspace checks and smoke with the live Open VSX and Jupyter options enabled. Tasks now use an asynchronous, folder-qualified picker and a shared single-pass variable resolver in `tasks/variables.rs`. Check the definition and working directory again after trust is granted.

## Start here

**Next update task: verified distribution.** Dev implements U1 in `vsr-app/src/updates.rs` with `updates/policy.rs`, `updates/transport.rs` and fixture tests. It checks GitHub Releases via system curl, without invoking an installer. A manual release link is the final action. Never install from unsigned metadata. U2–U5 require an authenticated manifest, a signing process controlled by the maintainer, and platform-specific rollback tests. Open VSX is independent of application updates.

The product is a native Rust workbench inspired by VS Code, designed for responsive daily editing with low resource usage. Prioritize working behavior, close visual correspondence, accessibility and data safety. Keep AI chat, Copilot, agents, AI completion and related UI out of the application. Normal language tools, debugging and snippets remain in scope. Parallel development agents are welcome.

| Baseline | Verified state |
| --- | --- |
| Latest published release | [v0.1.6](https://github.com/pon4ikisdonut/VSRustium/releases/tag/v0.1.6) at `a195b8a`. Windows x64 portable and Linux x86_64 including Debian and Arch/Artix. |
| Last functional commit audited | [cc38adf](https://github.com/pon4ikisdonut/VSRustium/commit/cc38adf) allows background Marketplace operations. Cargo still reports 0.1.6 on this development snapshot. |
| Documentation baseline | [425a6e5](https://github.com/pon4ikisdonut/VSRustium/commit/425a6e5) records the four additions. [ec75a98](https://github.com/pon4ikisdonut/VSRustium/commit/ec75a98) adds the prioritized backlog. Check the actual branch tip before editing. |
| CI on 425a6e5 | [Linux, Windows, macOS and Rust 1.91 passed](https://github.com/pon4ikisdonut/VSRustium/actions/runs/52143786120). The conditional Linux release job was skipped. [Windows portable passed](https://github.com/pon4ikisdonut/VSRustium/actions/runs/52143786108). |
| Local verification | Linux, 377 tests passed, zero failures, formatting, strict Clippy and smoke passed. The isolated smoke result was 10 themes, 100 commands, 9 LSP specs and 0 installed extensions. |
| Open validation gaps | Real Docker startup and container execution, SSHFS mount/save/disconnect, clean-machine package upgrades and visual comparison on Windows/macOS/Wayland. Automated CI does not establish these. |

The old Phase 2/3 ownership lists, stale task numbers and old test counts have been retired. The [complete historical handoff](https://github.com/pon4ikisdonut/VSRustium/blob/425a6e563267d2bf02c9207663e77bd6caf411e6/HANDOFF.md) remains available for archaeology. There are no standing agent assignments from that snapshot.

## First ten minutes in a new checkout

Clone once if needed. Run subsequent commands from the repository root. Inspect local changes before syncing an existing clone. Preserve unrelated edits and user files.

```sh
git clone https://github.com/pon4ikisdonut/VSRustium.git
cd VSRustium
git status -sb
git remote -v
git fetch origin --tags
git log -10 --oneline --decorate
git diff --stat v0.1.6..HEAD
rustc --version
cargo --version
gh auth status
gh release view --json tagName,assets,url
gh run list --branch main --limit 8
```

If already on a clean main, fast-forward with `git pull --ff-only origin main`. Run GitHub CLI commands outside any test shell that overrides XDG settings. If authentication is unavailable, local implementation and tests can proceed. Report the exact publication blocker.

Use Rust stable with the 2021 edition and keep MSRV 1.91. Workspace lint policy forbids unsafe code. Preserve Cargo.lock. Install native Linux build dependencies from the current apt step in [ci.yml](.github/workflows/ci.yml). These include pkg-config, X11/XCB, Wayland, xkbcommon, GTK, fontconfig and OpenGL development packages. For macOS use the README source build instructions and omit the release tag for main. Run the GUI in a graphical session.

### Reproduce the baseline

The subshell isolates local Linux settings, extensions and hot-exit data. Keep test output outside the checkout. Use a disposable user profile or explicit AppPaths roots on systems that ignore XDG.

```sh
(
  set -eu
  scratch=$(mktemp -d)
  echo "Test directory $scratch"
  export XDG_CONFIG_HOME="$scratch/config"
  export XDG_DATA_HOME="$scratch/data"
  export XDG_CACHE_HOME="$scratch/cache"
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
- Optional real kernel test: set `VSRUSTIUM_TEST_JUPYTER_PYTHON` to an interpreter containing `jupyter_client` and `ipykernel`. The app uses `VSRUSTIUM_JUPYTER_PYTHON`. The handoff rerun enabled the kernel test.
- Optional network test: set `VSRUSTIUM_TEST_OPEN_VSX=1` with curl installed. This was exercised during implementation with a GitHub theme in temporary storage. The handoff rerun left the live download disabled. Tests gated by environment variables may return early and still count as passed.
- Node.js 20+ is needed for the CommonJS host. External language servers, debug adapters, Docker and SSH tools are separate dependencies. A green Rust run does not mean they were all available.
- For a real launch use `cargo run -p vsr-app --locked -- .` or pass a local `.code-workspace` path. Use `--new-window` to suppress automatic project restoration. For visual checks run `cargo run -p vsr-app --example workbench_snapshot -- /tmp/vsr-editor.png editor 1360 840` on a display. Repeat at 640×420. Snapshot mode captures the framebuffer and ignores interaction. Exercise keyboard, focus and mouse behavior separately.

## Application updates on dev

The desktop shell owns startup scheduling and cancellation. The settings editor exposes `update.mode` only for User. Check and offer locks, ETag, a bounded cache, suppression and backoff live under `data/updates-v1`. Run `cargo test --locked -p vsr-app updates::`. Set `VSRUSTIUM_TEST_RELEASE_API=1` only for an explicit live metadata test. The next steps build on this boundary.

1. **Model and transport.** Preserve injected time and fixture responses when extending the state machine to download, verification, installation and recovery. Closing a window cancels its request.
2. **User policy.** Look at `vsr-core/src/paths.rs` and `vsr-config/src/settings.rs`. Keep the update mode, skipped version, last check and backoff per user. Do not let a repository's settings choose the update source, signing key or installer. Avoid network calls during construction of test state, smoke mode and CLI version checks.
3. **Workbench.** Trace `vsr-core/src/command.rs`, `vsr-app/src/actions.rs`, `ui/title_bar.rs`, `ui/settings_view.rs`, `app.rs` and `state.rs`. Wire a Help menu action, palette entry, settings and a nonblocking offer. Use the existing background Marketplace polling pattern for UI handoff. Keep notifications actionable after closing a panel.
4. **Distribution.** Independently address the version divergence and release manifest described below. Publish authenticated metadata only after platform artifacts have been verified. A release can be visible before the Windows archive is attached. Until installation is supported, show a truthful link to the release.
5. **Restart and recovery.** Trace `app.rs`, `session.rs`, `app/autosave.rs` and the Save All handlers before touching restart. Check dirty untitled documents, conflicting changes, multiple windows, project locks and failed writes. Test interruption and rollback in disposable installations.
6. **Parallel work.** One developer can own model and transport, another release artifacts and a third platform fixtures. Reserve shared UI registration, Cargo manifests and final integration for one owner. Use targeted crate tests during edits and run one full suite after integration. Avoid competing version bumps.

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

The [README checklist](README.md#how-close-is-it-to-vs-code) weights 20 non-AI workflows equally. Main has 7 everyday, 11 partial and 2 missing. That is (7 + 11 × 0.5) / 20 = **62.5%**. The released 0.1.6 has 7 everyday, 7 partial and 6 missing, or **52.5%**. The four newly partial items account for the difference. Profiles and Settings Sync remain missing. This measures breadth only. It cannot measure crash resistance, visual fidelity or extension compatibility. The updater is outside this denominator. If the rubric changes, publish a comparable baseline.

### Main after 0.1.6 — unreleased

- `vsr-app/src/multi.rs` handles local JSONC workspaces. Save folder changes explicitly. Save As records the new session identity in Recent. Workspace settings override user settings and the first folder overrides both. Git/debug use that first root. Terminals, tasks, tests and containers use the active folder. Quick Open, search, replace, watchers, LSP initialization and Node workspace folders cover all roots. Reject nested, duplicate and URI roots.
- `testing.rs` and `testing/` share a trusted Cargo, unittest and pytest runner between the dock and modal. Target identity includes package and binary. The existing Tree-sitter dependency supports Rust navigation. Output is capped at 512 KiB per stream. Set `VSRUSTIUM_TEST_PYTHON` to an interpreter containing pytest for the opt-in cases. Adapters, debugging, coverage and some custom harnesses remain open.
- `marketplace/registry.rs` uses curl for Open VSX and checks SHA-256 via sha2 0.10 before extraction. `install/lifecycle.rs` compares versions with semver, locks managed packages against running hosts, keeps an enablement marker and rolls back a failed directory swap. Detected VS Code installations stay read-only. Local VSIX files remain unsigned. Keep explicit approval for Node execution.
- `containers.rs` delegates to devcontainer and Docker via PTY. Optional container terminals and tests use the CLI. Files, tasks, Git, debug and language servers stay on the host. The generated Ubuntu configuration parsed with the CLI using a stub for Docker discovery. Docker socket unavailable locally. Verify start, shell, tests, lifecycle and rebuild on a Docker host.
- Linux verification at cc38adf passed 377 tests with `cargo test --workspace --locked`, Clippy with warnings denied and the smoke test. Use isolated XDG config/data directories, `VSRUSTIUM_TEST_OPEN_VSX=1` for live download and `VSRUSTIUM_TEST_JUPYTER_PYTHON` pointing to an interpreter with jupyter_client and ipykernel. The live test installed a GitHub theme in temporary storage.

### Regression scenarios for the latest changes

1. **Workspace.** Create two sibling directories with identical file names and a third directory for a JSONC workspace file. Add named roots, a comment and a workspace setting. Open it through File and the CLI. Check Quick Open, edits, external changes, find/replace preview and apply. Remove one root through Explorer, save explicitly, check the directory still exists, then Save As and reopen through Recent. Verify the original file is intact. Folder entries are rewritten as name/path pairs. Check for metadata loss before extending the format. Run `cargo test -p vsr-app --locked roundtrip_and_search_sibling_folders`.
2. **Testing.** Use a disposable Cargo package and a Python unittest fixture with pass, fail and long-running tests. Open the activity bar or Terminal → Test Explorer. Confirm that discovery is disabled until trust is given. Discover, filter, run selected, run all, cancel and rerun. Switch projects and verify trust resets. Test shared Rust names across binaries separately. The current model may group them. Run `cargo test -p vsr-app --locked testing::`.
3. **Extensions.** Open Extensions → Browse Marketplace. Search Open VSX and install a small theme, then repeat with a local VSIX. Close the modal during a download, verify completion in the background and inspect the registry. Ensure duplicate installs, invalid identities, traversal, links and Windows device names fail safely. Installing must never execute Node code. Run `cargo test -p vsr-app --locked vsix`. The online provider is Open VSX. Microsoft Marketplace integration and full extension compatibility are absent.
4. **Containers.** Use Docker plus the Dev Container CLI on PATH. Open Terminal → Dev Containers in a disposable local repository. Create the default config or edit an existing one. Review scripts before trusting. Start, inspect terminal output, open a shell, enable container terminals and run tests using the separate container option. Confirm the image actually contains the selected tools. Verify return to local terminals and explicit rebuild confirmation. Run `cargo test -p vsr-app --locked containers::`. These unit tests verify command construction and file handling. A real daemon is required for end-to-end testing.

### Established features to preserve

- **Session safety.** Desktop recovery checkpoints changed tabs at roughly two-second intervals. `files.hotExit` can disable it. One window owns the workspace lock. A second window must prompt for saves. Conflicts recover into detached unsaved tabs. Do not copy checkpoints across unrelated workspaces. Save All requests paths for untitled editors. Failed or cancelled saves block normal exit. Local history stores up to 20 prior UTF-8 versions per file up to 1 MiB each and restores a copy. Recovery files are plain local data.
- **Navigation and settings.** Ctrl+R opens recent projects. Ctrl+Shift+T reopens a closed file. Ctrl+K Ctrl+S edits JSONC keybindings. Ctrl+K Ctrl+T previews themes and Escape restores the original. Ten built-ins plus custom JSON/JSONC themes, per-theme colors and [Borealis](docs/themes/Borealis.json) are supported. User settings, JSONC workspace settings and first-folder settings merge in that order. On a malformed layer, reopening falls back to user settings with a warning.
- **Merge and Git.** Source Control → Merge Changes supports editable per-hunk resolution, current/incoming choices, diff3 base, undo and guarded finish for standard seven-character markers. Stage separately. Use genuine conflicting branches in a temporary repo to test. Preserve literal file paths, dirty-buffer checks and explicit staging.
- **Tasks and debugging.** Ctrl+Shift+B offers shell and process tasks from `.vscode/tasks.json` with confirmation, variables, cwd, environment, defaults and platform overrides. Test Windows quoting. `launch.rs` and `dap_host.rs` handle launch profiles and stdio debugging through lldb-dap or debugpy-adapter. F5 starts or continues, F9 toggles breakpoints, Shift+F5 stops. Attach, TCP and complete task integration remain gaps.
- **Extensions.** `host.rs` and `extension_host.cjs` support an explicitly trusted CommonJS extension, one per window. Commands, messages, workspace folders, limited active editor snapshots and guarded edits are supported. Preserve tab/version checks. Stop the host from the palette. Multiple extensions, webviews and API compatibility require further work.
- **Notebook and SSH.** `notebook.rs` and `notebook_kernel.py` run trusted Python cells with a persistent local kernel, limited text output and explicit Apply Cell. Save the document afterward. Rich output and other kernels remain gaps. `remote.rs` provides SSH terminals and Linux SSHFS mounts with verified host keys and noninteractive authentication. Editing uses the local save pipeline. Hot exit is disabled on mounted projects. The previous FUSE experiment failed with a permissions error. Test with an actual permitted mount.
- **Rendering.** Check `ui/code_editor/`, `ui/editor_area.rs`, `ui/sidebar/`, `ui/panel/` and `ui/overlays/` together. Large files use viewport-limited highlighting and sampled minimaps. Preserve responsive typing and search. Linux and Windows use custom window controls. Check resizing, maximization and closing with dirty files. See [asset notices](crates/vsr-app/assets/NOTICE.md) for bundled fonts.
- **Markup.** `preview.rs` supports a limited Markdown subset including tables. `emmet.rs` handles HTML abbreviations with attributes and text. Check nested expansions, CSS and Tab support before advertising parity.

## Git, builds and release operations

Work in small verified commits and push completed units promptly. Inspect `git status -sb`, `git diff --check` and the staged diff. Include only owned files. Use the existing main publication workflow when permitted. Do not force-push or overwrite a contributor's changes. Check the exact SHA in GitHub Actions after pushing.

**Important version trap.** Reserve the literal marker `[BUILD]` for usable, verified updates. It has side effects. The Linux job checks the *head commit message* on a main push. Putting it in a message body also qualifies. Do not put it in documentation-only commit messages.

| Trigger | What the repository currently does |
| --- | --- |
| Main push or PR to main | [ci.yml](.github/workflows/ci.yml) runs Linux checks, Windows/macOS check and test, and MSRV checks. |
| Main head commit containing the build marker | After Linux checks, `scripts/bump-version.py` increments the patch in the runner. Cargo refreshes Cargo.lock during an unlocked release build. CI smoke-tests the binary and extracted Debian package, uploads artifacts and pushes Cargo.toml and Cargo.lock back to main with a skip-CI commit. |
| Push to main, version tag, dispatch or published release | [windows.yml](.github/workflows/windows.yml) builds the checked-out version, runs `scripts/package-windows.ps1`, checks the extracted executable and uploads the ZIP and SHA-256 as an artifact. Only the release event attaches them to a published GitHub Release. |

**Consequences.** A marked push can produce a Linux build one patch ahead of Windows. The bot push can also be rejected if main advances. Check the job, fetch origin and inspect the actual version before tagging or pushing more changes. Do not double-bump a manually prepared release. The marker alone does not publish a GitHub Release, create an Arch package or sign update metadata. Prefer one reviewed version commit and build every release artifact from that same SHA when revising CI.

### Stable release checklist

1. Confirm the requested release scope, target SHA and clean tree. Inspect `gh release list`, `git tag --list` and the workspace version. Update Cargo.toml, Cargo.lock, README package URLs, CHANGELOG, HANDOFF and package metadata consistently. Distinguish the published assessment from main.
2. Run locked checks, `cargo build --release --locked -p vsr-app`, `./target/release/vsr-app --version` and `./target/release/vsr-app --smoke-test`. Use a compatible Linux build host. The 0.1.6 Linux artifacts require glibc 2.43 or newer. Check the actual binary before promising compatibility on older distributions.
3. Build the Debian package with `make deb` or `python3 scripts/package-deb.py` after building the release executable. Inspect metadata, extract into a temporary directory, compare the binary with the standalone file and run the extracted version and smoke commands.
4. Update [packaging/arch/PKGBUILD](packaging/arch/PKGBUILD) with pkgver, pkgrel and the SHA-256 of the **exact final Debian package**. It extracts the Debian data archive. Place that verified file alongside a copy of the PKGBUILD in a temporary build directory for prepublication testing. Run `makepkg` as a normal user there. Inspect pacman metadata, extract and smoke-test the binary. Ensure the published Debian asset name matches the PKGBUILD URL.
5. Produce checksums from the final files. Release v0.1.6 has seven assets: standalone `vsr-app`, Debian amd64 package, Arch/Artix x86_64 package, PKGBUILD, SHA256SUMS, Windows x64 ZIP and its separate `.zip.sha256`. Verify the Windows archive separately. Build artifacts in Actions are distinct from public release assets.
6. For an authorized release, tag the exact verified commit, publish notes including progress and remaining limitations, check the Windows attach job and inspect `gh release view <tag> --json assets,url`. Download and verify published assets in isolation. Record actual outcomes and any platform still awaiting testing.

## End-of-session checklist

- Update [TODO.md](TODO.md) with completed checks and remaining concrete work. Add user-visible changes to Unreleased. Revisit coverage only when evidence changes a workflow classification.
- Refresh the baseline near the top of this file with the last functional SHA, verification commands, opt-in tests, CI links, remaining risks and the next recommended change. Keep release history in CHANGELOG.
- Commit and push completed units. Verify `git rev-parse HEAD` against `git ls-remote origin refs/heads/main`, then use `gh run list --commit "$(git rev-parse HEAD)"`. Distinguish pending jobs from passes. Mention any uncommitted changes owned by others without modifying them.
