# Changelog

## [Unreleased](https://github.com/pon4ikisdonut/VSRustium/compare/v0.1.6...dev)

- Build Linux and Windows packages from a single checked-in version and commit. Ordinary dev pushes run checks without a release build. Packaging no longer pushes a version change.
- Check for stable VSRustium releases in the background or from Help. Review notes, defer or skip a release, or open its official page. The editor does not replace binaries.
- Set an absolute `VSRUSTIUM_USER_DATA_DIR` to run a separate test or portable profile. Rust sources now check out with the line endings required by rustfmt on Windows.
- Pick tasks from every folder or the saved workspace. Resolve named variables, check the preview and authorize an individual run. Reopen the picker if its input changes.
- Select folder-qualified launch configurations, including those in a saved workspace. Review and approve the resolved program before launching it.
- Open and save local JSONC `.code-workspace` files. Browse, watch, search and replace across named folders.
- Edit workspace and per-folder settings separately. Apply indentation, display and whitespace rules to each file using its own folder.
- Switch repositories in Source Control. Keep drafts, branches and changes separate. Files with the same relative path in two repositories now open separate diff tabs. Failed commits keep the message.
- Discover and run Cargo, unittest and pytest tests in a tree. Track Cargo targets independently, run groups, repeat failures, jump to sources and see test diagnostics alongside language server errors.
- Discover JavaScript and TypeScript tests statically and run files, groups or individual examples through Node's built-in test runner.
- Search Open VSX and install extensions from the registry or local VSIX files in the background. Running extension code requires a separate action.
- Check Open VSX package hashes, review newer versions, disable or enable local extensions, and uninstall with confirmation. A failed replacement attempts to restore the previous package.
- Browse project recommendations from each folder and the saved workspace, see the source of each ID and choose which ones to look up on Open VSX.
- Create a Dev Container configuration and use the CLI to start or rebuild containers, run lifecycle commands and open terminals. Test Explorer can run inside an existing container.
- Inspect matching Docker containers and published ports, stop and restart a project container, and pin terminals and opted-in test runs to its ID. Changing the selection clears test results and trust.

See [usage and limitations](README.md#new-on-dev-since-016) for the scope of each workflow.

## [0.1.6](https://github.com/pon4ikisdonut/VSRustium/compare/v0.1.5...v0.1.6) — 2026-12-27

### Daily editing

- Press `Ctrl+R` to search recent projects. Enable `"window.restoreWindows": "one"` to reopen the last local folder at startup. Use `--new-window` to skip automatic folder selection.
- Press `Ctrl+Shift+T` to reopen a closed file at its previous cursor position. The editor remembers up to 32 paths and reads the current contents from disk.
- **Save All** now asks where to save each untitled file during quit. Cancelling or encountering a write error stops the exit.
- Only one window can write a workspace recovery file. Other windows prompt before closing unsaved files. Reopen a second window to take over recovery after closing the first.

### Themes

- Select **File → Preferences → Import Color Theme** to import a self-contained VS Code JSON or JSONC theme up to 4 MiB. Imported themes appear in Settings and the theme picker.
- Set global and theme-specific colors in `workbench.colorCustomizations`. Try the [Borealis theme](https://github.com/pon4ikisdonut/VSRustium/blob/v0.1.6/docs/themes/Borealis.json).
- Invalid non-ASCII hex colors no longer crash the color parser.

### Downloads

- Windows x64 now has an automated portable ZIP build with a separate SHA-256 file. Extract the archive and run `vsr-app.exe`.
- Linux x86-64 downloads include the standalone binary, Debian package, Arch/Artix package, PKGBUILD and SHA256SUMS. The Linux binaries require glibc 2.43 or newer.

### Readiness

Estimated non-AI workflow coverage is **52.5%**, up from 50%. Settings and shortcuts now qualify for everyday use with startup preferences, color overrides and editable JSONC keybindings. On the same 20-workflow checklist, seven workflows earn full credit, seven earn half credit and six remain missing. Multi-root workspaces, Settings Sync, profiles, Test Explorer, Marketplace installation and Dev Containers are still missing. Extension and remote support remain partial.

## [0.1.5](https://github.com/pon4ikisdonut/VSRustium/compare/v0.1.4...v0.1.5) — 2026-12-27

### Project readiness

**Estimated readiness against our non-AI VS Code checklist is about 50%.** This is a maintainer estimate across 20 equally weighted workflows. A working everyday workflow earns one point, partial support earns half a point and missing support earns zero. The total is 6 + 8 × 0.5 = 10 out of 20. This score measures breadth. It does not measure reliability, visual fidelity or the percentage of compatible VS Code extensions.

| Status | Workflows |
| --- | --- |
| Usable for everyday work · 6 | Single-folder navigation, text editing, workspace search and replace, local Git operations, integrated terminals, theme switching |
| Partial · 8 | Settings and shortcuts, language intelligence, debugging, build tasks, conflict resolution, extension execution, notebooks, remote editing |
| Missing · 6 | Multi-root workspaces, Settings Sync, profiles, Test Explorer, Marketplace installation, Dev Containers |

The score excludes AI features by design. A workflow can be useful while still missing advanced commands. For example, the debugger launches local programs but cannot attach to an existing process.

### Added and improved

- Resolve Git conflicts in an editable result pane. Compare both inputs and the diff3 base when available. Undo individual resolutions. Save and Finish checks for conflict markers and leaves staging to you.
- Run Python notebook cells in a persistent local kernel. Apply Cell keeps the edited source and output in the open document. Requires Python with `jupyter_client` and `ipykernel`. Text output is capped at 32 KiB and execution at 120 seconds per cell. Rich outputs and non-Python kernels are missing.
- Install declarative extensions from folders. Run one trusted CommonJS extension per window with Node.js 20+. The host supports registered commands, messages and active editor snapshots up to 2 MiB with one edit transaction per command. Webviews and full VS Code API compatibility are missing.
- Open an SSH terminal or mount a remote folder with SSHFS on Linux. Saves write to the remote folder. Tools still run locally. Hot exit is disabled while mounted. End-to-end mounting remains unverified because FUSE denied the test mount.
- Use HTML attributes and Unicode text in Emmet, preview Markdown tables and toggle breadcrumbs and local history in Settings.
- Tasks now merge workspace defaults, platform-specific overrides and environment variables. Task dependencies and problem matchers are still missing.

### Fixes and installation

- Convert Windows drive and UNC paths before loading CommonJS modules.
- Linux x86-64 packages require glibc 2.43 or newer. Choose the standalone binary, the Debian package or the Arch/Artix package. PKGBUILD and SHA256SUMS are included.

**Security** Python cells and Node extensions run locally with your account permissions. Only approve trusted code. Use SSHFS with a verified host key and noninteractive SSH authentication.

## [0.1.4](https://github.com/pon4ikisdonut/VSRustium/compare/v0.1.3...v0.1.4) — 2026-12-27

### Themes

- Choose from ten built-in themes. New choices include Midnight Tide, Ember, Orchid, Parchment, Glacier and Default High Contrast Light.
- Press `Ctrl+K Ctrl+T`, preview with the arrow keys and press Esc to cancel. Confirming a theme preserves comments in JSONC settings.

### Editing and recovery

- Restore open tabs, cursors, split views and unsaved edits after restarting. If the file changed on disk, recover the edits in a separate unsaved tab.
- Use **Local History** in the Command Palette to open a previous version as an unsaved copy. History keeps up to 20 versions per file for UTF-8 files up to 1 MiB.
- Preview Markdown with `Ctrl+Shift+V` for documents up to 128 KiB. Links and images remain plain text.
- Expand HTML abbreviations with **Emmet: Expand Abbreviation**. Supports tags, IDs, classes, children, siblings and repetition.

### Tasks

- Run shell and process tasks from `.vscode/tasks.json` through the Terminal menu. Press `Ctrl+Shift+B` to select a build task and review the command before running it. Task chains, custom shells and platform overrides are still unsupported.

### Storage and installation

Recovery and history are enabled by default and store unencrypted copies in the application data directory. To disable them, set `"files.hotExit": "off"` and `"workbench.localHistory.enabled": false` and restart. Existing backups remain on disk. Multiple windows sharing a workspace can replace each other's recovery data.

These Linux x86-64 builds require **glibc 2.43 or newer**. The downloads include the standalone binary, Debian package, Arch/Artix package, PKGBUILD and SHA256SUMS.
