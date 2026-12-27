# Changelog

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
