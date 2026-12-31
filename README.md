# VSRustium

**The VS Code experience, rebuilt in Rust.**

VSRustium is an independent, native reimplementation of the VS Code workbench and editor. It opens straight into a familiar Dark Modern workspace with the Explorer on the left, tabs and breadcrumbs above your code, and a terminal one shortcut away. No Electron, no bundled Node.js, no AI chat or Copilot.

Illustrated guides for portable builds are available for [stable 0.2.4](https://github.com/pon4ikisdonut/VSRustium/blob/v0.2.4/README.md) and [the development branch](https://github.com/pon4ikisdonut/VSRustium/blob/dev/README.md).

![VSRustium editing its own Rust source on Windows with Sticky Scroll](docs/workbench.png)

[Latest stable release](https://github.com/pon4ikisdonut/VSRustium/releases/latest) · [Changelog](CHANGELOG.md) · [Readiness and known gaps](#how-close-is-it-to-vs-code) · [Performance](docs/PERFORMANCE.md)

## Windows x64 portable builds

Download the [Windows x64 ZIP](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.4/vsrustium-0.2.4-windows-x86_64.zip) and its [SHA-256 checksum](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.4/vsrustium-0.2.4-windows-x86_64.zip.sha256). Extract the ZIP and launch `vsr-app.exe`. The ZIP uses the Microsoft Visual C++ x64 runtime, including `VCRUNTIME140.dll`. Settings and recovery files use your Windows user profile. Verify the download with `Get-FileHash .\vsrustium-0.2.4-windows-x86_64.zip -Algorithm SHA256` and compare the result with the checksum before extracting.

For development snapshots, select a [packaging run on dev](https://github.com/pon4ikisdonut/VSRustium/actions/workflows/ci.yml?query=branch%3Adev) and look for the Windows x86_64 artifact with the version and commit in its name. Download the artifact while signed in to GitHub. Extract the artifact and then the portable ZIP inside it. Regular checks do not create an archive.

## Install on Linux

Choose a Linux file from [VSRustium 0.2.4](https://github.com/pon4ikisdonut/VSRustium/releases/tag/v0.2.4). These builds target x86-64 with glibc 2.36 or newer. Save `SHA256SUMS` in the same directory and run `sha256sum --ignore-missing --check SHA256SUMS`. Check that your chosen file reports `OK` before running it.

**Arch Linux and Artix Linux**

```sh
sudo pacman -U ./vsrustium-0.2.4-1-x86_64.pkg.tar.zst
```

**Debian and Ubuntu**

```sh
sudo apt install ./vsrustium_0.2.4_amd64.deb
```

Run `vsr-app .` in your project directory. For the standalone binary, run `chmod +x vsr-app` once and launch it with `./vsr-app .`. To rebuild the Arch package, download `PKGBUILD` from the same release and run `makepkg` in a fresh directory as an ordinary user.

**AppImage**

```sh
chmod +x vsrustium-0.2.4-x86_64.AppImage
./vsrustium-0.2.4-x86_64.AppImage .
```

If FUSE is unavailable, use `./vsrustium-0.2.4-x86_64.AppImage --appimage-extract-and-run .`. The desktop still requires a graphical session and the system graphics libraries.

## Install on macOS

Download the [Apple Silicon ZIP](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.4/vsrustium-0.2.4-macos-arm64.zip) or [Intel ZIP](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.4/vsrustium-0.2.4-macos-x86_64.zip) and its matching `.sha256` file. Run `shasum -a 256 -c vsrustium-0.2.4-macos-arm64.zip.sha256` in Downloads, substituting `x86_64` for Intel. Extract the archive and move VSRustium.app to Applications. These builds are ad hoc signed. Gatekeeper may block launch because they lack Apple notarization.

## Build on macOS

These steps build the v0.2.4 desktop executable for Apple Silicon or Intel. Use a native Terminal session. On Apple Silicon, `uname -m` should print `arm64`. On Intel it should print `x86_64`.

**1. Install the build tools.** If the Xcode Command Line Tools are missing, run the following command and finish the installer before continuing.

```sh
xcode-select --install
```

**2. Install Rust.** Use [rustup](https://rustup.rs/) and accept the default stable toolchain. If you already have Rust 1.91 or newer, skip the installation.

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"
```

**3. Build and verify the release.** Run these commands in the same Terminal window. To build the latest development version instead, replace `--branch v0.2.4` with `--branch dev`.

```sh
rustc --version
git clone --branch v0.2.4 https://github.com/pon4ikisdonut/VSRustium.git
cd VSRustium
cargo build --locked --release -p vsr-app
./target/release/vsr-app --version
./target/release/vsr-app --smoke-test
```

Expect `VSRustium 0.2.4` and a line starting with `OK`. If you set `CARGO_TARGET_DIR`, use that directory in place of `target`.

**4. Launch the editor.** The build produces a native executable. It does not create a signed `.app` bundle or a `.dmg` installer. Run the following to open the cloned repository, or replace `.` with the path to another project.

```sh
./target/release/vsr-app .
```

## How close is it to VS Code?

The interface is drawn with Rust’s `egui` and `eframe`. The text editor uses a Ropey buffer and Tree-sitter syntax highlighting. Familiar shortcuts, JSONC configuration, local Git, terminals, language servers and debugging work today. Some language servers require their own runtimes.

**Estimated non-AI workflow coverage is 70% in 0.2.4.** The [20-workflow checklist](docs/PARITY.md) gives one point for an everyday workflow, half a point for partial support and zero for a prototype or missing workflow. The total is 8 + 12 × 0.5 = 14 out of 20. Version 0.2.3 scored 67.5%. The [main snapshot at 8cc3c02](https://github.com/pon4ikisdonut/VSRustium/tree/8cc3c0207b73d0568d621c034add1356ca54c346) scored 62.5% and release 0.1.6 scored 52.5%. The estimate measures breadth. It cannot predict extension compatibility, reliability or visual fidelity.

| Status | Workflows |
| --- | --- |
| Usable for everyday work · 8 | Single-folder navigation, local multi-root workspaces, text editing, workspace search and replace, local Git operations, integrated terminals, theme switching, settings and shortcuts |
| Partial · 12 | Language intelligence, debugging, build tasks, conflict resolution, extension execution, notebooks, remote editing, Test Explorer, Marketplace installation, Dev Containers, profiles, manual settings sync |

**Why the score changed.** In a saved local workspace, Quick Open distinguished two files named `main.txt` by their folder names. Switching with Ctrl+Tab and saving changed only the intended file. Folder-specific settings, search, repository selection, reordering and Save As also passed regression checks. Roots must be local and non-overlapping. Renaming a folder label does not rewrite task variables.

Profiles, selective settings sync, and a limited extension test adapter API are included in 0.2.4. Cloud sync, remote extension execution, arbitrary editor groups and webviews remain missing. See the [roadmap](TODO.md) for acceptance criteria.

### Try the development build

The version string still reads 0.2.4. Use the commit in the [Actions artifact name](https://github.com/pon4ikisdonut/VSRustium/actions/workflows/ci.yml?query=branch%3Adev) to identify a development build. The [stable guide](https://github.com/pon4ikisdonut/VSRustium/blob/v0.2.4/README.md) matches the published packages. The [Unreleased section](CHANGELOG.md#unreleased) lists additions since then, including implementation and type navigation, staging a single resolution, background task readiness, editor group controls, Node tests on save and Docker startup logs.

#### Find a command or explore a folder

Press `F1` and type `fold`. **View: Fold** comes before **Fold All** and commands containing the word “folder”. Move to the first line of a block, run the command, then run **View: Unfold**. You can also search by command ID.

In Explorer, use `Tab` or `Shift+Tab` to move between the file tree and section headers. On a header, press `↑` or `↓` to choose another section, `→` to open it and `←` to collapse it. `Enter` and `Space` toggle the section. `Esc` returns to the editor. If a folder path in a tab is too long to display in full, the label keeps the part that distinguishes it from the other tabs.

![A Rust project in the dev build with Explorer, breadcrumbs, indentation guides and the minimap](docs/workbench-modern.png)

#### Open another file beside a draft

With a text editor active, press `Ctrl+P` and type a file name or path. Add a location such as `models/main.rs:2:21`. Press `Alt+Enter` or click the split icon on that row. The original editor stays in place. If two groups are already open, the other group shows the result and its previous tab stays open. A stacked pair keeps its orientation. Enter alone opens normally.

Quick Open highlights matches in the file name and path. In the Command Palette, the gear on a built-in command opens Keyboard Shortcuts. Use `Ctrl+Home` or `Ctrl+End` to reach the first or last result. Home and End still move within the query.

By default, matching tab names show enough of the parent path to tell them apart. In User Settings, look up `workbench.editor.labelFormat`. Choose `short` for the immediate parent, `medium` for the workspace-relative directory or `long` for the full directory. Hover over a shortened tab to check its path.

![A recovered two-column session with an unsaved src/main.rs, models/main.rs and Test Explorer moved above Search](docs/open-beside.png)

#### Arrange the Activity Bar and scrollbars

Drag a built-in view icon up or down. Right-click the bar to pin or hide a view, or choose **Reset Activity Bar**. At least one built-in view stays pinned. A command can temporarily reveal a hidden view. Hot Exit keeps this layout with the workspace when the window owns its session. An extension view is available only while its host provides it.

In Settings, search for `editor.scrollbar.vertical` or `editor.scrollbar.horizontal`. Each accepts `auto`, `visible` or `hidden`. Automatic sliders appear during interaction and fade when idle. Hiding them leaves wheel and keyboard scrolling available. Set `editor.minimap.showSlider` to `always` or `mouseover`. Each editor group uses the settings of its file.

#### Use the language server’s completion range

With one cursor in a source file, press `Ctrl+Space`. The list opens near the cursor and can show a type or other detail. Match against the text supplied by the server, which can differ from the label. With a normal text edit, `Enter` or `Tab` applies the server’s range. If the server supplies separate insert and replace ranges, `Enter` keeps the suffix and `Shift+Enter` replaces it. Use `Esc` to leave the file alone. Complex edits such as automatic imports and snippet expansion in these results remain unsupported.

![clangd proposes the integer orbitRadius after a Unicode comment](docs/completion-edit.png)

#### Run a test from the editor

In **Testing**, choose a local provider, check the folder before trusting it and discover the tests. In the saved file, click the play icon beside a definition to run that test. The result appears there and in **History**. The editor keeps your selection. For a parameterized pytest function, the button runs all discovered cases at that definition. Editing the file hides the buttons. Save and discover again if the list has changed.

![A failed node:test case and a successful one after separate runs, with text still selected](docs/run-from-gutter.png)

Right-click the failed result in the gutter to inspect the error without running the test again. **Open Run #1**, for example, opens the first run even if a different test just passed in run #2. The link needs the original result in this window’s history.

![The failing beta test links to run 1 while the last run passed alpha](docs/failure-peek.png)

In one local folder, choose **Extension adapter → Installed extensions…** to review an enabled CommonJS package from the current profile. Loading the package runs its extension code. A separate trust decision allows Test Explorer to run tests. You can still select a folder with **Load Extension…**.

For **Extension adapter**, a controller with up to 128 tests in one saved local file up to 1 MiB can repeat a reviewed selection. Choose the group or test, click **Continuous Run…**, review the folder, extension, profile and tests, then choose **Enable on Save**. Keep the file and Testing open. A manual save of changes asks the extension to discover again and runs only the approved selection if the catalog still matches. Auto Save never triggers it. A changed catalog requires another review.

#### Rearrange cells and terminals

- In the notebook source editor, place one cursor without a selection and choose **Cells → Split Cell** or press `Ctrl+K` followed by `Ctrl+Shift+\`. In **Cells**, join with the next cell using `Ctrl+Alt+J` or the previous one using `Ctrl+Alt+Shift+J`. Join keeps the first ID. Use the same cell type and clear outputs separately. The editor refuses edits that would discard protected data. Each operation takes one Undo.
- Focus a split terminal and use `Alt` with an arrow key (`Cmd+Alt` on macOS) to change panes. Use **Switch Terminal...** to filter by name or `#number`. **Unsplit Terminal** moves the active pane to its own tab and keeps its shell running. Check the target before confirming **Kill Active Terminal...**.

#### Inspect extension output

An approved local Node extension can use `window.createOutputChannel`. Choose **Output** and switch between VSRustium and the extension’s named channels. Filtering and clearing let you inspect one channel without clearing another. Each host can keep up to eight channels in memory, with up to 64 KiB and 2,048 lines per channel. This supports plain text from successful activation and commands. The [example extension](crates/vsr-app/src/host/output/fixture) has separate **Append Reading** and **Show Report** commands.

#### Select items in an extension tree

Open a registered tree in **Extension Views**. Select a row or use its disclosure arrow. Extensions can observe single selection, expansion and collapse with `window.createTreeView`. A row’s command requires **Run…** followed by **Run Command**. The [tree fixture](crates/vsr-app/src/host/trees/fixture) demonstrates selection, refresh and disposal. Multiple selection is unsupported.

### Workflows in 0.2.4 and dev

#### Complete a word

With an approved language server, press **Ctrl+Space**. Plain-text suggestions matching the typed prefix appear first, then follow the server’s sort order. An exact prefix is inserted only once. Replies for an older document revision or cursor position are discarded. Complex completion edits and automatic imports remain limited.

#### Choose a recent project

On Welcome, pin a folder or workspace to keep it near the top. **More...** or `Ctrl+R` opens the searchable list. Hover over a shortened path to check the full location. **Remove from Recently Opened** forgets a recent entry and leaves its files on disk. A second window can update the list without losing a pin saved by the first.

#### Work with two projects

1. In a workspace with two or more folders, right-click a top-level folder and choose **Move Folder Up** or **Move Folder Down**. In longer lists, use **Move Folder to Top** or **Move Folder to Bottom**. Save the workspace to keep that order. The command center shows the workspace name.
2. With a file open, press `Ctrl+Shift+.` to search within its folder, or click a directory in the breadcrumb bar. In an empty search field, use Left and Right to walk along the path. Backspace returns to all files. Enter `main.rs:12:3` to jump to a location. Folder names with special characters work as literal paths. To see where you are in a function, follow the symbols after the filename. Click a symbol to open the file's symbol list at that entry. `breadcrumbs.filePath` and `breadcrumbs.symbolPath` each accept `on`, `last` or `off`. Set `breadcrumbs.icons` to `false` to hide the icons. Symbol breadcrumbs need a current syntax tree or Outline and enough room in the bar.
3. Drag a tab to the left or right edge to create two columns, or to the middle of the top or bottom edge to stack the editors. With two editors open, drag between them to swap. Escape cancels the drag. You can keep two groups open. Choose **Pin Editor** from the tab menu to keep a tab at the start of their shared strip. Bulk close and middle-click skip pinned tabs. The close button and `Ctrl+W` still work. Session recovery remembers pins on restored files.
4. Select a repository in Source Control. Click its branch in the sidebar or status bar to search local and cached branches. For **Create New Branch…**, check the directory and starting commit before **Create and Switch**. For **Track origin/name…**, review both commits and choose **Track and Switch**. This creates a local branch from the cached commit without fetching. Tracking requires a clean local worktree, a conventional fetch mapping and a free local name. Save drafts in that repository before switching branches.
5. The merge editor recognizes labeled Git conflict markers from 3 to 128 characters wide. Review any partial block before accepting a merge.
6. Hold `Ctrl` and press `Tab` to cycle through recently used editors. Add `Shift` to reverse direction. The list shows folder names and a dot for unsaved changes. Release `Ctrl` to switch or press `Esc` to stay in the current editor. Browsing the list does not trigger a focus-change save. Use the physical Control key on macOS too.

#### Open a file in one workspace folder

Choose **Go → Quick Open in Workspace Folder...**. Type a folder name or part of its path. Select the folder and press Enter. Now type the filename, optionally followed by `:line:column`. This works even when no file is open. If two folders have the same name, check their paths before choosing. Press Backspace in the empty filename field to search the whole workspace.

#### Stage part of a file

Save the file and open it under **Changes** in Source Control. Select **Stage Hunk** beside a group of changed lines. The other groups stay in the working tree. Open the file under **Staged Changes** and use **Unstage Hunk** to put just that group back. Both inline and side-by-side comparisons refresh after the operation.

The buttons require the active repository and a saved, tracked text file. They support ordinary non-executable files up to 512 KiB per version, with a final newline and consistent line endings. A stale comparison, custom filters, renames, conflicts or an unsupported index layout can disable the action. Refresh and check the new diff before trying again.

#### Choose file icons

Run **Preferences: File Icon Theme** and choose **Seti (Visual Studio Code)**, **Minimal (Monochrome)** or **None**. Press Escape to cancel. The command writes `workbench.iconTheme` in the current User profile. The corresponding values are `"vs-seti"`, `"vsrustium-minimal"` and `null`. A workspace value can override the profile.

#### Open a file at a location

Run `vsr-app -g src/main.rs:42:7` or `vsr-app --profile Work --goto "C:\My Project\notes.txt:12"`. Lines and UTF-16 columns start at one. Omit the column for the start of a line. The editor restores an existing draft before positioning the caret. Use `-g -- -notes.txt:3` for a leading dash. The command accepts one existing file. Extra colons in filenames are unsupported. `vsr-app --help` prints the full syntax without opening a window.

#### Return to a location

Select text and jump elsewhere in the file with `Ctrl+G`. Use `Alt+Left` to restore the previous position and selection, then `Alt+Right` to return to the jump target. The arrows in the title bar and **Go Back** and **Go Forward** in the palette use the same history. It keeps up to 100 stops per direction in memory. Closed tabs and positions invalidated by edits are skipped.

Place a single cursor on or just after a bracket and press `Ctrl+Shift+\` for **Go to Bracket**. **Selection → Select to Bracket** includes both brackets. A bracket under the cursor takes priority over one immediately before it. The commands use the same matching rules as the editor highlight.

#### Expand or shrink a selection

From a word inside an expression, press `Shift+Alt+Right` repeatedly to select a larger unit. Use `Shift+Alt+Left` to retrace the same selections. On macOS use `Ctrl+Cmd+Shift` with the corresponding arrow. The editor uses a current syntax tree when available and can also select bracket contents, lines and paragraphs. You can expand up to 512 cursors together for up to 128 steps. Editing, moving a cursor manually or switching tabs ends that sequence. Undo stays available for text edits.

#### Visit problems from the editor

With one cursor in a text editor, press `F8` or `Shift+F8` to move forward or backward through errors, warnings and information. Press `Alt+F8` or `Shift+Alt+F8` to stay in one file. The strip above the editor shows the message and position in the list. Use its arrows to step, Escape to close and Back to return to the previous cursor location.

The list uses open editor reports and local workspace locations, including test failures and build results. It skips hints and wraps at either end. New tabs require ordinary UTF-8 project files up to 2 MiB. Task locations are checked again against the saved source. New keyboard input cancels a pending jump. With more than 32,768 reports, use the single-file commands.

#### Navigate Explorer with the keyboard

Press `Ctrl+Shift+E` to focus an open folder’s tree. Up and Down step through visible entries. Right expands a folder or moves to its first child. Left collapses it or moves up a level. Home and End go to the ends of the tree. Enter opens a file or toggles a folder. Escape returns to the editor. Cancelling a top menu with Escape leaves the tree selection in place.

With an entry selected, press `F2` for **Explorer → Rename File or Folder…**. Type over the selected name and press Enter. For `report.january.txt` the selection leaves `.txt` in place. Move the caret to edit the extension too. Escape cancels. An open draft follows the new path and keeps its unsaved text. Renaming a workspace root changes its label. With the editor focused, `F2` still renames a symbol.

#### Two editor groups and Zen Mode

Use **View → Editor Layout → Split Down** for stacked panes or **Split Right** for columns. A new group takes focus. Use `Ctrl+P` to open a second file there. Drag the divider to resize the panes. Double-click it to return to an equal split. With the editor focused, press `Shift+Alt+0` (`Cmd+Alt+0` on Mac) to rotate the pair. If both panes cannot fit, the focused one stays visible until there is room again.

**View → Editor Layout** can move either group, change its size or temporarily hide its neighbor. Press `Ctrl+K`, then the arrow toward the other group, to swap them. The files, selections and unsaved changes move with each group. Use `Ctrl+K`, then `Ctrl+M` to maximize or restore the active group. **Expand Editor Group** keeps both visible. Press `Ctrl+K`, then `=` for equal sizes.

Press `Ctrl+1` for the left or upper editor and `Ctrl+2` for the right or lower editor. Use `Ctrl+P` to open a file in that group. The two groups share a tab strip. Two views of one document also share its cursors, scrolling and Undo history. Other documents keep independent edits.

Choose **View → Appearance → Zen Mode** or press `Ctrl+K` then `Z` (`Cmd+K` then `Z` on Mac). The window requests full screen and hides the sidebar, activity bar, bottom panel, status bar and minimap. You can reopen the sidebar or panel temporarily. Choose **Exit Zen Mode**, repeat the shortcut, or press Escape twice in the editor after dismissing any active controls. The original panels return. A manual F11 change takes precedence over automatic full-screen restoration.

![Two Rust files stacked in Zen Mode with the exit control and shared tab strip](docs/stacked-zen.png)

#### Select matching text

- Put one caret on `total` and press `Ctrl+Shift+L` or `Ctrl+F2`. On macOS use `Cmd+Shift+L` or `Cmd+F2`. This selects complete, case-sensitive words in the current document, skipping `totalCount` and `Total`. Start with an explicit selection to match its exact text inside longer words. `Ctrl+D` adds one occurrence at a time.
- In Find or Replace, use `Alt+C` for case, `Alt+W` for whole words and `Alt+R` for regular expressions. Press `Alt+Enter` in either field to select the matches and return to the editor. The replacement field stays unused. Type once or invoke a command. A single Undo restores the previous text and selections.
- Work with up to 512 selections. Select All Occurrences scans documents up to 16 MiB. Literal selections for these commands can span lines and contain up to 65,536 characters. A rejected selection leaves the previous cursors intact.

#### Find and replace in a selection

Select a single range of text, open Find or Replace and check **Selection**. You can also press `Alt+L` (`Cmd+Alt+L` on macOS). The bar shows the line and column at each end. Matches stay inside this range as you move between them or replace them. Whole words and regex anchors still use the surrounding document.

![Find is limited to the body of a Python function. Three matches are highlighted and two occurrences outside the selection are untouched.](docs/find-selection.png)

Press Tab to move from Find to Replace or Shift+Tab to return. In the replacement field, Enter replaces one match and `Ctrl+Enter` replaces all matches in the range. A selection can contain up to 512 KiB. Switching tabs, editing outside Find or using Undo can pause a scoped search. Select the text again and reopen Find.

#### Replace many matches

In one editor, use `Ctrl+H`, enter the search and replacement text, then press `Ctrl+Enter` for **Replace All**. Undo restores the previous text in one step. The editor groups close matches, so a file can have more than 65,536 hits.

If the command exceeds a limit, the document stays unchanged. Narrow the search or reduce the replacement. The limits are 65,536 separate edits after grouping and 64 MiB for the combined old and new text, including short gaps inside groups. A regular expression replacement containing `$` can use up to 64 KiB of template text and 8,388,608 evaluated capture references. Workspace search has its own preview and limits.

#### Edit several rows at once

Hold `Shift+Alt` and drag across the text. Type to replace each highlighted span. Drag straight down to put carets in a column, or use `Alt+click` to add or remove a caret. Escape during the drag restores the previous selections. After a multi-cursor edit, Escape returns to one caret. If your window manager intercepts Alt, use the commands in **Selection**.

| Command | Windows | Linux | macOS |
| --- | --- | --- | --- |
| Add Cursor Above or Below | Ctrl+Alt+↑ or ↓ | Shift+Alt+↑ or ↓ | Cmd+Alt+↑ or ↓ |
| Add Cursors to Line Ends | Shift+Alt+I | Shift+Alt+I | Shift+Alt+I |
| Copy Line Up or Down | Shift+Alt+↑ or ↓ | Ctrl+Shift+Alt+↑ or ↓ | Shift+Alt+↑ or ↓ |

**Linux shortcut change.** `Shift+Alt+Down` now adds a cursor below. Use `Ctrl+Shift+Alt+Down` to copy a line. `Ctrl+Shift+Up` and `Ctrl+Shift+Down` also add cursors on Linux.

The keyboard commands use logical lines and character columns. To append text to several lines, select them and press `Shift+Alt+I`. If the selection ends partway through the last line, the final caret goes there. A selection ending at column one leaves that line alone. A continuous typing burst at several carets takes one Undo.

The mouse follows visible rows, including wrapped rows. A rectangle skips short lines where it covers no text. A vertical drag stops at real line endings. There is no padding or automatic scrolling. Work in batches of up to 512 rows. Long lines can also hit the drag limit of 524,288 characters scanned across the rows.

![Four numeric values selected in one column, ready to be replaced together](docs/column-selection.png)

#### Search across files

Select one line of text in the editor and press `Ctrl+Shift+F`. VSRustium uses up to 256 characters from a single nonblank selection. In regular expression mode it escapes punctuation so the selected text matches literally. Press the shortcut again to select the query for editing. Use the Search icon to hide the sidebar.

`Ctrl+Shift+H` opens **Replace in Files**. If the search is empty, type the query first. Otherwise you can type the replacement immediately. Changing the query discards an old preview and keeps the filters and replacement text. Review the new preview before applying it.

To narrow a search, right-click a local folder in Explorer and choose **Find in Folder…**. The palette uses the selected Explorer folder or the active file’s parent. Check the root number and path above the query, especially when two folders have the same name. `Ctrl+Shift+H` keeps this scope. The include and exclude patterns still use paths relative to the workspace root. Choose **×** beside the path to search all roots again.

![Replace preview limited to src in the second of two folders named Same](docs/find-in-folder.png)

#### Copy a whole line

With one cursor and no selection, press `Ctrl+C` or `Ctrl+X`. Paste in the same window with no selection to insert the line above the current one. The editor keeps the cursor column and uses the destination line ending. Switching away from the window or copying other text ends this special paste behavior. To disable it, turn off **Editor: Empty Selection Clipboard** in User settings.

#### Sort lines and remove duplicates

Select one or more blocks and run **Sort Lines Ascending**, **Sort Lines Descending** or **Delete Duplicate Lines** from the Command Palette. With a single caret and no selection the command covers the document. Each separate block is processed independently. A selection ending at the start of the next row leaves that row alone.

Sorting compares Unicode code points. Case and whitespace matter. Removing duplicates keeps the first copy. One Undo restores the previous rows, selections and breakpoints. The combined selection limit is 16 MiB or 500,000 rows.

#### Compare a draft with the saved file

Choose **File → Compare Active File with Saved** on a modified local text file. Use `F7` and `Shift+F7` to move between changes. **Refresh** reads the latest disk version. Esc returns to the editor. The comparison leaves your draft, Undo history and save conflict checks intact. Auto Save pauses for the active document while the command palette or comparison is open.

If another program changes the file, the warning above the editor offers **Compare** for an eligible draft. **Dismiss** leaves the next save check in place. **Overwrite anyway** permits the next save, including Auto Save, to replace that disk revision. If it changes again, you will need to review the newer version. A clean file can be reloaded.

![A draft compared with the disk version after another program changed a UTF-8 file](docs/compare-saved.png)

#### Compare a previous commit with a draft

Open a tracked file, expand **Timeline** in Explorer and click a commit. The comparison uses the name the file had in that commit, including renames that Git can trace. `F7` and `Shift+F7` move between changes. Right-click a row to copy the full commit ID. Timeline lists up to 50 entries. The comparison reads up to 1 MiB of UTF-8 text per side.

![Git Timeline compares an earlier metrics.rs with a draft of model.rs in the second workspace folder](docs/timeline-compare.png)

#### Compare the editor with a local branch

Select the file’s repository in Source Control. Open a file and run **Git: Compare Active File with Branch…** from the palette. Type part of the branch name, check the commit ID and press Enter. The comparison includes unsaved edits. Use `F7` or `Shift+F7` to navigate and **Branches…** to choose another snapshot. Esc returns to the editor. Your branch, staged changes and working files stay in place.

This view reads a regular file at the same path in a local commit. It uses Git’s stored bytes, so line endings may differ from a checked-out copy. Each side must be UTF-8 and at most 1 MiB. The picker supports up to 1,024 local branches.

![A draft on wip compared with the stored Orbit and Duration lines on topic/stable](docs/compare-branch.png)

Each side accepts UTF-8 with or without a BOM, up to 1 MiB, 20,000 lines and 4 KiB per line. Large differences can appear as a single block with a warning.

#### Add or remove one layer of comments

Use **Edit → Add Line Comment** (`Ctrl+K Ctrl+C`) to comment selected lines, including any that already start with a comment. **Remove Line Comment** (`Ctrl+K Ctrl+U`) removes one layer and leaves ordinary code alone. Blank lines stay blank. With no selection, both commands work on the current line. To toggle comments, use `Ctrl+/`.

#### Preview a Markdown draft

Press `Ctrl+K`, then `V`, or run **Markdown: Open Preview to the Side**. The panel follows edits, Undo and Redo in the source tab. On narrow windows it moves below the text. Use **×** or focus the preview and press `Ctrl+W` to close just the preview. The editor keeps the source and any other split open.

![An unsaved Markdown checklist and its live preview side by side](docs/markdown-side.png)

Run **Markdown: Open Preview** or press `Ctrl+Shift+V`. The read-only preview supports task lists, inline code, fenced blocks and tables with up to 12 columns. Use `\|` for a literal pipe in a table cell. The same renderer handles Markdown notebook cells. It accepts up to 128 KiB and never fetches images or runs embedded HTML. If the clipboard is empty and the shortcut does nothing, release V before the modifiers or use the palette.

#### Fold a block

Use **View → Folding** or press `Ctrl+Shift+[` inside a block. Press `Ctrl+Shift+]` on the header to expand it. `Ctrl+K Ctrl+0` folds the document and `Ctrl+K Ctrl+J` expands it. Fold All leaves selected text visible and supports up to 16,384 ranges. Switch to one cursor for folding.

To collapse a block and all its children, press `Ctrl+K Ctrl+[`. Press `Ctrl+K Ctrl+]` to expand them together. **View → Folding → Fold Level** lets you collapse blocks at one depth. For example, `Ctrl+K Ctrl+2` hides second-level blocks while keeping the one at the cursor visible. Levels 1 through 7 are available. On macOS use Cmd for both parts of each shortcut.

#### Go to a symbol in the current file

In Explorer, expand **Outline** to browse declarations in a local source file. Click an entry to jump to the name. With language servers off, Outline reads up to 256 named declarations from the current syntax tree, including unsaved edits. Supported languages and symbol kinds depend on the syntax grammar.

Press `Ctrl+Shift+O` and type part of a name. Start with `:` to group results by kind. You can also type `@:` in Quick Open. Use the arrow keys to select a result and press Enter to jump to it. If no language server is running, the picker can use the current syntax tree. The local list covers up to 256 declarations and can follow unsaved changes. A file without a supported parser may have no local results.

#### Read code with a language server

The window opens while VSRustium checks for local language servers and debug adapters in the background. The Debug view shows **Checking…** during discovery. You can still select an adapter manually. Launching a server still requires folder approval.

With a source file open, press `Ctrl+T` or choose **Go → Go to Symbol in Workspace...**. Type part of a symbol, check the folder shown above the search box and press Enter to open the result. The picker asks the approved local language server for the active file’s folder and language. It displays up to 128 results. Switch files to search a different folder or language. Escape cancels the request.

Use **Go → Show Code Lenses** to list titles from an approved local server, for example `gopls` in a Go file with `//go:generate` directives. Choose a title to jump to its line. This never runs the generator or any other server command. The document limit is 512 KiB. The server must advertise Code Lens when it starts.

In Rust, a title such as **2 implementations** can open a list of local references. Choose it, use the arrows to preview each result and press Enter to open the selected location. Escape returns to the source file. The editor checks up to 128 locations per title and lists up to 32 unique Rust locations in the same folder. It does not execute Run, Debug or server commands.

![Two local implementations in Rust with the selected line highlighted](docs/rust-references.png)

On a symbol, press `Alt+F12` for **Peek Definition**. The preview highlights the target and shows unsaved workspace text when available. Choose a result, press Enter to open it or Esc to keep your current location. `F12` jumps directly to a single definition. Previews are read-only and restricted to workspace files. Unopened targets are read from disk up to 2 MiB.

![Peek Definition shows an unsaved Rust function while the caller remains visible](docs/peek-definition.png)

Place the cursor on a trait or interface and press `Ctrl+F12` for **Go to Implementations**. To inspect the targets without leaving your code, press `Ctrl+Shift+F12`. On a variable, try **Go → Go to Type Definition** or **Go → Peek → Peek Type Definition**. The language server must advertise the corresponding UTF-16 provider. The preview lists up to 32 workspace targets. If the server is still loading the project, repeat the command once it finishes.

![Peek shows the two implementations of Orbit and highlights Planet in the source preview.](docs/peek-implementations.png)

When an approved UTF-16 language server offers inlay hints, the active editor shows type and parameter labels after the code. Hover over a label to see its source column. The editor hides hints on lines without room. Set `"editor.inlayHints.enabled": "off"` to disable them. Semantic highlighting supports full, delta and range responses. These two features are limited to documents up to 512 KiB. A server can limit hints by language or local file pattern, for example `**/src/**/*.rs` or `**/*.{js,jsx,ts}`. Matching is case sensitive. In 0.2.4, a server can also supply a relative pattern such as `src/**/*.rs` with a local `file:` base URI or a workspace folder. The same pattern in an adjacent folder will not match. Notebook selectors and path patterns in mapped containers remain unsupported.

When a server reports background loading, the status bar shows **Working…** if space permits. Wait for the server to finish. Hints can refresh without typing, even if the first response was empty. Local language servers and debug adapters have up to 30 seconds to initialize. The debugger allows another 30 seconds for the program to start. Stop cancels a pending launch.

![Type and parameter hints for Rust code computing a moving average](docs/inlay-hints.png)

#### Choose and search a terminal

**Open a file from terminal output** — Hold `Ctrl` (`Cmd` on macOS) and click a line such as `src/main.rs:7:5` to open line 7, column 5. Use Back to return. A matching open tab keeps your unsaved edits. The path must appear by itself on a fully visible line. Relative paths start at the original shell folder even after `cd`. Links work in local project shells launched without arguments. They skip paths with spaces, linked files, tasks, remote sessions and full-screen terminal programs. A new tab can open regular UTF-8 project files up to 2 MiB.

Run **Terminal: Focus Next Terminal** or **Terminal: Focus Previous Terminal** to cycle through open sessions. Right-click a terminal tab to rename it or restore its original name with **Reset Name**. **Terminal: Rename…** opens the same input from the palette. The name belongs to the running session and never goes to the shell.

Use the arrow beside **+** to start a named shell. **Set default** changes the User setting for new and split terminals. Existing terminals keep running. **Reset** returns to the configured legacy shell or the system default. A missing named profile produces a message. The editor keeps the selected container route for a container terminal.

For example, the following User settings start a local Linux shell with a literal argument. For macOS use the `osx` suffix, and for Windows use `windows` and an absolute executable path. Workspace files cannot supply these profiles.

```jsonc
{
  "terminal.integrated.profiles.linux": {
    "Project Bash": { "path": "/bin/bash", "args": ["--noprofile"] }
  },
  "terminal.integrated.defaultProfile.linux": "Project Bash"
}
```

With the terminal focused, `Ctrl+Shift+C` copies a selection. On Windows, `Ctrl+C` copies and clears selected text. With no selection, `Ctrl+C` interrupts the foreground program. On macOS, use `Cmd+C` to copy. Killing a terminal discards queued input without submitting the current line.

Press `Ctrl+F` (`Cmd+F` on macOS) or run **Terminal: Find**. Type a literal string, then use Enter and Shift+Enter to cycle through matches. Escape returns input to the shell. Alternate-screen programs keep the shortcut. To give `Ctrl+F` back to the shell everywhere in the terminal, add `{"key":"ctrl+f","command":"-workbench.action.terminal.focusFind"}` to User keybindings.

Use **Match Whole Word** for Unicode word boundaries or **Use Regular Expression** for Rust regex syntax. For example, `test[0-9]` matches `test1` and the end of `xtest2`. Enable both buttons to match only `test1`. Empty regex matches are skipped. These modes join wrapped rows and skip logical lines over 8 KiB. An exclamation mark warns that the results are incomplete. Turn both options off to search longer lines.

Search ignores case and spans soft wraps. It covers the active screen and retained history, 1,000 scrollback rows by default. Queries accept 256 characters and results keep the most recent 10,000 non-overlapping matches. On a busy terminal the count may settle only after output pauses.

#### Run a build or test task

Use **Terminal → Run Test Task** or **Tasks: Run Test Task** in the palette to review a local task from the active folder. Set `"group": "test"` in `.vscode/tasks.json`. To nominate a default, use `"group": { "kind": "test", "isDefault": true }`. If the folder has several test tasks and no unique default, select one before confirming. This runs the configured command independently of Test Explorer discovery.

- In a local `.vscode/tasks.json` file, give a task two to four `dependsOn` labels and set `"dependsOrder": "parallel"` to start independent commands together. You can nest these groups inside a sequence or give two branches a shared setup task. Setup runs once. Each step waits for its own prerequisites, so a fast branch can continue while another still runs.
- Review the numbered steps, dependencies and working directories. VSRustium runs up to four commands at once and accepts 64 tasks and groups per plan. A failure stops the plan. **Tasks: Terminate Task** cancels the group. In a parallel plan put a `problemMatcher` only on the final command. Use sequential plans for pre-launch builds and containers.
- For a named launch in a folder's `.vscode/launch.json`, `"preLaunchTask": "${defaultBuildTask}"` selects the single default build task in that folder. Review the resolved commands and debug target before approval.

If a local tool prints a filename followed by one or more diagnostic lines, put a `problemMatcher` like this on the task. This example reads `src/main.rs` on one line and `5:9 warning W12 use a more descriptive name` on the next. The final pattern repeats for additional messages about the same file.

```json
{
  "problemMatcher": {
    "owner": "orbit",
    "source": "Orbit",
    "fileLocation": "relative",
    "pattern": [
      { "regexp": "^(.+\\.rs)$", "file": 1 },
      {
        "regexp": "^(\\d+):(\\d+) (warning|error) (\\w+) (.+)$",
        "line": 1, "column": 2, "severity": 3, "code": 4, "message": 5,
        "loop": true
      }
    ]
  }
}
```

Use one to six patterns. Capture the file, line and message once each across the group. Only the last pattern in a multiline group may repeat. Run the reviewed task and open **Problems** with `Ctrl+Shift+M`. Select a row to jump to the reported line and column.

![A task reports a warning and an error for two lines in the same file](docs/task-problems.png)

#### Wait for a background task

A local process can announce when it is ready for one foreground task. This example for Linux or macOS goes in `.vscode/tasks.json`. Run **Run Build Task**, review both commands and approve the plan. The terminal prints `Foreground started` only after the first process prints `Ready`. Press Enter to finish or choose **Terminate Task** to cancel. Both actions stop the background process.

```json
{
  "version": "2.0.0",
  "tasks": [
    {
      "label": "Local service",
      "type": "process",
      "command": "/bin/sh",
      "args": ["-c", "echo Starting; sleep 2; echo Ready; exec sleep 60"],
      "isBackground": true,
      "problemMatcher": {
        "pattern": { "regexp": "(?!)" },
        "background": {
          "activeOnStart": false,
          "beginsPattern": "^Starting$",
          "endsPattern": "^Ready$"
        }
      }
    },
    {
      "label": "Check service",
      "type": "process",
      "command": "/bin/sh",
      "args": ["-c", "echo 'Foreground started'; read reply; echo Done"],
      "group": "build",
      "dependsOn": "Local service"
    }
  ]
}
```

On Windows, use local executables that print the same lines. The background process must keep standard output open and announce readiness within 30 seconds. Standard input is closed and standard error is discarded. Use two different exact lines enclosed in `^` and `$`. Set `activeOnStart` to `true` to skip waiting for the first line. A new start after readiness, an early exit or more than 8 KiB per line or 2 MiB in total stops the plan. This two-step mode excludes containers, parallel plans and `preLaunchTask`.

#### Run tests when you save a file

Open one trusted local Python test file. In the **Testing** sidebar, choose **unittest** or **pytest**, approve the folder, clear the filter and run **Discover**. Choose **Continuous Run…**. Check the interpreter, path, test names and line numbers before choosing **Enable on Save**. Imports, fixtures and hooks can execute project code.

For JavaScript or TypeScript, choose **node:test** with Node.js 22.18 or later. Run **Discover** with the filter empty. Select a test or group in the open file, choose **Continuous Run…** and review the exact names and Node executable. Choose **Enable on Save**. Only unambiguous calls with literal names qualify. Loading the module can execute other top-level code and hooks. Changing the discovered cases or replacing the Node executable requires a fresh review.

Keep that file and the Testing sidebar active. Edit the file and save it manually. Each successful save of changes reruns the reviewed cases. Auto Save, Save All and saving unchanged text do not start a run. Use **Turn Off** to cancel. Editing again during a run cancels it and turns off Continuous Run. Switching files or changing the test selection also stops this mode. If IDs or line numbers change, discover and review again. The choice lasts only for this session and covers up to 128 cases in a file up to 1 MiB.

![Run on Save enabled for two passing unittest cases after a second manual save](docs/testing-saved.png)

#### Review and run tests

Use the Command Palette for **Testing: Run All Tests**, **Rerun Last Run**, **Rerun Failed Tests** and **Cancel Test Run**. Choose and trust the folder and provider in Test Explorer first. The rerun commands use the live profile and its previous results, even with History open or a filter hiding failures. After source changes, run Discover again.

- Enter `@failed` in **Filter tests** to see failures. Combine a status and a name with `@failed login`. Use `@failed @skipped` for either outcome or `!@skipped` to hide skipped tests. Other filters include `@passed`, `@ready`, `@missing` and, for live adapters, `@queued` and `@running`. Escape a literal name with `\@failed`. The filter changes the tree only. Check **Output** for the last run and its counts even when every result is hidden. **Clear Filter** restores the tree without repeating the run. **Run All** and **Rerun Failed** include hidden tests.
- Select **Python · pytest** or **Python · unittest** in Testing. **Python definitions** lists matching definitions from saved files without importing modules. Open a row to inspect the source. When ready, approve the folder and use **Discover** for runtime IDs, parameterized tests and runner-specific rules.
- For **Rust · Cargo**, approve the folder and use **Discover**. In a saved file, place one cursor on a conventional `#[test]` and choose **Testing: Run Test at Cursor**. **Run File** uses the discovered tests in that source file. Both actions keep the exact Cargo package, target and module names even with a tree filter active. Test discovery can compile project code. Save changes and discover again after editing sources or the manifest. These actions work with the standard Rust test harness for a library, binary or integration test. Doctests, generated functions and ambiguous module paths are outside this selection mode.
- For one saved Python or Node file, choose unittest, pytest or node:test and use **Discover**. With the file active, choose **Run File** or **Testing: Run Tests in Current File**. This includes discovered cases hidden by the filter. If the file changed, save it and discover again. Closing the Test Explorer dialog clears approval. The palette then opens the review instead of starting code. Project imports and test hooks can run. The file limit is 1 MiB. Node requires 22.18 or later and unambiguous names.
- To run a single Python test, place one cursor on its decorator, declaration or body with no selection. Run **Testing: Run Test at Cursor** after discovery. A pytest function includes all its parameters. **Rerun** keeps that choice when the cursor moves. A changed ID or location requires fresh discovery. Equal IDs alone cannot detect changes to external parameter data. Use this only with trusted plugins and project code.
- For **JS / TS · node:test**, place one cursor inside a discovered `test` or `it` call and use **Testing: Run Test at Cursor**. The command keeps the enclosing suite names and works across multiline calls. Save and discover again after edits. Dynamic registration, nested subtests, incomplete discovery and ambiguous names can prevent a cursor run. The test module and suite setup still execute. Review and trust that code first.
- For an extension adapter in a multi-root workspace, first open a file from the intended folder. Under **Extension adapter**, verify the full path and choose **Installed extensions…** or **Load Folder Adapter…**. Review the package before **Trust and Load**. Test support is detected after loading. Select a controller, approve the folder and adapter, then use **Discover**. Choose a Run or Coverage profile to filter by test tag. In-progress status is provisional until the final report arrives.
- The multi-root test process receives one folder and no editor text. Changing folders stops it and requires new approval. Node runs with your operating-system permissions. Only approve code you trust. For a contributed tree, go to **Extensions → Open Tree…**, review the extension and choose **Trust and Open View**. This opens a native tree without dispatching a command on an item.
- In a coverage report, **Lowest %** lists files by the fraction of lines covered, starting with the least covered file.
- **Show in editor** marks measured lines beside the line numbers. Long green marks indicate hits and shorter red marks indicate misses. Hover over a mark for its meaning. Use **Testing: Go to Next Missed Line** or **Testing: Go to Previous Missed Line** from the Command Palette to cycle through misses in this file. You can hide the marks and keep using the commands.

![Test Explorer shows 11 of 13 lines covered in altitude.py. Lines 3 and 7 have shorter red marks.](docs/testing-gutter.png)

Editing a file hides its coverage and pauses these jumps. Save it and refresh the report after changes. The editor checks the local path, size, last modification time and reported line numbers. It cannot detect an old report that still matches those checks.
- In a single local folder, an installed extension can offer **Check Cargo.toml…** for `workspaceContains:Cargo.toml`. Review the matched file, root, profile and extension before **Trust and Activate**. Automatic activation, globs and container paths are excluded.
- In a saved multi-root workspace, open a local source file and check the folder shown in **Extensions**. For **Check Cargo.toml…**, only that folder counts. Save changes to the folder list first. **Trust and Activate** starts a local Node process. For this activation the bridge exposes one workspace folder and no active editor. Switching to another folder stops the host. This limits the input sent by the editor. The extension still runs with your account’s permissions.

![Test Explorer lists four Python definitions before the folder is trusted](docs/python-preview.png)

#### Edit selections from a local extension

A reviewed CommonJS command can read up to 512 entries in `vscode.window.activeTextEditor.selections` and submit up to 512 changes in a single edit. The first entry is `selection`. Activation receives only the primary selection. Commands see unsaved text, so check the package before choosing **Trust and Run Command**.

Offsets use UTF-16. Overlapping changes, split surrogate pairs and positions inside CRLF reject the batch. The document, replacement text and resulting content each have a 2 MiB limit. Switching documents or changing the selections while a request is pending can invalidate the result. A successful edit is undoable and still needs Save.

To insert a snippet at one selection, a command can use `await editor.insertSnippet(new vscode.SnippetString('<${1:tag}>${2:content}</$1>$0'))`. Type a tag name once, press Tab and enter the content. Shift+Tab returns to the previous field. The initial insertion has its own Undo step. You can pass one `Position` or `Range` instead of using the selection.

The builder supports `appendText`, `appendTabstop` and `appendPlaceholder` with plain text. Limit the snippet to 8 KiB, 64 field occurrences and 64 KiB after expansion. Choices, nested placeholders, variables, transforms and cursor arrays are unsupported. Insert the snippet as the command’s last edit.

Use `document.getWordRangeAtPosition(position)` to find the word at a caret. This uses general word separators. Language configurations do not change them. Lines over 8,192 UTF-16 units return `undefined`. For a custom pattern, use a literal or character class with at most one final `+` or `*`. Patterns over 256 units, groups, alternatives, anchors, backreferences, empty matches and the `v` and `y` flags are unsupported. `validatePosition` and `validateRange` clamp coordinates for reading. Edits still require valid UTF-16 positions.

#### Review extension choices

Select **Extensions → More Actions → Review Workspace Recommendations** or enter `@recommended:workspace` in the Extensions search box. Expand **CONFLICTS** and select an extension ID to see which workspace file or folders requested it and which excluded it. Hover over a path to read it in full. An exclusion takes priority. The review uses local files only.

A trusted Node command can reveal a range with `vscode.window.showTextDocument` on the active local document or its own URI object. It returns the same editor. This supports `selection` and `preserveFocus` before an edit. It cannot open another file, choose a column or enter preview mode.

A trusted Node command can offer a list with `vscode.window.showQuickPick`. Check the extension and command at the top. Filter the list, use the arrow keys and press Enter, or click a row. **Cancel** or Escape returns no selection. **Stop Extension** ends the host. This subset accepts arrays of strings or labeled objects with descriptions and details. It supports up to 128 choices, four prompts per command and five minutes per visible prompt.

When `canPickMany` is enabled, check rows with the mouse or use the arrow keys and `Ctrl+Space`. Some rows may already be checked. The filter keeps those choices and shows how many are hidden. **OK** or Enter returns all checked items in list order, including hidden ones. Confirming with no checks returns an empty list. Escape cancels the command’s pending edits.

The same trusted command can ask for plain text with `vscode.window.showInputBox`. Check the package and command before sending. Press Enter or **Send** to return the exact text, including spaces or an empty string. Escape cancels the prompt and blocks editor changes from that command. Input is visible, limited to 256 characters and unsuitable for secrets. Passwords and validation callbacks are unsupported. The four-prompt limit includes lists, text boxes and message actions.

An explicit command can also ask you to choose an action with `showInformationMessage`, `showWarningMessage` or `showErrorMessage`. Review the command and source first. Select one of up to eight distinct actions with the arrows and Enter or click its button. Escape or **Dismiss** cancels the choice and prevents pending editor changes from that command. The message and button titles are plain text. The command can pass strings or `MessageItem` objects without a custom close action. Options objects are unsupported.

Explicit commands can read 14 resolved editor preferences through `vscode.workspace.getConfiguration`. For example, `getConfiguration('editor', document.uri).get('tabSize')` returns the active document’s tab width. Only the current file URI or an omitted scope is supported. There is no write API or event subscription. Trust is essential because the Node process itself runs with your permissions.

#### Check Git in a Dev Container

On Linux, open one local repository and choose **Terminal → Dev Containers**. Review the folder and configuration. Select a running project container, choose **Check Git Status…**, check its ID, start time, mount and user, then choose **Run Git Status**. This runs programs from the container with access to mounted files. Continue only if you trust them.

The one-minute snapshot separates staged, working tree, conflicting and untracked paths. Check again after changes. Submodules and system and global Git settings are excluded. This needs a direct bind of the project root, an explicit `remoteUser`, a regular `.git` directory and `/usr/bin/{git,stat,timeout,env}` in the container. Linked worktrees, configuration includes, filters and partial clones are unsupported. A failed check never switches silently to host Git.

![A container snapshot shows separate staged and working tree changes to main.rs](docs/container-git.png)

#### Check published container ports

For a trusted running Dev Container on a supported local Docker endpoint, use **Check Published Ports**. Review the host address, protocol and container port. **Copy** rechecks the container and its bindings before copying a numeric loopback address. Public and all-interface bindings are display-only. Use **Refresh Ports** after a change or after one minute. This view does not open a browser, probe a service or create a tunnel.

#### Edit a notebook

Open an `.ipynb` file and choose **Open Notebook Editor**. **Cells** adds, moves or deletes code and Markdown cells. In Markdown, `Ctrl+Enter` switches between source and preview. In code, `Ctrl+Enter` runs the current cell. Review the interpreter, folder and source before the first local execution. `Shift+Enter` applies the edit and any existing result, then advances if another cell exists. Applying never reruns Python. Use `Alt+Up` or `Alt+Down` to move between clean cells. Each applied change can be undone in the document. Save the file separately.

To duplicate a cell, apply pending changes and results, then open **Cells → Copy Cell Up** or **Copy Cell Down**. While that menu is open you can use `Alt+Shift+Up` or `Alt+Shift+Down`. The copy opens in source view. It keeps attachments, drops old results and execution metadata, and runs no code. Save or undo it as a document edit.

For a batch of Python cells, choose **Run All…**, **Run Above…** (before the current cell) or **Run Cell and Below…** (including the current cell). The batch skips Markdown, raw cells and blank code. Shut down any existing kernel first. Review the range, source, interpreter and working directory before starting a fresh local kernel. Each range can contain up to 32 non-empty code cells totaling 128 KiB. Python runs with your account's permissions.

An exception or **Interrupt** stops the batch. Earlier results outside the range and cells after the stopping point stay intact. Inspect the completed results and use **Apply Results** once, or discard them. Discarding output cannot undo side effects of executed code. **Cells → Clear All Outputs…** also resets execution counts. Both edits support one-step Undo.

Each local kernel keeps its own input history in memory. Running two notebooks at once does not require either kernel to write to the user's shared IPython history database. History ends when that kernel stops.

#### Rename a local profile

In **File → Preferences → Profiles**, clear the new profile field and select a named profile. Choose **Rename…**, enter the new name and press Enter. In another open window, use **Refresh** to see it. The profile keeps its settings, extensions, recovery files and history. You can reopen it with `--profile` and the new name. The original creation name stays reserved and continues to work. **Default** keeps its name.

#### Duplicate part of a profile

In **File → Preferences → Profiles**, leave the new name field empty, select a profile and choose **Duplicate…**. Enter a new name. Select **Editor**, **Appearance** or **Keyboard Shortcuts** and choose **Review Duplicate…**. Clear any rows you want to leave out before choosing **Create Duplicate**. The new profile stays closed. Open it later from Profiles.

![Checked settings and one shortcut in the profile review](docs/profile-duplicate.png)

Only supported preferences saved in User settings and compatible shortcut rules can transfer. A later binding for an excluded command can override an earlier one. In that case the earlier rule is skipped too. Extensions, workspace data, trust decisions, history and recovery files stay in the original profile.

#### Share shortcuts between profiles

In **Settings → User → Sync…**, choose **Keyboard Shortcuts**. Export selected rules to a new `*.vsrustium-shortcuts.json` file. Open it in the other profile, review differences and choose **File → User**. Import adds compatible bindings and leaves existing shortcuts in place. The file accepts up to 128 rules for 14 built-in commands, including Find, Quick Open and view controls. Clipboard combinations, arbitrary commands and terminal shortcuts stay local.

#### Expand a numbered list

In HTML, try `ul>.item$$*3>a[href='/post/$']{Post $}` with **Emmet: Expand Abbreviation**. The links use `/post/1` to `/post/3` and their enclosing `li` elements receive classes `item01` to `item03`. `$@-` counts down. `$@5` starts at five. One Undo restores the abbreviation.

### New in 0.2.3

**Expand a CSS abbreviation** — Inside a CSS rule, type `m10-20` and run **Emmet: Expand Abbreviation** from the Command Palette. It becomes `margin: 10px 20px;`. Try `w100p`, `bgc#fff`, `d:f` or `fz14`. An existing semicolon is reused. **Ctrl+Z** restores the shorthand in one step. Use a single caret without a selection. The command supports a subset of CSS in files up to 2 MiB.

**Emmet on Tab** — Open User Settings, search for `Emmet`, then enable **Emmet: Trigger Expansion On Tab**. You can also set `"emmet.triggerExpansionOnTab": true` in user `settings.json`. It starts off. Try `ul>li.item*2` on its own line inside `<main>` or `m10-20` inside a CSS rule. Tab expansion requires one caret, no selection and a file of at most 64 KiB. Completions, snippets and assigned shortcuts take priority. For other contexts use the command in the palette.

**Choose Python for a notebook** — In the notebook editor choose **Select Python** and enter the absolute path to the Python executable in an environment with `jupyter_client` and `ipykernel`. On Windows use a local drive path to a `.exe` file. Choose **Use Python**, then **Run Cell**. Check the interpreter, working directory and code before **Trust and Run Locally**. Cancel returns to the cell. Use **Shut Down Kernel** before switching. **Use Default** restores `VSRUSTIUM_JUPYTER_PYTHON` or the PATH search. Closing the notebook editor forgets your selection.

**Compare test runs** — After running tests, choose **History** in Test Explorer. Pick one of the last eight runs, search names or messages and filter failures. Choose a source location to open it in the active folder. Lines can move after edits. Counts cover the full report, with up to 1,024 saved details per run. History stays in memory across folder switches in the same workspace. Clear it from the panel or reopen the workspace.

In **Compare to**, choose an earlier local run from the same folder and provider. Turn on **Changed only** to see which results changed. **Regressions** counts tests that went from passing to failing. **Fixed** counts the reverse. Missing, skipped and ambiguous results cannot count as fixes. A partial comparison covers only the saved details. Python requires the same interpreter selection. Extensions require the same controller and profile.

![Test Explorer compares three tests. One now fails and another now passes.](docs/test-comparison.png)

**Free a language server slot** — Run **Manage Language Server Trust** in the Command Palette. A server marked **Idle** has no open documents, including background tabs. Its own indexing may still be running. Use **Stop Idle** to free that slot without revoking trust. Reopening a matching file can restart the server. **Stop Local Servers** stops all local servers and revokes approval. Container sessions have separate controls.

**Activate an extension for a language** — Open a local file, press **Ctrl+Shift+X** and look under **Extensions → Installed**. Select **Activate for Rust…** or the matching language under an enabled VSRustium-managed CommonJS package. Review the package, editor, workspace folder and any host replacement. Choose **Cancel** or press **Escape** to keep the current host. **Trust and Activate** starts Node.js with your permissions, including access to files, the network and unsaved editor text. Activation does not invoke a command. Only exact `onLanguage` events for recognized languages qualify. Plain Text, files outside the workspace and buffers above 2 MiB are excluded. Save a multi-folder workspace first.

**Notebook images and interruption** — Use **File → Open Notebook Editor** to view embedded static PNG images without running code. A cell can display up to four images. Each PNG must fit in 1 MiB after base64 decoding, with at most 2,048 pixels per side and 2,097,152 pixels in total. The editor limits encoded input to 2 MiB per cell. For trusted code, check the selected local Python executable before running. **Interrupt** asks the kernel to stop the active cell. Earlier effects can remain. If the kernel cannot confirm interruption, the editor shuts it down. **Apply Cell** updates the document. Save separately.

**Load missing merge bases** — Open a saved, unresolved file in **Merge Editor** and choose **Load Base from Git** before applying any resolution. Review **Base / Current** or **Base / Incoming**, then choose **Base only** if you want to restore the ancestor text. Each of the three Git stages must be a regular UTF-8 file up to 1 MiB. Git must support `merge-file --zdiff3`. The editor checks every conflict and surrounding line before showing the snapshot. A partial resolution or a custom merge may prevent a match. **Save and Finish** leaves staging up to you.

**Pause all breakpoints** — In **Run and Debug → Breakpoints**, choose **Deactivate Breakpoints**, or run **Debug: Toggle Activate Breakpoints**. Continue to run without stops or logpoint messages. Choose **Activate Breakpoints** to restore the individual settings. Deactivation is temporary in this window. Saved expressions still require review.

**Build before debugging** — In a named `.vscode/launch.json` configuration, set `"preLaunchTask": "build"` to the exact label in the same folder’s `.vscode/tasks.json`. Press **F5**, inspect the task steps and the local debug adapter, then choose **Trust, Run Task and Debug**. A build may create the program. A failure, cancellation or change to the launch inputs prevents debugging. Sequential dependencies are supported. Background tasks, parallel plans, workspace-level launch configurations and containers cannot use this option.

**Copy selected profile preferences** — Open **File → Preferences → Profiles** and enter a new name. Select **Editor**, **Appearance** or **Keyboard Shortcuts**. Choose **Review Profile…**, check the values and skipped rules, then select **Create and Open in New Window**. Leave all three boxes empty for a blank profile. Save the selected User files first. Each must fit in 1 MiB. Appearance includes built-in themes only. Rules with arguments, custom commands or unsupported conditions are skipped. Extensions, trust decisions, drafts and project settings stay in the original profile.

**Local language servers** — Open a folder, select **LSP off** and review the folders before choosing **Trust and Enable**. To withdraw approval in this window, run **Manage Language Server Trust** and choose **Stop Local Servers**. Changing the set of folders requires another review.

**Confirmation and console limits** — Amend asks for confirmation even from the Command Palette. Global shortcuts pause while a dialog has focus. The Debug Console retains the latest 10,000 lines within 4 MiB, with up to 64 KiB per entry.

**Rename and snippets** — Inspect the full replaced text in multi-line rename previews. Snippet expansion is limited to 1 MiB. If an edit would exceed the linked field budget, the editor keeps the primary edit and stops mirroring it.

**SSHFS and Git** — Use an SSHFS build that supports `contain_symlinks` and install `fusermount3`. Untracked file discard refuses symbolic links and Windows reparse points.

**Explorer and themes** — Create files and folders one name at a time in the selected folder. On an unavailable SSH mount, reconnect before creating or deleting files. Extension themes can include other files inside their package, up to 16 files and 4 MiB total.

**Local installs and history** — If a local extension changes after review, inspect the folder again before installation. On Unix, local history checks ownership and private permissions. A snapshot with an additional hard link is rejected.

**Project settings** — Keep `.vscode/settings.json` within 1 MiB. A `.code-workspace` file can use up to 4 MiB including the folder list and up to 1 MiB outside that list. Use regular files and a real `.vscode` directory. Links and Windows directory junctions are rejected. The language server accepts local file URIs, including `localhost`.

**Review launch settings** — Both debug confirmations show all environment overrides. Use absolute directories in `PATH` for language servers, debug adapters and Node. The extension host ignores `NODE_OPTIONS` and `NODE_PATH`.

**Build errors in Problems** — Add `"problemMatcher": "$gcc"` or `"problemMatcher": "$tsc"` to an executable step in a local task. Check the matcher in the task preview. After the plan finishes or a compiler exits with an error, open **Problems** with **Ctrl+Shift+M**. Click a message to jump to its location. Editing the file clears outdated task markers. On Windows the terminal inherits PATH from the process that launched the editor. A task can override it in `options.env`. Use `[]` to disable a matcher. A local matcher can use up to six lines and repeat the final pattern. Remote and container matching remain unavailable.

**Extension Views** — Start a trusted local CommonJS extension that registers a tree data provider. Open **Extension Views** in the Activity Bar or use **Extensions → More Actions → Show Extension Views**. Choose a view, expand an item to load its children and select **Refresh** to reload the visible tree. Stable item IDs preserve expansion. For a command, choose **Run…**, check its ID and argument count, then select **Run Command**. Only commands registered by the active extension are available. Expanding a node calls the provider code with your account permissions. It does not send the editor text. No webviews, checkboxes or drag and drop are provided.

**Debug Python in a Dev Container** — On Linux, use the single-folder bind mount described below. Install `debugpy-adapter` on the container’s PATH. In **Dev Containers**, select the trusted running container and choose **Use for New Terminals**. Save the Python program. In **Run and Debug**, choose a named Python launch from `.vscode/launch.json`, select **Dev Container** and press **F5**. Verify the container, user, paths, configuration files and command. Choose **Trust and Start in Container** for this launch. Inspect frames, watches and variables or step through the program. **Shift+F5** stops debugging. A failed container launch never falls back to a local Python interpreter. This path supports `launch` with `internalConsole`. Attach, Compose, remote sockets and saved multi-folder workspaces are unsupported.

In 0.2.4, periodic Hot Exit writes run in the background. The workbench keeps one recovery writer per window. Switching workspaces, disabling recovery or closing the app waits for any unfinished checkpoint. In a paired WSL2 run of the [input benchmark](scripts/measure-input.sh), 17 of 480 keystrokes took over 50 ms with foreground recovery. None crossed that threshold with the background writer. Median delay stayed near 9.5 ms. These figures include the X11 display and exclude physical monitor latency.

<details>
<summary>See a test failure, a Git comparison and a notebook plot</summary>

**Test Explorer** shows one passing test and one deliberate failure in a sample Cargo project. **Go to Failure** opens the assertion at the recorded line.

![Test history filtered to a failed discount calculation, with the assertion open in the editor](docs/test-history.png)

**Merge Editor** shows the common ancestor from Git next to the current branch. Select **Base only** to keep the original text for this conflict.

![Base and current lines compared in Merge Editor](docs/merge-index.png)

**Jupyter Notebook** displays the output of a local Python kernel. Use **Apply Cell** and save the document to keep the chart.

![A notebook cell with text and a PNG bar chart](docs/notebook-output.png)

</details>

### New in 0.2.2

This release merges all fixes and features developed since `v0.2.1` together with security hardening from the audit (PR #32). Download it from [VSRustium 0.2.2](https://github.com/pon4ikisdonut/VSRustium/releases/tag/v0.2.2).

**Security and reliability fixes** — Workspace and `.code-workspace` settings now use an explicit allowlist so untrusted repositories cannot override `terminal.integrated.shell`, `update.mode`, `workbench.localHistory.enabled`, or arbitrary keys (while keeping `files.autoSave`, `files.autoSaveDelay`, and `files.hotExit`). Background Git reads strip inherited `GIT_*` overrides and disable lazy fetch, replace objects, pager, `core.fsmonitor`, `textconv`, and external diff drivers. Windows PowerShell shell tasks double both ASCII and Unicode typographic single-quote delimiters (`U+2018..=U+201B`) and resolve `powershell.exe` from `System32`. Additional fixes cover terminal/LSP/DAP I/O and framing, Tree-sitter reparsing, YAML lexing, snippet and key-chord parsing, multi-cursor edits, Git unborn/Windows/multi-file diffs, user-scoped Unix lock directories, dangling symlinks, watcher filtering, Unicode fuzzy scoring, Debug Watch editing, system `curl` for Open VSX, update rate-limit backoff and cache validation, POSIX container tasks, and three-part glibc checks in packaging.

<details>
<summary>See Keyboard Shortcuts and Merge Editor in the Linux desktop build</summary>

![Keyboard Shortcuts with both workspace roots visible](docs/shortcuts.png)

![Second diff3 conflict with the incoming version selected for review](docs/merge.png)

</details>

**Workspace files** — Rename or remove a folder, then use **Save Workspace** or **Save Workspace As**. Surviving folders retain unknown fields, comments and their original path spelling where possible. Save As updates relative paths when the destination directory changes. Save or revert any open workspace JSON first. If another window changed the folders on disk, reopen the workspace before saving.

**Python test coverage** — With `coverage.py` supporting LCOV installed in the chosen Python environment, select a saved local unittest or pytest case or a filtered group. **Run with Coverage** displays measured project files, including imports and tests, even after an assertion failure. Unvisited modules have no data. A normal rerun runs the same IDs without coverage. The isolated interpreter ignores `PYTHONPATH` and user site packages. Put pytest in that environment as well for pytest projects.

**Tests from an extension** — In a single local folder, open **Test Explorer → Extension adapter**. Use **Load Extension…** to approve a trusted CommonJS extension in Node, or use an already active host. Choose its controller, review the folder, confirm trust and click **Discover**. Select a test or group to run it. **Rerun Failed** uses the original test IDs. **Run with Coverage** shows statement start lines when the adapter supplies detailed locations. Double-click a test to open its source.

The extension runs with your permissions. Activation can share the active editor. Test requests omit editor content and cannot submit edits through the bridge. In 0.2.4, **Cancel** asks the adapter to stop discovery, a running test or coverage collection. If it returns within two seconds, you can reuse the same host. Otherwise the editor stops the shared extension host and you must approve it again. Detached child processes can survive. Debug profiles, continuous execution and remote adapters are unsupported. For a local example, open the [arithmetic fixture](crates/vsr-app/src/testing/adapter/fixture) as the project, then load that same folder as the extension. Its five cases include one intentional failure and a skipped case.

**Workspace extensions** — In Extensions, choose a managed package and select **Disable (Workspace)**. The command, language and theme lists respect this choice. **Enable (Workspace)** leaves any profile-wide block in place. Other windows pick up changes on **Refresh Extensions** or reopen. Stop a host in another window of the same project before changing its active dependencies. Save an unnamed multi-folder workspace first. Save As creates a separate scope.

**Keyboard Shortcuts** — Press **Ctrl+K Ctrl+S**. Search by command, keys or condition, then click a row or press Enter on the first match. Type a binding or choose **Record**. Press Enter after one chord, type a second chord or cancel with Esc. Review overlaps before applying. **Remove** affects one binding. **Reset** removes all user overrides for the command. The menu and Command Palette follow the new shortcut. Use **Open JSON** for `when` clauses and other advanced edits.

**Sequential tasks** — Use `dependsOn` to reference a label in the same task file. For multiple prerequisites, set `dependsOrder` to `sequence`. A group may omit its own command. Review the complete plan and execution target before starting. Each successful step advances the queue in a separate terminal. **Terminate Task** stops the plan. **Rerun Last Task** rereads the file for a fresh review.

**Breakpoint conditions** — Right-click the breakpoint gutter or choose **Edit at Cursor** in Run and Debug. Pick a condition, hit count, log message or ordinary breakpoint. The debugger interprets expressions. Unsupported modes show a warning. F9 and a left click still toggle breakpoints. In 0.2.4, local workspaces remember breakpoints in named UTF-8 files up to 8 MiB. In **Run and Debug → Breakpoints**, click a saved location to reopen a file. Ordinary breakpoints and hit counts are available on the next debug launch. Review each **If off** or **Log off** entry with **Edit → Apply** before using its expression again. Expressions are stored as plain text in the profile’s `data/breakpoints-v1` directory. Avoid secrets. If an underlying file changed while closed, check it before setting a new breakpoint. Restart debugging after changing workspaces.

**Semantic highlighting** — Compatible language servers can color symbols in the editor, Sticky Scroll and minimap. Choose `true`, `false` or `configuredByTheme` for `editor.semanticHighlighting.enabled`. Full UTF-16 token responses are supported for saved file paths with buffers up to 512 KiB. Syntax colors stay available while the server starts, for larger files and for unsupported servers.

**Before Node starts** — Review the request inside VSRustium. The confirmation works on Linux without Zenity. The editor checks the files in an installed package again after approval. For unpacked development folders it compares the manifest and the resolved entry module (up to 32 MiB). Other files in an unpacked project can still change. Only run code from a source you trust.

**Extension commands** — Open the Command Palette and look for the package name next to a command. Enabled VSRustium-managed CommonJS extensions can list commands from `contributes.commands` or `onCommand:<id>` before they start. Check the package, directory, editor and command before allowing a local Node process to run with your account permissions. One host runs per window. A new host replaces the previous one only after approval. Opening a folder never activates these commands.

**Language servers in a Dev Container** — On Linux, open a single local folder. Set an explicit `remoteUser`, a literal `workspaceFolder` such as `/workspace` and `workspaceMount` to `source=${localWorkspaceFolder},target=/workspace,type=bind`. On dev, the final folder name can also fill a whole path segment in both fields. For example, use `/workspaces/${localWorkspaceFolderBasename}` as the folder and mount target. Alternatively, omit both fields and keep `remoteUser`. On dev, a folder named `client` then needs a direct bind at `/workspaces/client`. The Docker bind must match the opened project exactly. A parent repository mount or a nested volume over the source tree is rejected. Install the language server in the container and select the running container for terminals. Open a saved source file. Under **Dev Containers**, choose **Run … in Container**, check the command and mount, then select **Confirm Language Server**. The server receives unsaved edits for that language. Choose **Use Host Language Server** to switch back. A disconnect or rebuild requires fresh approval. This supports one language at a time, a local Docker Unix socket and a single container without Compose or `remoteEnv`.

**JavaScript and TypeScript coverage** — Use **Run with Coverage** for a saved local `node:test` case or group in one file. The native Node inspector reports line counts for loaded modules. Node can omit the test file itself. Use JS or TypeScript with built-in strip-only support, without source maps. The result includes assertion failures and leaves `coverage/lcov.info` alone. Project code runs with your permissions. Keep full paths through suites unique, including dynamically generated cases.

**Folder exclusions** — In a saved or multi-folder workspace, set `"files.exclude": {"src/generated": true}` in one folder’s `.vscode/settings.json` to hide the directory in Explorer, Quick Open, search and replace previews. Set an inherited pattern to `false` to reveal it in just that folder. For a generated JavaScript file, use `"files.exclude": {"**/*.js": {"when": "$(basename).ts"}}`. This hides `main.min.js` only when `main.min.ts` exists in the same directory. Sibling names are literal and case-sensitive. Replace All checks the conditions again and reports newly excluded targets in **Skipped files**. Search panel exclusions still apply. Project scans continue to skip `.git`, `target` and `node_modules` and respect ignore files.

**Watch expressions** — During a debugging session, expand **Watch** in Run and Debug. Add an expression while stopped, select another stack frame, then step to see its new value. Use **Apply** to confirm edits. Expressions can call functions or change program state. A failed expression shows its own error. The list clears when the session ends.

**View a stash** — Under **Source Control → Stashes**, select **View…** for a saved entry, then select a file. Compare the saved working copy or staged version against the stash's base commit. Identical versions share a row. A saved untracked file appears as an addition. You can review these snapshots with an unsaved file open. The viewer leaves your draft, index and stash list alone.

**Git stashes** — In **Source Control**, select a repository and open **Stashes → Stash Changes…**. Enter an optional message, choose whether to include untracked files, then select **Review Changes → Save Stash**. The review lists the branch, commit and paths. Ignored files stay on disk. To restore a saved entry, start with clean tracked files and choose **Apply… → Apply Stash**. This also restores the index and keeps the stash. Check **Changes → Merge Changes** if Git reports conflicts. Use the Git CLI for staged deletions, submodules, links or entries beyond the review limits. The list shows up to 100 recent entries.

**Merge Editor** — Open **Merge Changes** in Source Control. Compare aligned Current and Incoming lines, or compare either side with Base when the file has diff3 markers. Toggle sides, reverse their order or edit the result. Use **F7** and **Shift+F7** to move between conflicts while keeping separate drafts. Apply each result and inspect the complete text. **Save and Finish** saves the file and leaves staging to you. Unapplied drafts live only in this window. Auto Save skips this file while you review it. Closing the dialog leaves applied changes in the editor and restores the normal save policy. Files without text conflicts, inputs with NUL bytes and files with malformed UTF-8 cannot be saved through this dialog.

To stage the result in a local two-branch merge, choose **Save Result**, then **Complete Merge…**. Check the repository, path, commit IDs and saved text. **Stage Resolution** updates the index for this file only. Other conflicts stay open and you still need to commit. Esc cancels the review without staging. The three index stages must be regular, non-executable files. Use UTF-8 text up to 512 KiB without conversion filters. Keep line endings consistent. A CRLF result must end with a newline. With LF, check the final newline indicator before staging.

![Review the saved file, both branch tips and the three Git stages before staging one resolution.](docs/stage-resolution.png)

**Switching projects** — Open files outside the active roots follow your User settings for Auto Save, trailing whitespace and the final newline. Save As uses the rules of the destination. Settings for the new folder can still change how the window looks.

**Explorer rename** — Renaming a file or folder keeps open buffers and their unsaved changes. The next Save goes to the new path. Resolve external changes and name collisions first. On a case-insensitive drive use a distinct intermediate name for a case-only rename.

**Unsaved workspace changes** — A prompt lists changed folders and JSON settings drafts before quitting or switching local projects. Save the changes, discard them, or cancel to keep editing. Saving several files can succeed for some and fail for others. The window stays open with any remaining drafts. Only regular text editors have crash recovery.

**Update checks** — Choosing `manual` or `none` in User settings also stops the automatic startup timer. Choose `default` in Settings to schedule checks again.

### New in 0.2.1

Workspace Replace All now applies only the lines shown in its preview. Older versions could also replace across a line break. If you use regular expressions across a workspace, upgrade before applying changes.

#### Two editor groups

Press `Ctrl+2` for a second view, then use `Ctrl+P` to open a different document there. Click a pane or press `Ctrl+1` or `Ctrl+2` before editing. `Ctrl+S` saves the selected file. `Ctrl+K S` saves both and asks for a destination for each untitled draft. **View → Editor Layout → Join All Editor Groups** keeps both tabs. The two panes share a tab bar. Two views of the same file share the cursor and scrolling.

![Two Rust source files open side by side with Sticky Scroll](docs/split.png)

#### Other changes

**Check for application updates** — Use **Help → Check for Updates** or the Command Palette. On desktop the default is a background check five seconds after startup, then daily, shared by windows in the same profile. The only endpoint is this project's public GitHub Releases API. The request uses system curl and sends the installed version and an optional cache validator. No project files, paths or credentials are required.

Set `"update.mode": "manual"` in **User** settings for on-demand checks or `"none"` to disable them. Workspace settings cannot change this policy. The notification shows the stable release, platform download size when known and plain-text notes. **Remind Me Later** waits a day. **Skip This Version** applies only to that version and can be undone through a manual check. Missing platform files and network failures are retried after 15 minutes. GitHub rate limits can extend the wait. **View Release** opens the official page. Download, installation and restart are manual.

**Check a download** — When GitHub supplies a SHA-256 for the suggested file, keep its original filename and choose **Compare File…** in the update notification. The editor checks the byte count and hash on a worker. Choose **Cancel** to stop or **Copy SHA-256** to compare elsewhere. A match means the bytes read agree with GitHub’s metadata. It does not authenticate the publisher. The editor never unpacks or runs the file.

To check one local package for a specific channel and declared runtime, see [Release verification](docs/update-signing.md#select-a-local-package-by-channel-and-runtime-on-dev). This build has no enrolled project signing key, so it cannot authenticate a signed bundle.

**Linux package sizes** — On x86_64 the notification distinguishes a standalone binary, an AppImage and the project's Debian/Ubuntu and Arch/Artix packages. If it cannot identify a system package, it omits the size. For an identified package still uploading, choose **Check Again** later. Run `vsr-app --smoke-test` to see the local choice without a network request. This hint does not authenticate a download or install anything.

**Run tasks from different folders** — Choose **Terminal → Run Task** or press **Ctrl+Shift+B** for build tasks. Filter by folder or label, check the exact command, working directory and environment, then authorize that run. Each folder contributes `.vscode/tasks.json`. Saved workspaces also contribute their `tasks` object. A workspace-level task defaults to the first folder. Use `${workspaceFolder:API}` for the folder named API or `${fileWorkspaceFolder}` for the active document’s folder. A changed definition requires a new preview. Process and shell tasks support platform overrides. Custom shells remain unsupported. In 0.2.4, dependencies in the same file run in sequence unless you [request a local parallel group](#run-a-build-or-test-task).

**Profiles** — Use **File → Preferences → Profiles** or the Accounts menu to open a separate window. Each profile has its own settings, shortcuts, snippets, managed extensions, history and recovery data. `vsr-app --profile "Work" .` opens the profile or creates it if missing. Profiles share your OS permissions and files on disk.

![Profiles window with a saved workspace and the option to open a separate window](docs/profiles.png)

**Manual settings sync** — In **Settings → User → Sync…**, choose **New Sync File…** to export to a new `*.vsrustium-settings.json` file in a folder you synchronize yourself. In another profile choose **Open Sync File…**, review differences, select individual preferences and choose **File → User** or **User → File**. A changed file requires a fresh preview. This transfers up to 16 editor preferences. Inlay hints, parameter hints and semantic highlighting join the original 13. When you create a file the three additions start selected only if explicitly set. Older clients reject files containing any of these additions. Leave those options unchecked when exporting to an older version. Importing an older file keeps the missing settings unchanged. Paths, commands, extensions, secrets and workspace settings are excluded. In 0.2.4, [keyboard shortcuts use a separate file](#share-shortcuts-between-profiles). There is no integrated cloud account or background transfer.

**Sticky Scroll** — Click a pinned scope to return to its declaration. The editor shows up to five lines using cached syntax information or a bounded indentation scan. Above 512 KiB it parses short excerpts for the viewport and each pinned declaration. Complex multiline constructs can lose context at the edges of an excerpt. Set `"editor.stickyScroll.enabled": false` for a specific folder. Use **Explorer → … → Sticky Scroll** or `"workbench.tree.enableStickyScroll": false` to control the parent folders shown at the top of the tree.

**Multi-root workspaces** — Open a folder, choose **File → Add Folder to Workspace** and then **Save Workspace As**. Save again after changing the folder list. Open the saved file with **File → Open Workspace from File** or `vsr-app project.code-workspace`. Right-click a root in Explorer to remove it or choose **Rename Workspace Folder…** to change its label. Neither action changes the directory on disk. **Save Workspace** writes the list, while **Save Workspace As** rebases relative paths. Check references such as `${workspaceFolder:API}` yourself after renaming a label. Adding or removing folders can rewrite the folder list. Quick Open, search and replace span all folders. Only distinct, non-overlapping local folders are supported.

**Local folder URIs** — An entry in `folders` may use `path` or `uri`. For example, combine `{"path":"ui"}` with `{"uri":"file:///home/alex/My%20API","name":"API"}`. On Windows, use a drive such as `file:///C:/Projects/My%20API`. Encode spaces as `%20` and a literal `#` as `%23`. **Save Workspace As** keeps absolute URIs intact. Remote hosts, UNC addresses and ambiguous entries with both fields are rejected.

**Quick Open across folders** — Press **Ctrl+P** and enter `API/src/main.rs` to narrow results to a named root. Append `:12:3` to jump to a line and column. An exact filename takes priority over a partial match in an open tab.

**Language servers and debugging** — The editor sends named workspace folders to language servers. Changing the folder list restarts the session, resends unsaved documents and rejects replies from the old session. A server that advertises workspace folder support shares one session. For a single-folder server the editor starts a process in each additional folder with open files, up to eight processes per language including the first folder. Further folders show a limit in the status bar. Use **Run and Debug** to choose a launch configuration from a folder or the saved workspace. Review the resolved program, directory and arguments. Renaming a folder label may require updating its named variables.

**Source Control** — If the folders belong to different Git worktrees, choose a repository at the top of Source Control before staging, committing or switching branches. Each keeps its own draft message and amend option. The activity badge totals changes across repositories. Explorer badges, gutter markers, blame and Timeline follow each file. Use **Refresh** to discover repositories created after the folders were opened.

**Test Explorer** — Use the activity bar or **Terminal → Test Explorer**. Choose Cargo, Python unittest, pytest or Node.js, check the active folder and interpreter, and confirm trust before running project code. Cargo and Python discovery can run project code. Install pytest in the selected Python environment. Cargo package and target names distinguish identically named Rust tests. Expand the tree, filter, run a test or a group, or rerun failures even when hidden by the filter. Double-click to visit a source location. Failures with a location also appear in Problems. The last eight summaries are kept until the folder or provider changes.

For **JS / TS · node:test**, install Node.js 22.18+ with built-in TypeScript support. Discovery uses Tree-sitter to find literal `test` and `it` calls in conventional test files importing `node:test`, including nested `describe` and `suite` groups. **Auto Discover** refreshes the visible tree after saved file changes using the workspace watcher. **Discover** scans saved files on demand even when Auto Discover is off. Neither scan executes project code. **Run Group** includes nested suites. **Run All** can find dynamic cases. Results for locally declared dynamic tests survive a refresh while their source file is unchanged. Rerun after editing dependencies. Files and groups distinguish identical names. Known ambiguous selections are blocked before execution. Identical paths generated at runtime may still run before Node reports a duplicate. After **Run All**, a duplicate blocks individual runs and coverage for that entry until its source changes or a new run reports unique names. Jest, Vitest, custom loaders and TypeScript syntax requiring a compiler transform are unsupported.

**Debug the test under the cursor.** After Discover, place a single caret in a saved local unittest or pytest case and choose **Testing: Debug Test at Cursor**. Review the file, line, test ID and interpreter. Choose **Start Debugging** to launch debugpy. The list filter and selected row can refer to another test. Moving out of the reviewed case cancels the pending launch. Use the tree to choose a specific parameter when one definition has several test IDs. The source must fit in 1 MiB.

**Debug a Python test** — Install `debugpy-adapter` on PATH. Select one discovered local unittest or pytest case, choose **Debug Test**, check the folder, exact test ID, Python executable and adapter, then choose **Start Debugging**. Save the source first. Parameters are part of the selection. Container runs and other providers cannot use this action.

**Code Coverage** — You can measure selected local Python and node:test cases, use an extension’s Coverage profile, or generate LCOV externally. Open **Code Coverage → Load LCOV** for `coverage/lcov.info` or browse for a report in the active folder. Sort by missed lines, lowest coverage or path. Click a missed line to open the source. The viewer reads line data and caps input at 16 MiB. This viewer does not display branch coverage. Generated tests, custom harnesses, nonstandard module layouts and some doctest filters can limit discovery or navigation.

**Extension recommendations** — Open Extensions and enter `@recommended` to see suggestions from `.vscode/extensions.json` in each folder and from the saved workspace's `extensions` section. Each suggestion shows its source. Already installed packages and IDs in `unwantedRecommendations` are hidden. Choose **Search Open VSX** to look up an ID. Discovery is local and never installs or runs a package.

**Extension installation and updates** — Choose **Extensions → Browse Marketplace** to search Open VSX with system `curl` or choose **Install from VSIX** for a local archive. Online searches and explicit update checks send the query or extension ID to Open VSX. Registry downloads require a matching SHA-256 checksum. This detects a corrupted download but cannot authenticate a publisher. Signature verification and automatic updates are unavailable.

Choose **Versions…** on an Open VSX result to pick a specific stable version. Each page shows compatible builds from up to 100 registry entries. Select **Install…**, check the version, platform and checksum, then confirm or cancel. If you have the extension installed, **Update…** only offers newer releases. Use **Refresh** to retry the page after a timeout.

![Stable versions of the GitHub theme in the VSRustium marketplace](docs/extension-versions.png)

Select a VSRustium-managed extension to **Disable**, **Enable**, **Uninstall** or **Check for Updates**. Review replacements before applying. Stop an active extension host in every window before changing its package. An update keeps a disabled package disabled. The original directory is restored if the replacement cannot be moved into place, with a recovery path reported if restoration itself fails. External VS Code installations are read-only. Running CommonJS code always requires separate approval and uses your account permissions. Review required dependencies separately from optional extension packs. Missing, disabled or cyclic requirements can block activation. In 0.2.4, choose **Show Extension** to inspect an installed requirement, or **Search Open VSX** to look up a missing one by its exact ID. Review and install each package separately. Choose **Back to** followed by the original extension ID to recheck the list. Viewing the list makes no registry request.

**Dev Containers** — Install Docker and the Dev Container CLI (`npm install -g @devcontainers/cli`). Put both on PATH and start Docker. In **Terminal → Dev Containers**, review the folder configuration before confirming trust. Configuration scripts can run on the host. Choose **Start Container** and check terminal output. Reopen the panel to inspect matching containers, status and published ports. Select a running container and choose **Open Container Terminal** for a single shell or **Use for New Terminals** for this folder. Test Explorer requires a separate **Run in Dev Container** choice and trust confirmation. Changing the selected container resets the test session.

To investigate a failed start, select a local project container and choose **Check Startup**. Check the exit code, health, restarts and memory status. **Show Recent Logs** can expose secrets on screen. It shows up to 80 lines of output for this start. If the first lines are missing, **Include 1 Second Before Start** marks older lines as `[before start]`. Some may belong to a previous run. **Refresh Recent Logs** restores the original time range. The snapshot disappears after a minute or when you dismiss it.

![A stopped project container with exit code 7 and four lines recorded just before the start time.](docs/container-startup.png)

To reconnect, start the stopped container and open a fresh terminal. **Use Local Terminals** switches future terminals back to the host. Rebuilding can discard changes inside the container and creates a new ID. Select the new container again. Editing and the Source Control panel use the host. A separate [container status check](#check-git-in-a-dev-container) is available. See the language server and Python debugging instructions above to run those tools inside a pinned container.

**Tasks inside a container** — Connect with **Use for New Terminals**, open **Run Task**, choose the container, approve **Read container folder** and review the resolved command. Process tasks and `/bin/sh` tasks use Linux overrides and the selected root. A custom working directory uses the container’s `/bin/sh`. Avoid secrets in `options.env` because the CLI receives them as command arguments. A failed container task never retries on the host.

### Editing and running projects

- Click a conflict in **Source Control → Merge Changes**. Compare Current and Incoming, inspect Base for diff3 markers, edit Result and choose **Apply Resolution**. **Save and Finish** checks for remaining markers. Stage separately.
- Open an `.ipynb` file and choose **File → Open Notebook Editor → Run Cell**. Confirm local execution only for trusted Python code. **Apply Cell** keeps the result in the document. Save with Ctrl+S after closing the editor. The Python kernel persists between cells until shutdown or close. Install `jupyter_client` and `ipykernel` in your Python environment and set `VSRUSTIUM_JUPYTER_PYTHON` to the absolute path of that interpreter to override the default. Execution is limited to 120 seconds and 32 KiB of text output per cell.
- On Linux, **File → Open Remote Folder** uses SSHFS. Enter `user@host` and an absolute remote path, then choose **Mount and open folder**. Requires FUSE, sshfs, fusermount3, a verified host key and noninteractive SSH authentication. Saves update remote files. Tools run locally. Hot exit stays disabled until disconnect. Save edits and the workspace folder list before switching. Disconnect restores the named local workspace. If the mount disappears, use **Save As** outside the mount to rescue unsaved work. In 0.2.4, save all other changes and open **File → Open Remote Folder** again. Under **SSHFS mount lost**, check the host and path before choosing **Reconnect**. This creates a fresh mount for the same folder and closes clean tabs from the old mount. Reopen files from Explorer. If VSRustium cannot verify that the mount disappeared, it leaves the session alone. **Terminal → New SSH Terminal** also works independently.
- Use **Extensions → More Actions → Install from Folder** for declarative packages. For trusted unpacked CommonJS extensions, choose **Run Local Node Extension** and confirm the folder. Registered commands appear under **Extension** in the Command Palette. Use **Extensions: Stop Extension Host** to stop the process. Requires Node.js 20+ on PATH. The host supports one extension per window, command registration, messages, workspace folders, active editor snapshots up to 2 MiB and one edit transaction per command. The extension receives the active buffer, including unsaved text, when you approve it and on each command. Editor and text change events describe the difference since the previous snapshot. Changing the workspace or folder list stops the host. There is no continuous event stream, implicit activation, webview support or full VS Code API compatibility.

**Trust warning** Both Node extensions and Python cells execute locally with your account permissions, including access to files and the network. Only open trusted remote projects.

## Daily workflow

- **Ctrl+R** filters recent workspace folders. **Ctrl+Shift+T** reopens the most recently closed file from disk at its previous cursor position. This history holds 32 paths and skips missing or already open files.
- Set `"window.restoreWindows": "one"` in user settings to reopen your latest local folder on startup. A command-line path takes priority. Use `--new-window` to skip automatic folder selection.
- One window per profile owns recovery for a workspace. Other windows prompt before closing dirty tabs. When profiles edit the same file, saves check for conflicts under a shared lock. Save As refuses to take over another open editor's path. A failed write leaves edits and undo history intact.

### Custom themes

Choose **File → Preferences → Import Color Theme** or search for **Import Color Theme** in the Command Palette. Select a self-contained VS Code JSON or JSONC theme up to 4 MiB. VSRustium copies the theme to its local extension directory. Choose a unique name. For themes with relative includes, use a complete declarative extension folder instead.

Try [Borealis](https://github.com/pon4ikisdonut/VSRustium/blob/v0.2.2/docs/themes/Borealis.json). Switch themes with **Ctrl+K Ctrl+T** or the Settings dropdown.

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
- **[Edit two files side by side](#two-editor-groups).** Use `Ctrl+1` and `Ctrl+2` to move between the two panes.
- **Search and replace.** Press **Ctrl+Shift+F** to search one line at a time across the workspace. Expand Replace, enter a replacement and press Enter to review it. In a multi-root workspace the folder label distinguishes files with the same name. Previews show the first change on each line and mark spaces with · and tabs with →. **Replace All** writes only reviewed rows, skips files changed after preview and preserves line endings. Expand **Skipped files** to inspect conflicts and errors when applying the plan. The preview itself excludes files over 4 MiB, binary files, non-UTF-8 content and files the editor cannot read. Narrow the search if the preview exceeds 5,000 matching lines or 32 MiB of text across folders.
- **Work with Git.** Review side-by-side diffs and inline blame, stage or discard changes, commit or amend, switch branches, stash, fetch, pull and push using the local Git CLI.
- **Run commands.** Open multiple PTY terminals, split a terminal or maximize the panel. Filter Problems, Output and Debug Console entries.
- **Recover edits.** Unsaved edits and local history are stored unencrypted in the app data directory. To disable them, set `"files.hotExit": "off"` and `"workbench.localHistory.enabled": false` in user settings. Changes apply to the open window. Existing backups remain on disk. When re-enabling recovery, earlier unclaimed drafts are preserved separately as a `.previous` file.
- **Customize the workbench.** VSRustium has ten built-in themes, including Midnight Tide, Ember, Orchid, Parchment, Glacier and High Contrast Light. Preview with the arrow keys in the theme picker and press Esc to cancel. The Extensions view reads manifests and can optionally inspect `~/.vscode/extensions`.

Files over 512 KiB use viewport-based syntax highlighting and a sampled minimap.

## Language servers and debugging

**Local servers start disabled.** Open a folder, select **LSP off** in the status bar or run **Manage Language Server Trust** in the Command Palette. Inspect the folder paths before choosing **Trust and Enable**. Servers can read unsaved files and run build scripts or plugins on your computer. **Keep Off** preserves ordinary editing and syntax highlighting. Use **Stop Local Servers** in the same dialog to revoke permission. The choice lasts for the current folders in this window. Adding or removing a folder, opening another workspace or restarting requires another review. Dev Container servers have a separate approval.

VSRustium discovers these optional language servers on `PATH` and communicates over stdio.

| Language | Executable |
| --- | --- |
| Rust | `rust-analyzer` |
| JavaScript and TypeScript, including JSX and TSX | `typescript-language-server` |
| Python | `pyright-langserver` |
| Go | `gopls` |
| C and C++ | `clangd` |

Depending on the server, the editor supports diagnostics, hover, completion, parameter hints, definitions, references, rename, quick fixes, document symbols and formatting. Tree-sitter highlighting works independently of language servers. Servers that support workspace folders share a session. Other servers can run in up to eight folders per language. After a disconnect, the replacement session receives the current open buffers, including unsaved text. Stale responses from older sessions are ignored.

For debugging, install `lldb-dap` or `debugpy-adapter` on `PATH`. In Run and Debug, enter a program manually or select a profile from each folder's `.vscode/launch.json` or the saved workspace's `launch` object. Press `F5`, review the resolved program, arguments, working directory and environment, then choose **Trust and Start**. A changed target needs a new review. Set breakpoints, step through code, inspect the stack and variables, or evaluate expressions in the Debug Console. Compound launches and attach remain unsupported. Development builds support local `preLaunchTask` as described above.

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
- **Python 3:** the LSP and DAP integration tests run mock servers with `python` on Windows and `python3` on other platforms.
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

## Performance

In paired local Windows GNU release builds, median warm opening of an 8 MiB UTF-8 file with a BOM and CRLF fell from 37.43 ms to 23.07 ms. Inserting one character into a 32,768-character Unicode line took 4.2 µs in the editor model, down from 157.4 µs. Search and Quick Open were slightly slower in the second run. See [measurement conditions and scripts](docs/PERFORMANCE.md) for startup, memory, idle CPU and the limits of these measurements.

## Build & Run

```bash
# Build the entire workspace (debug)
cargo build --workspace

# Run VSRustium opening the current directory
cargo run -p vsr-app -- .

# Run CLI checks without requiring a display server
cargo run -p vsr-app -- --help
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

Open Settings with `Ctrl+,`, choose a scope, edit the controls or the JSONC document and press `Ctrl+S`. In a single folder, `.vscode/settings.json` overrides user settings. For a saved workspace, choose **Workspace** to edit the `settings` object in the `.code-workspace` file. Select a folder to change its editor options, whitespace rules and `files.exclude` filters. Folder settings apply to files in that folder, including the destination of Save As. Workspace and folder settings use an explicit allowlist and cannot override `terminal.integrated.shell`, `update.mode`, or `workbench.localHistory.enabled`.

Auto Save defaults to `off`. Set `files.autoSave` to `afterDelay`, `onFocusChange` or `onWindowChange`. The delay defaults to 1000 ms and is controlled by `files.autoSaveDelay`. Auto Save skips untitled documents and stops if a file has changed on disk.

`Ctrl+K Ctrl+S` opens Keyboard Shortcuts. Choose **Open JSON** or run **Preferences: Open Keyboard Shortcuts (JSON)** to edit the file. Saving a valid file reloads bindings immediately. Invalid JSONC leaves previous bindings active.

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
| Open Keyboard Shortcuts | `Ctrl+K Ctrl+S` |
| Quick Open | `Ctrl+P` |
| Open the selected file beside the active editor | `Alt+Enter` in Quick Open |
| Search from the current file's breadcrumbs | `Ctrl+Shift+.` |
| Go to line / document symbol | `Ctrl+G` / `Ctrl+Shift+O` |
| Expand / shrink selection | `Shift+Alt+Right` / `Shift+Alt+Left` (macOS uses `Ctrl+Cmd+Shift` with the arrows) |
| Next / previous problem in files | `F8` / `Shift+F8` |
| Next / previous problem in this editor | `Alt+F8` / `Shift+Alt+F8` |
| Go Back / Go Forward | `Alt+Left` / `Alt+Right` |
| Go to Bracket | `Ctrl+Shift+\` |
| Build task picker | `Ctrl+Shift+B` |
| Markdown preview | `Ctrl+Shift+V` |
| Settings / color theme | `Ctrl+,` / `Ctrl+K Ctrl+T` |
| Toggle sidebar / bottom panel | `Ctrl+B` / `Ctrl+J` |
| Explorer / Search / Source Control | `Ctrl+Shift+E` / `Ctrl+Shift+F` / `Ctrl+Shift+G` |
| Run and Debug / Extensions / Problems | `Ctrl+Shift+D` / `Ctrl+Shift+X` / `Ctrl+Shift+M` |
| Save / save all | `Ctrl+S` / `Ctrl+K S` |
| Toggle split view | `Ctrl+\` |
| Focus the first / second editor group | `Ctrl+1` / `Ctrl+2` |
| Find / replace in editor | `Ctrl+F` / `Ctrl+H` |
| Find / replace in files | `Ctrl+Shift+F` / `Ctrl+Shift+H` |
| Copy / cut current line without a selection | `Ctrl+C` / `Ctrl+X` |
| Toggle line / block comment | `Ctrl+/` / `Shift+Alt+A` or `Ctrl+Shift+A` |
| Add / remove line comment | `Ctrl+K Ctrl+C` / `Ctrl+K Ctrl+U` |
| Go to the beginning or end of the document | `Ctrl+Home` / `Ctrl+End`, add `Shift` to select |
| Toggle indentation or column zero / move to the end of each line | `Home` / `End` |
| Delete / select line | `Ctrl+Shift+K` / `Ctrl+L` |
| Insert line below / above | `Ctrl+Enter` / `Ctrl+Shift+Enter` |
| Undo / redo | `Ctrl+Z` / `Ctrl+Y` |
| Completion / parameter hints | `Ctrl+Space` / `Ctrl+Shift+Space` |
| Definition / peek / references / rename | `F12` / `Alt+F12` / `Shift+F12` / `F2` |
| Quick fix / format document | `Ctrl+.` / `Shift+Alt+F` |
| Toggle terminal / new terminal | `` Ctrl+` `` / `` Ctrl+Shift+` `` |
| Terminal copy / paste | `Ctrl+Shift+C` / `Ctrl+Shift+V` |
| Start or continue debugging / stop | `F5` / `Shift+F5` |
| Toggle breakpoint | `F9` |
| Step over / into / out | `F10` / `F11` / `Shift+F11` |
| Full screen outside a debug session | `F11` |

## CI

[GitHub Actions](.github/workflows/ci.yml) checks pushes and pull requests to `dev` and `main`. Linux checks formatting, Clippy, workspace tests, each crate independently, packaging fixtures and the headless CLI. A separate Linux job checks the minimum Rust version. macOS and Windows check all targets, run tests and exercise the CLI.

A `[BUILD]` marker in the head commit of a branch push, a version tag or a manual CI run requests packages. All package jobs use the same Cargo version and Git commit. macOS builds separate Intel and Apple Silicon bundles. The Windows job checks the portable ZIP and its SHA-256. Linux builds on Debian 12, exercises keyboard edits and interrupted-session recovery under Xvfb, compares the Debian executable, builds and checks a reproducible AppImage, then builds the Arch/Artix package in a disposable Arch container. The PKGBUILD pins the Debian package checksum. Clean Debian 12, Ubuntu 24.04, Arch and Artix containers install the packages and run the installed binary and AppImage as an ordinary user. Release artifacts include the commit in their names. Publishing a stable release is a separate maintainer action.

If GitHub cannot allocate an Apple Silicon runner, a manual CI run can select `macos-15-intel`. The same macOS job checks the workspace on its host and builds both architectures. A cross-built bundle still needs a check on its target hardware.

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
