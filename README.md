# VSRustium

**The VS Code experience, rebuilt in Rust.**

VSRustium is an independent, native reimplementation of the VS Code workbench and editor. It opens straight into a familiar Dark Modern workspace with the Explorer on the left, tabs and breadcrumbs above your code, and a terminal one shortcut away. No Electron, no bundled Node.js, no AI chat or Copilot.

![VSRustium editing its own Rust source on Linux](docs/workbench.png)

[Changelog](CHANGELOG.md) · [Readiness and known gaps](#how-close-is-it-to-vs-code)

## Windows x64 portable builds

Download the [Windows x64 ZIP](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.1.6/vsrustium-0.1.6-windows-x86_64.zip) and its [SHA-256 checksum](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.1.6/vsrustium-0.1.6-windows-x86_64.zip.sha256). Extract the ZIP and launch `vsr-app.exe`. No installer is required. Settings and recovery files use your Windows user profile.

For development snapshots, select a [packaging run on dev](https://github.com/pon4ikisdonut/VSRustium/actions/workflows/ci.yml?query=branch%3Adev) and look for the Windows x86_64 artifact with the version and commit in its name. Download the artifact while signed in to GitHub. Extract the artifact and then the portable ZIP inside it. Regular checks do not create an archive.

## Install on Linux

Download a package from [GitHub Releases](https://github.com/pon4ikisdonut/VSRustium/releases/latest). These commands install version 0.1.6 on x86-64 with glibc 2.43 or newer.

**Arch Linux and Artix Linux**

```sh
sudo pacman -U ./vsrustium-0.1.6-1-x86_64.pkg.tar.zst
```

**Debian and Ubuntu**

```sh
sudo apt install ./vsrustium_0.1.6_amd64.deb
```

Run `vsr-app .` in your project directory. For the standalone binary, run `chmod +x vsr-app` once and launch it with `./vsr-app .`. To rebuild the Arch package from the release, run `makepkg` in [packaging/arch](packaging/arch).

## Build on macOS

These steps build the v0.1.6 desktop executable for Apple Silicon or Intel. Use a native Terminal session. On Apple Silicon, `uname -m` should print `arm64`. On Intel it should print `x86_64`.

**1. Install the build tools.** If the Xcode Command Line Tools are missing, run the following command and finish the installer before continuing.

```sh
xcode-select --install
```

**2. Install Rust.** Use [rustup](https://rustup.rs/) and accept the default stable toolchain. If you already have Rust 1.91 or newer, skip the installation.

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"
```

**3. Build and verify the release.** Run these commands in the same Terminal window. To build the latest development version instead, replace `--branch v0.1.6` with `--branch dev`.

```sh
rustc --version
git clone --branch v0.1.6 https://github.com/pon4ikisdonut/VSRustium.git
cd VSRustium
cargo build --locked --release -p vsr-app
./target/release/vsr-app --version
./target/release/vsr-app --smoke-test
```

Expect `VSRustium 0.1.6` and a line starting with `OK`. If you set `CARGO_TARGET_DIR`, use that directory in place of `target`.

**4. Launch the editor.** The build produces a native executable. It does not create a signed `.app` bundle or a `.dmg` installer. Run the following to open the cloned repository, or replace `.` with the path to another project.

```sh
./target/release/vsr-app .
```

## How close is it to VS Code?

The interface is drawn with Rust’s `egui` and `eframe`. The text editor uses a Ropey buffer and Tree-sitter syntax highlighting. Familiar shortcuts, JSONC configuration, local Git, terminals, language servers and debugging work today. Some language servers require their own runtimes.

**Estimated non-AI workflow coverage is 62.5% on dev and main and 52.5% in release 0.1.6.** This is a maintainer estimate across 20 equally weighted workflows. A working everyday workflow earns one point, partial support earns half a point and missing support earns zero. On both branches the total is 7 + 11 × 0.5 = 12.5 out of 20. This score measures breadth. It does not measure reliability, visual fidelity or the percentage of compatible VS Code extensions.

| Status | Workflows |
| --- | --- |
| Usable for everyday work · 7 | Single-folder navigation, text editing, workspace search and replace, local Git operations, integrated terminals, theme switching, settings and shortcuts |
| Partial · 11 | Language intelligence, debugging, build tasks, conflict resolution, extension execution, notebooks, remote editing, multi-root workspaces, Test Explorer, Marketplace installation, Dev Containers |
| Missing · 2 | Settings Sync, profiles |

### New on dev since 0.1.6

**Check for application updates** — Use **Help → Check for Updates** or the Command Palette. On desktop the default is a background check five seconds after startup, then daily, shared by windows in the same profile. The only endpoint is this project's public GitHub Releases API. The request uses system curl and sends the installed version and an optional cache validator. No project files, paths or credentials are required.

Set `"update.mode": "manual"` in **User** settings for on-demand checks or `"none"` to disable them. Workspace settings cannot change this policy. The notification shows the stable release, platform download size when known and plain-text notes. **Remind Me Later** waits a day. **Skip This Version** applies only to that version and can be undone through a manual check. Missing platform files and network failures are retried after 15 minutes. GitHub rate limits can extend the wait. **View Release** opens the official page. Downloading, verifying, installing and restarting are still manual.

**Run tasks from different folders** — On `dev`, choose **Terminal → Run Task** or press **Ctrl+Shift+B** for build tasks. Filter by folder or label, check the exact command, working directory and environment, then authorize that run. Each folder contributes `.vscode/tasks.json`. Saved workspaces also contribute their `tasks` object. A workspace-level task defaults to the first folder. Use `${workspaceFolder:API}` for the folder named API or `${fileWorkspaceFolder}` for the active document’s folder. A changed definition requires a new preview. Process and shell tasks support platform overrides. Custom shells and task dependencies remain unsupported.

These four workflows each earn half a point. Build the current branch to try them. The downloadable 0.1.6 packages predate these changes.

**Multi-root workspaces** — Open a folder, choose **File → Add Folder to Workspace** and then **Save Workspace As**. Save again after changing the folder list. Open the saved file with **File → Open Workspace from File** or `vsr-app project.code-workspace`. Right-click a root in Explorer to remove it without deleting files. Quick Open, search and replace span all folders. Only distinct, non-overlapping local folders are supported.

**Source Control** — If the folders belong to different Git worktrees, choose a repository at the top of Source Control before staging, committing or switching branches. Each keeps its own draft message and amend option. The activity badge totals changes across repositories. Explorer badges, gutter markers, blame and Timeline follow each file. Use **Refresh** to discover repositories created after the folders were opened.

**Test Explorer** — Use the activity bar or **Terminal → Test Explorer**. Choose Cargo, Python unittest, pytest or Node.js, check the active folder and interpreter, and confirm trust before **Discover**. Cargo and Python discovery can run project code. Install pytest in the selected Python environment. Cargo package and target names distinguish identically named Rust tests. Expand the tree, filter, run a test or a group, or rerun failures even when hidden by the filter. Double-click to visit a source location. Failures with a location also appear in Problems. The last eight summaries are kept until the folder or provider changes.

For **JS / TS · node:test**, install Node.js 22.18+ with built-in TypeScript support. Discovery uses Tree-sitter to find literal `test` and `it` calls in conventional test files importing `node:test`, including nested `describe` and `suite` groups. **Run All** can also find dynamic cases. Files and groups distinguish identical names. Duplicates within a group are combined. Jest, Vitest, custom loaders and TypeScript syntax requiring a compiler transform are unsupported.

Generated tests, custom Rust harnesses, nonstandard module layouts and some doctest filters can limit discovery or navigation. Third-party adapters, coverage and test debugging are still unavailable.

**Extension recommendations** — Open Extensions and enter `@recommended` to see suggestions from `.vscode/extensions.json` in each folder and from the saved workspace's `extensions` section. Each suggestion shows its source. Already installed packages and IDs in `unwantedRecommendations` are hidden. Choose **Search Open VSX** to look up an ID. Discovery is local and never installs or runs a package.

**Extension installation and updates** — Choose **Extensions → Browse Marketplace** to search Open VSX with system `curl` or choose **Install from VSIX** for a local archive. Online searches and explicit update checks send the query or extension ID to Open VSX. Registry downloads require a matching SHA-256 checksum. This detects a corrupted download but cannot authenticate a publisher. Signature verification and automatic updates are unavailable.

On `dev`, select a VSRustium-managed extension to **Disable**, **Enable**, **Uninstall** or **Check for Updates**. Review replacements before applying. Stop an active extension host in every window before changing its package. An update keeps a disabled package disabled. The original directory is restored if the replacement cannot be moved into place, with a recovery path reported if restoration itself fails. External VS Code installations are read-only. Running CommonJS code always requires separate approval and uses your account permissions.

**Dev Containers** — Install Docker and the Dev Container CLI (`npm install -g @devcontainers/cli`). Put both on PATH and start Docker. In **Terminal → Dev Containers**, review the folder configuration before confirming trust. Configuration scripts can run on the host. Choose **Start Container** and check terminal output. Reopen the panel to inspect matching containers, status and published ports. Select a running container and choose **Open Container Terminal** for a single shell or **Use for New Terminals** for this folder. Test Explorer requires a separate **Run in Dev Container** choice and trust confirmation. Changing the selected container resets the test session.

To reconnect, start the stopped container and open a fresh terminal. **Use Local Terminals** switches future terminals back to the host. Rebuilding can discard changes inside the container and creates a new ID. Select the new container again. Files, Git, tasks, debugging and language servers still run on the host.

### Editing and running projects

- Click a conflict in **Source Control → Merge Changes**. Compare Current and Incoming, inspect Base for diff3 markers, edit Result and choose **Apply Resolution**. **Save and Finish** checks for remaining markers. Stage separately.
- Open an `.ipynb` file and choose **File → Open Notebook Editor → Run Cell**. Confirm local execution only for trusted Python code. **Apply Cell** keeps the result in the document. Save with Ctrl+S after closing the editor. The Python kernel persists between cells until shutdown or close. Install `jupyter_client` and `ipykernel` in your Python environment and set `VSRUSTIUM_JUPYTER_PYTHON` to that interpreter if different from `python3`. Execution is limited to 120 seconds and 32 KiB of text output per cell.
- On Linux, **File → Open Remote Folder** uses SSHFS. Enter `user@host` and an absolute remote path, then choose **Mount and open folder**. Requires FUSE, sshfs, fusermount3, a verified host key and noninteractive SSH authentication. Saves update remote files. Tools run locally. Hot exit stays disabled until disconnect. Save changes before switching. **Terminal → New SSH Terminal** also works independently.
- Use **Extensions → More Actions → Install from Folder** for declarative packages. For trusted unpacked CommonJS extensions, choose **Run Local Node Extension** and confirm the folder. Registered commands appear under **Extension** in the Command Palette. Use **Extensions: Stop Extension Host** to stop the process. Requires Node.js 20+ on PATH. The host supports one extension per window, command registration, messages, workspace folders, active editor snapshots up to 2 MiB and one edit transaction per command. Webviews and full VS Code API compatibility remain unavailable.

**Trust warning** Both Node extensions and Python cells execute locally with your account permissions, including access to files and the network. Only open trusted remote projects.

## Daily workflow in 0.1.6

- **Ctrl+R** filters recent workspace folders. **Ctrl+Shift+T** reopens the most recently closed file from disk at its previous cursor position. This history holds 32 paths and skips missing or already open files.
- Set `"window.restoreWindows": "one"` in user settings to reopen your latest local folder on startup. A command-line path takes priority. Use `--new-window` to skip automatic folder selection.
- Only one window can own recovery for a workspace. A second window prompts before closing dirty files. Reopen that window after closing the first to take over recovery.

### Custom themes

Choose **File → Preferences → Import Color Theme** or search for **Import Color Theme** in the Command Palette. Select a self-contained VS Code JSON or JSONC theme up to 4 MiB. VSRustium copies the theme to its local extension directory. Choose a unique name. For themes with relative includes, use a complete declarative extension folder instead.

Try [Borealis](https://github.com/pon4ikisdonut/VSRustium/blob/v0.1.6/docs/themes/Borealis.json). Switch themes with **Ctrl+K Ctrl+T** or the Settings dropdown.

![Borealis theme in VSRustium](docs/themes/Borealis.png)

Use the Settings JSON editor to override individual workbench colors. Global values apply first, then the active theme's exact name takes precedence.

```json
{
  "workbench.colorCustomizations": {
    "editorCursor.foreground": "#ffb454",
    "[Borealis]": {
      "editor.background": "#101d26",
      "tab.activeBorderTop": "#68e5c4"
    }
  }
}
```

## What you can do

- **Navigate a project.** Open a folder, reveal the active file in Explorer, browse symbols in Outline and see file history in Git Timeline. In Quick Open, type a filename followed by `:line:column` to jump to a location. Use `>` for commands, `@` for document symbols, `:` for a line number or `edt ` for open tabs.
- **Edit code.** Use multiple cursors, folding, soft wrap, bracket matching, snippets and grouped undo. The minimap previews the document. The overview ruler marks search hits, changes and diagnostics. The status bar lets you change indentation, language mode, UTF-8 BOM and line endings.
- **Search and replace.** Search the current file or the workspace with case, whole-word and regular expression options. Preview workspace replacements before applying Replace All. VSRustium checks for changes to files since the preview.
- **Work with Git.** Review side-by-side diffs and inline blame, stage or discard changes, commit or amend, switch branches, stash, fetch, pull and push using the local Git CLI.
- **Run commands.** Open multiple PTY terminals, split a terminal or maximize the panel. Filter Problems, Output and Debug Console entries.
- **Recover edits.** Unsaved edits and local history are stored unencrypted in the app data directory. To disable them, set `"files.hotExit": "off"` and `"workbench.localHistory.enabled": false` in user settings and restart. Existing backups remain on disk.
- **Customize the workbench.** VSRustium has ten built-in themes, including Midnight Tide, Ember, Orchid, Parchment, Glacier and High Contrast Light. Preview with the arrow keys in the theme picker and press Esc to cancel. The Extensions view reads manifests and can optionally inspect `~/.vscode/extensions`.

Files over 512 KiB use viewport-based syntax highlighting and a sampled minimap.

## Language servers and debugging

VSRustium discovers these optional language servers on `PATH` and communicates over stdio.

| Language | Executable |
| --- | --- |
| Rust | `rust-analyzer` |
| JavaScript and TypeScript, including JSX and TSX | `typescript-language-server` |
| Python | `pyright-langserver` |
| Go | `gopls` |
| C and C++ | `clangd` |

Depending on the server, the editor supports diagnostics, hover, completion, parameter hints, definitions, references, rename, quick fixes, document symbols and formatting. Tree-sitter highlighting works independently of language servers.

For debugging, install `lldb-dap` or `debugpy-adapter` on `PATH`. In Run and Debug, enter a program manually or select a profile. On `dev`, profiles come from each folder's `.vscode/launch.json` and the saved workspace's `launch` object. Press `F5`, review the resolved program, arguments, working directory and environment, then choose **Trust and Start**. A changed target needs a new review. Set breakpoints, step through code, inspect the stack and variables, or evaluate expressions in the Debug Console. Compound launches, attach and `preLaunchTask` remain unsupported.

For example, this JSONC profile launches the current Python file and pauses at entry.

```jsonc
{
  "configurations": [
    {
      "name": "Current Python file",
      "type": "debugpy",
      "request": "launch",
      "program": "${file}",
      "stopOnEntry": true
    }
  ]
}
```

Debugging supports local launch requests over stdio. Attach, TCP adapters, task expansion and external consoles are unsupported.

## Prerequisites

- **Rust toolchain:** stable `rustc`/`cargo` (minimum Rust 1.91)
- **`git`:** required on `PATH` for Source Control features
- **Python 3:** the LSP and DAP integration tests invoke `python3` for mock servers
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
cargo build --locked --release -p vsr-app
./target/release/vsr-app /path/to/project
```

### Debian package

Run `make deb` on the target Linux distribution to match its system libraries. Packaging requires Python 3.11 or newer, GNU binutils, tar and gzip. The command builds the optimized binary and writes `target/deb/vsrustium_<version>_<arch>.deb` with a desktop entry, icon and licenses.

### Workbench snapshots

From the repository root, run the example on a graphical display. It captures the application framebuffer as a PNG.

```bash
cargo run -p vsr-app --example workbench_snapshot -- /tmp/editor.png editor
cargo run -p vsr-app --example workbench_snapshot -- /tmp/search.png search 640 420
```

The optional width and height default to 1360 × 840. Available views include `editor`, `welcome`, `find`, `panel`, `palette`, `quick`, `search`, `scm`, `debug`, `settings` and `extensions`.

### Developer Checks (`Makefile`)

Use a fresh absolute directory in `VSRUSTIUM_USER_DATA_DIR` to keep test settings, extensions, recovery files and caches separate from your everyday profile. For example, in PowerShell run `$env:VSRUSTIUM_USER_DATA_DIR = Join-Path $env:TEMP ([guid]::NewGuid().ToString())` before testing. Relative paths are ignored.

```bash
make fmt             # cargo fmt --all -- --check
make lint            # cargo clippy --workspace --all-targets -- -D warnings
make test            # cargo test --workspace
make check-features  # independent cargo check -p <crate> for every crate
make smoke           # run --version and --smoke-test
make release         # build optimized vsr-app binary
```

---

## Configuration and paths

Open Settings with `Ctrl+,`, choose a scope, edit the controls or the JSONC document and press `Ctrl+S`. In a single folder, `.vscode/settings.json` overrides user settings. For a saved workspace, choose **Workspace** to edit the `settings` object in the `.code-workspace` file. Select a folder to change its editor options and whitespace rules. Folder settings apply to files in that folder, including the destination of Save As. They cannot select a theme, terminal or update policy for the whole window.

Auto Save defaults to `off`. Set `files.autoSave` to `afterDelay`, `onFocusChange` or `onWindowChange`. The delay defaults to 1000 ms and is controlled by `files.autoSaveDelay`. Auto Save skips untitled documents and stops if a file has changed on disk.

Press `Ctrl+K Ctrl+S` to edit your keybindings in JSONC. Saving a valid file reloads the bindings immediately. Invalid JSONC leaves your previous bindings active.

VSRustium uses platform directories. These are the default Linux paths.

| Purpose | Path |
| --- | --- |
| User settings | `~/.config/vsrustium/User/settings.json` |
| Keybindings, including `when` conditions | `~/.config/vsrustium/User/keybindings.json` |
| Snippets | `~/.config/vsrustium/User/snippets/` |
| Extensions | `~/.local/share/vsrustium/extensions/` |
| Recent folders | `~/.local/share/vsrustium/recent_workspaces.json` |
| Cache | `~/.cache/vsrustium/` |

The Settings editor can detect the VS Code user settings file at `~/.config/Code/User/settings.json` for read-only access.

Place `.json` or `.code-snippets` files in the snippets directory before starting the editor. Type a snippet prefix and press `Tab` to expand it. Use `Tab` and `Shift+Tab` to move between fields. Repeated field indices share edits and undo. Nested placeholder defaults appear as plain text.

## Keyboard shortcuts

| Action | Default shortcut |
| --- | --- |
| Command Palette | `Ctrl+Shift+P` / `F1` |
| Open keyboard shortcuts (JSONC) | `Ctrl+K Ctrl+S` |
| Quick Open | `Ctrl+P` |
| Go to line / document symbol | `Ctrl+G` / `Ctrl+Shift+O` |
| Build task picker | `Ctrl+Shift+B` |
| Markdown preview | `Ctrl+Shift+V` |
| Settings / color theme | `Ctrl+,` / `Ctrl+K Ctrl+T` |
| Toggle sidebar / bottom panel | `Ctrl+B` / `Ctrl+J` |
| Explorer / Search / Source Control | `Ctrl+Shift+E` / `Ctrl+Shift+F` / `Ctrl+Shift+G` |
| Run and Debug / Extensions / Problems | `Ctrl+Shift+D` / `Ctrl+Shift+X` / `Ctrl+Shift+M` |
| Save / save all | `Ctrl+S` / `Ctrl+K S` |
| Find / replace in editor | `Ctrl+F` / `Ctrl+H` |
| Toggle line / block comment | `Ctrl+/` / `Ctrl+Shift+A` |
| Delete / select line | `Ctrl+Shift+K` / `Ctrl+L` |
| Insert line below / above | `Ctrl+Enter` / `Ctrl+Shift+Enter` |
| Undo / redo | `Ctrl+Z` / `Ctrl+Y` |
| Completion / parameter hints | `Ctrl+Space` / `Ctrl+Shift+Space` |
| Definition / references / rename | `F12` / `Shift+F12` / `F2` |
| Quick fix / format document | `Ctrl+.` / `Shift+Alt+F` |
| Toggle terminal / new terminal | `` Ctrl+` `` / `` Ctrl+Shift+` `` |
| Terminal copy / paste | `Ctrl+Shift+C` / `Ctrl+Shift+V` |
| Start or continue debugging / stop | `F5` / `Shift+F5` |
| Toggle breakpoint | `F9` |
| Step over / into / out | `F10` / `F11` / `Shift+F11` |
| Full screen outside a debug session | `F11` |

## CI

[GitHub Actions](.github/workflows/ci.yml) checks pushes and pull requests to `dev` and `main`. Linux checks formatting, Clippy, workspace tests, each crate independently, packaging fixtures and the headless CLI. A separate Linux job checks the minimum Rust version. macOS and Windows check all targets, run tests and exercise the CLI.

A `[BUILD]` marker in the head commit of a branch push, a version tag or a manual CI run requests packages. Both build jobs use the same checked-in Cargo version and Git commit. Neither waits for macOS. The Windows job checks the portable ZIP and its SHA-256. The Linux job builds on Debian 12, checks the extracted Debian executable and builds the Arch/Artix package in a disposable Arch container. Its PKGBUILD pins the checksum of that exact Debian package. Release artifacts include the commit in their names. Publishing a stable release is a separate maintainer action.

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
| `vsr-config` | JSONC `settings.json` parser with unknown-key preservation and explicit omitted/`null`/supplied partial update semantics; ten built-in themes plus external theme JSON loader; `keybindings.json` and snippet parsers. |
| `vsr-editor` | `ropey::Rope`-backed `TextBuffer`, incremental UTF-8 byte decoder, grouped undo/redo transactions, multi-cursor selections, bracket pair matching, find/replace (literal/case/word/regex), code folding ranges, `EditorDocument`. |
| `vsr-syntax` | `tree-sitter` 0.25 syntax highlighting engine (Rust, JS/JSX, TS/TSX, JSON/JSONC, Python, HTML, CSS, TOML, Go, C, C++, Bash/Shell, YAML) with incremental `InputEdit` reparsing, safe UTF-8 boundaries, nested capture precedence, viewport range queries, and lexical fallback (SQL, Markdown, PlainText). |
| `vsr-workspace` | Lazy sorted file explorer tree, `globset` `files.exclude` matching, OS-locked atomic file writes (`fs2`), parallel workspace search (`ignore` + `rayon`), `notify` filesystem watcher, recent folders persistence. |
| `vsr-git` | Non-blocking `git` subprocess service (no shell invocation, no `libgit2`/`openssl-sys` dependency): repo discovery, `porcelain=v2 -z` status, stage/unstage/discard/commit, branches, log, unified diffs, and editor gutter diff marks. |
| `vsr-terminal` | Real PTY shell sessions via `portable-pty` parsed with `vt100` (256-color/RGB cells, cursor, resize, clean shutdown) managed in multi-tab `TerminalManager`. |
| `vsr-lsp` | LSP client and DAP sessions over stdio, server and adapter discovery, and a scanner for local VS Code extension manifests. |
| `vsr-app` | GPU-accelerated `eframe`/`egui` workbench with a Dark Modern layout, virtualized code editor viewport, gutter, minimap, overlays, integrated terminal panel, and headless `--smoke-test` CLI flag. |

---

## License and credits

VSRustium is licensed under the [MIT License](LICENSE) © 2026 pon4ikisdonut.

The bundled workbench glyphs use Microsoft Codicons under [CC BY 4.0](crates/vsr-app/assets/LICENSE-codicons). File icons use Jesse Weed’s [Seti UI](crates/vsr-app/assets/LICENSE-seti) and Microsoft’s [VS Code Seti theme](crates/vsr-app/assets/LICENSE-vscode) under MIT. See the [asset notices](crates/vsr-app/assets/NOTICE.md) for attribution and font conversion details.

Visual Studio Code is a trademark of Microsoft Corporation. VSRustium is an independent open-source project.
