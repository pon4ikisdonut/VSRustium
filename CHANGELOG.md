# Changelog

## [Unreleased](https://github.com/pon4ikisdonut/VSRustium/compare/v0.2.4...dev)

### Added

- Use the keyboard to open and collapse Explorer sections. Search the Command Palette by exact title, words or ID. Long tab labels keep the part that differs between paths.
- Inspect a failed test beside its source and open that specific run. In a single folder, pick an installed extension from the current profile for test discovery.
- Observe selection and expansion events in a native extension tree. Running a row command still needs confirmation.
- Use the default Linux Dev Container workspace path when Docker confirms a direct bind of the open folder and the configuration names the remote user.
- Accept a plain completion edit from the language server near the caret. For two ranges, choose whether to insert or replace. Server filter text can differ from the displayed label.
- Run a discovered test from the gutter in a saved local file. Review a single-file extension test selection for another run after manual saves.
- Split a notebook cell or join adjacent compatible cells. Undo restores the original notebook in one step.
- Focus an adjacent terminal pane, search by name or number, detach a split or confirm closing just the active terminal.
- Switch between named Output channels from approved Node commands. Clear a single channel without losing another extension report.
- Use `/${localWorkspaceFolderBasename}` as a path segment in a verified Docker workspace bind.
- Use `Alt+Enter` or the split button in Quick Open to keep a draft visible beside a result. Highlights span names and directories. The palette shows shortcuts and a gear for built-in commands.
- Distinguish matching tab names by folder and choose a label format. Drag Activity Bar icons to reorder them and use the context menu to change which views stay pinned.
- Configure vertical and horizontal scrollbars and the minimap slider per folder. The title field, tab strip and default sidebar width now follow the available space.
- Open or preview implementations and type definitions with an approved language server. If indexing is still in progress, an empty reply suggests trying again later.
- Review a saved result in Merge Editor and stage only that file. Cancelling leaves the Git index unchanged.
- Start a local foreground task after one background process reports readiness. The plan stops the process when the foreground task ends.
- Rerun a selected JavaScript or TypeScript `node:test` group after a manual save. Review the selection again if the list of tests changes.
- Inspect a local project container’s exit status and request recent logs, including early messages recorded just before startup.
- Move, expand, maximize and restore two editor groups without losing their drafts.

## [0.2.4](https://github.com/pon4ikisdonut/VSRustium/compare/v0.2.3...v0.2.4) — 2026-12-30

### Downloads

- Windows x64 portable ZIP, Linux x86_64 standalone and AppImage, Debian/Ubuntu DEB, Arch/Artix pacman package and PKGBUILD.
- macOS ZIPs for Apple Silicon and Intel. Both app bundles use ad hoc signatures and lack Apple notarization.
- Match each ZIP to its SHA-256 file. Use SHA256SUMS for the Linux files. Installation remains manual.

### Project readiness

The [20-workflow estimate](docs/PARITY.md) rises from 67.5% to **70%**. Eight workflows qualify for everyday use and twelve remain partial. Local multi-root workspaces gained half a point after testing same-name files, folder settings, repository isolation and workspace saves. Two editor groups, a local extension host and manual update installation are still limits.

### Added

- Prioritize plain-text IntelliSense matches before limiting the popup to 40 suggestions. Respect server sort keys, preserve typed Unicode prefixes and ignore stale replies.
- Compare two compatible runs in Test Explorer. Filter changed outcomes and see which cases started failing or recovered.
- Choose one workspace folder in Quick Open, then open a file by name and location. The folder picker also works without an active file.
- Browse local declarations in Outline with language servers off. Unsaved method names and nested functions update as you edit.
- Review a `workspaceContains` match for the active file’s folder in a saved multi-root workspace. This activation sends one folder to the Node host and omits the active editor.
- Search and replace inside a selection. Press `Alt+L` or `Cmd+Alt+L` on macOS to toggle the range. Use Tab and Shift+Tab to move between Find and Replace.
- Search terminal output by whole word, regular expression or both. The count warns when a long line was skipped.
- Insert linked fields from a trusted local extension with `SnippetString` and `TextEditor.insertSnippet`.
- Choose a stable Open VSX version to install or upgrade. Refresh the list or retry after a timeout.
- Reconnect a lost Linux SSHFS mount after saving drafts outside the remote folder.
- Fold or expand nested blocks together and fold all blocks at a chosen depth from 1 to 7.
- Find a declaration in the current file with `Ctrl+Shift+O` even when only a local syntax tree is available. Start with `:` to group symbols by kind.
- See which lines tests covered in the editor and jump to a missed line in either direction. A draft hides the marks until the file and report match again.
- Click a function or enclosing symbol in the breadcrumbs. Choose a full path, the last symbol or no symbols independently of the file path.
- Inspect the working copy, staged changes and untracked files in a Git stash without applying it.
- Let a trusted Node command reveal and select text in its active local editor with `showTextDocument`.
- Press F8 or Shift+F8 to visit problems across files. Hold Alt as well to stay in this editor. Step through results, see the message and return with Back.
- Expand a selection from a word to an expression or enclosing block. Shrink restores the earlier selections without changing text history.
- Compare a Timeline commit with the current draft, even when Git recorded the file under another name.
- Deactivate breakpoints and logpoints together during debugging, then restore their individual settings.
- Open a file position such as `src/main.rs:7:5` from a local shell with Ctrl+click or Cmd+click. Back returns to the original editor.
- Follow required extensions and optional pack entries. Review one exact Open VSX result and return to the original package after installing.
- Match local inlay hints relative to a language server’s file URI or workspace folder.
- Review the local unittest or pytest cases in one open file and run them on each manual save of changes. Turn off Continuous Run from the Testing sidebar.
- Rename a local profile and reopen it by its new name. The profile keeps its original storage and recovery files.
- Copy a notebook cell above or below the original. The copy keeps source and attachments and starts without execution results.
- Press F2 in Explorer to rename the selected entry while keeping an open draft and its Undo history.
- Review the local Python test at the caret and launch it with debugpy even when the tree filter hides the case.
- Use word ranges, position comparisons, range arithmetic and coordinate validation in reviewed CommonJS commands.
- Find now stores compact character spans. It calculates full byte and line ranges on demand and measures the visible part of a dense row in one pass.
- Select whole words or literal selections across a file with Ctrl+Shift+L or Ctrl+F2. Alt+Enter in Find and Replace turns the current matches into selections, including regex matches. Ctrl+D now searches the rope without storing every match.
- Focus the Explorer tree with Ctrl+Shift+E. Navigate with the arrows, Home, End and Enter, then return to the editor with Escape.
- Run all tests, rerun the previous selection or its failures and cancel an active run from the Command Palette.
- Expose multiple selections and a single undoable edit to reviewed local Node commands. Validate UTF-16 positions and the 2 MiB limit on both sides.
- Stack two editor groups, rotate them, resize the divider and restore the layout on reopening the session. Use Zen Mode to hide the surrounding panels temporarily.
- Hold Shift+Alt and drag to edit a column. Alt+click toggles a caret. The Selection menu can add cursors above, below or at line ends and copy lines in either direction.
- Undo a continuous run of typing across multiple selections in one step. Copy Line preserves mixed separators inside the copied block and keeps breakpoints on the original rows.
- On Linux, Shift+Alt+Down now adds a cursor below. Copy Line Down moves to Ctrl+Shift+Alt+Down.
- Nest local sequential and parallel tasks. Review each dependency, share a setup command across branches and run up to four commands at once.
- Duplicate selected settings and shortcuts from an existing profile. Review the individual rows before creating the copy.
- Run the Python cells above the current cell or from the current cell down. Apply completed results in one undoable edit.
- Match the update notification to a Debian/Ubuntu package, Arch/Artix package, AppImage or standalone Linux download on x86_64.
- Find a symbol with `Ctrl+T` in the active file’s language and workspace folder.
- Preview Rust references and implementations from Code Lens. The preview understands Windows drive-letter case and escaped file names.
- Run a discovered Cargo test at the cursor or run the tests in its source file. Keep package, target and module identity.
- Choose actions on information, warning and error messages from an approved Node command.
- Pin and remove recent folders and workspaces on Welcome or in the searchable `Ctrl+R` list.
- Fold and unfold one block or the whole file from **View → Folding** and the keyboard.
- Inspect Code Lens titles from a local language server and go to the corresponding lines.
- See the last test run and clear the tree filter even when it hides every result.
- Inspect Git status inside a trusted local Linux Dev Container. Review the running instance, folder and user before requesting a one-minute snapshot.
- Run the `node:test` case at the cursor. The command keeps the enclosing suite when another test has the same name.
- Jump to a matching bracket with `Ctrl+Shift+\` or select the pair from the Selection menu.
- Return to an unchanged position and selection after a line or symbol jump. The menu, title bar, palette and `Alt+Left` and `Alt+Right` share one history.
- Read the active editor’s indentation and display preferences from an approved CommonJS command.

- Find or replace a selection across files with `Ctrl+Shift+F` or `Ctrl+Shift+H`. A changed query invalidates the previous replacement preview.
- Copy or cut the current line without a selection. Paste it above the cursor in the same window, or turn off `editor.emptySelectionClipboard`.
- Review a local test task from the active folder with **Tasks: Run Test Task**.
- Transfer inlay hints, parameter hints and semantic highlighting in local profile templates and manual settings sync. Omit those keys when exchanging files with older clients.
- Enter plain text in a trusted Node extension command. Lists and text inputs share a limit of four prompts per command.
- Check a signed package against the local Windows, glibc or macOS version with `--verify-update-host`. The project still needs a reviewed signing key before any package can pass verification.

- Search and replace inside one Explorer folder. Check the displayed root and path, then clear the scope to search the workspace again.
- Compare the active editor, including a draft, with the same path on a local Git branch. Moving between changes keeps the controls in place.
- Compare a local draft with the saved file. Navigate changes with `F7` and `Shift+F7` or refresh the disk snapshot. The warning for an external change now wraps actions in narrow panes and offers the same comparison.
- Search the active terminal's screen and scrollback. Enter and Shift+Enter navigate across wrapped lines. The terminal parser now supports scrolling more than one screen into history in debug builds.
- Run the discovered unittest method or pytest function under the cursor. A parameterized function runs all its discovered cases.
- Add one line-comment layer with `Ctrl+K Ctrl+C` or remove one with `Ctrl+K Ctrl+U`. Both commands also appear under Edit.
- Match language server inlay hints by local file pattern. Hints refresh when a server reports that indexing finished, even after an empty response.
- Hold `Ctrl+Tab` to choose a recent editor. Reverse with Shift and cancel with Escape. The picker shows unsaved changes and workspace folder labels.
- Run the discovered unittest, pytest or node:test cases in the current saved file, including tests hidden by the view filter.
- Parse multiline diagnostics from local tasks. A repeated final pattern can report multiple problems under one filename.
- Review conflicting extension recommendations from a workspace and its folders. Approved Node commands can now present native single- and multiple-choice lists through `showQuickPick`.
- Inspect published ports for the selected local Docker container. Copy a loopback address after checking that the endpoint and bindings still match.
- Stage or unstage a group of changes from the inline or side-by-side Git diff. Both open comparisons update without rewriting the file.
- Press `Ctrl+K V` to preview unsaved Markdown beside the editor. On narrow windows the live preview moves below the text.
- Switch between Seti, monochrome and hidden file icons in the active profile. A short search no longer clips the next list of results in Quick Input.
- Rename a running terminal and switch to the next or previous session from the Command Palette.
- Sort selected rows or the full document in either direction and delete exact duplicate lines. Undo restores the previous text and markers.
- Filter Test Explorer by status, combine statuses with a name and exclude a result with `!@failed`. Rerunning failures still includes hidden tests.
- Preview task lists, fenced code and tables with escaped pipes in Markdown files and notebook cells.
- Pin an editor to keep it through bulk close, workspace changes and session recovery. Open a file at a line and optional UTF-16 column with `vsr-app -g path:line:column`.
- Peek at a definition with `Alt+F12`. The read-only preview includes unsaved changes in open workspace files.
- Select a local or cached remote branch from Source Control or the status bar. Review both commits before creating a local tracking branch.
- Run two to four independent local prerequisites together with `"dependsOrder": "parallel"`. A debug configuration can select the default build task from its own folder.
- Run a notebook in a fresh local Python kernel, inspect completed cells and apply their results together. Clear output for one cell or the entire notebook. Each operation has a single Undo step.
- Exchange selected keyboard shortcuts between profiles through a separate sync file. Number repeated Emmet elements and attributes with `$`, `$$` or a starting index.
- Review a local extension activation when the folder contains a matching literal file. Sort coverage by the lowest percentage in Test Explorer.
- Search from a breadcrumb with `Ctrl+Shift+.`. Move up or down the path using Left and Right, or return to all files with Backspace. Reorder roots in Explorer and drag a tab into a second editor.
- Choose a named terminal profile for one session or make it the default for new and split local terminals. Changing the default preserves the rest of the User JSONC file.
- Create a local Git branch from the selected repository after checking its starting commit.
- Edit notebook cells with the keyboard. Add, move and delete cells, preview local Markdown, run a code cell with `Ctrl+Enter` and apply with `Shift+Enter`. Applying a result never runs the cell again.
- See type and parameter hints at the ends of visible lines when an approved language server supplies them.
- Preview Python test definitions from saved source before importing any project modules. Run the collector explicitly to get actual parameterized test IDs.
- Review a native tree view before activating its extension. Test Explorer supports tagged Run and Coverage profiles and provisional progress. In multi-root projects it can start a test-only host for the folder of the active file.

### Improved and fixed

- Release the profile name lock explicitly so a duplicated file handle cannot prolong it.
- A new Split Down or Split Right takes keyboard focus. Quick Open keeps the original document in the first group. A short divider drag now survives a move and release in the same frame.
- Restore Explorer focus after dismissing a title menu with Escape. Prevent Alt shortcuts on X11 from inserting the shortcut letter in Find, Replace or the current document.

- Skip shadowed shortcut rules when duplicating a profile or exporting shortcuts. A rule hidden by an excluded command must not become active in the destination.
- Keep Cargo test links and exact file selection when Cargo reports a different spelling of the same workspace path on Windows or a directory alias on Unix.
- Restore a selection with one Undo after typing a replacement word. A long typing burst no longer rescans all prior keystrokes. See the [21-sample history timings](docs/PERFORMANCE.md#grouping-a-burst-of-typed-characters).
- Keep crossed brackets out of the matched-pair highlight. Valid enclosing pairs remain available.
- Check the authenticated Windows portable ZIP snapshot for unexpected paths, conflicting headers, bad CRCs and the expected executable architecture and version. The signing key remains unenrolled.

- Keep the staged hunk and unrelated changes visible when a background Git status read finishes after the index write.
- Isolate concurrent Jupyter kernels from the shared IPython history database. Each kernel's input history lives in memory until shutdown.
- Keep the Test Explorer filter, results and output visible together when discovery finishes. Recognize the Markdown preview shortcut when the desktop delivers only the modified V release.
- Convert between editor rows and UTF-16 language server positions for mixed line endings. Send a full snapshot for a change inside a CRLF pair and resume incremental updates on the next ordinary edit.
- Distinguish same-name drafts and display hidden directional controls explicitly when closing editors or switching folders.
- Restore one copy of each live draft when revisiting an unchanged workspace checkpoint. Keep edits from a different window available. Protect tabs pinned during a pending bulk close.
- Use `Alt+R` in Find without opening the Run menu. Keep menu mnemonics out of active inputs and dialogs. Display control characters and text direction overrides explicitly during review (#85, #86).
- Keep syntax positions and breakpoints consistent through changes to CRLF, standalone carriage returns and Unicode line separators. Restore the viewport after Undo and Redo (#91).
- Send one interrupt for `Ctrl+C` without a terminal selection. Killing a Unix terminal no longer submits the partially typed command.
- Preserve notebook metadata, selections and breakpoints around edited outputs. Stop Run All on the first failure.
- Handle runtime registration and removal of named hint providers. Bound large language server responses and allow a slow debug launch its own startup interval.
- Recheck file identity when starting tests and extensions. Check the selected repository for unsaved edits before switching branches.
- Keep the working directory for Windows Command Prompt in projects with spaces or Unicode names. Resolve workspace titles and tab paths independently of folder order.
- Handle custom Git conflict marker widths from 3 to 128 characters. Keep literal separators and reject ambiguous input.
- Accept semantic token deltas and bounded range responses. Recover from an invalid delta with a fresh full request. Give slow language servers and debug adapters a separate initialization timeout and stop abandoned launches.
- Protect unapplied notebook drafts on close. Handle two windows creating the same profile lock on macOS and preserve the losing writer's edits.
- Refresh visible hints when a server alternates between invalidating its snapshot during indexing and missing a deadline. Switching files or disabling hints cancels the pending refresh.
- Ignore a repeat click on a hunk button when the next group slides into the same position after a refresh.
- Keep runtime tests and debug controls in place when a Python source preview arrives. The preview has its own cancel button.

### Performance

- Find Next and Previous avoid collecting all matches for one jump. Replace All groups nearby changes across unchanged rows. The [8,192-row measurement](docs/PERFORMANCE.md#replace-all-across-short-gaps) fell from 28.36 to 0.94 ms on Debian under WSL2. If a replacement would exceed the text, edit or capture limits, the editor explains the limit before changing the document.
The desktop now looks for language servers and debug adapters in the background and shares repeated lookups within one scan. On a WSL2 installation with a 71-entry search path, the median time to the first visible empty window fell from 1,554 ms to 222 ms. See [the startup comparison](docs/PERFORMANCE.md#background-tool-discovery).

Quick Open keeps the best 100 matches and ranks large searches off the UI thread. For a fixed 100,000-path list, median ranking time for `rs` fell from 69.5 to 32.7 ms on Windows GNU and from 59.7 to 23.3 ms on Debian under WSL2. [Reproduction steps](docs/PERFORMANCE.md#quick-open-ranking) include the scope of the measurement.

### Updates

- Compare a local file with the exact release name, size and SHA-256 from GitHub. Copy the expected hash or cancel a running comparison. Publisher authentication and installation remain separate steps.
- `--verify-update-package DIRECTORY CHANNEL RUNTIME` checks a local download against a signed catalog, the build OS and CPU, a chosen channel and a declared runtime. It does not detect or modify an installation.

- Check for Updates now shows the Apple Silicon or Intel ZIP size for the running Mac build. If the matching download is still pending, use **Check Again** in the notification.
- On builds with a reviewed public key, `--verify-update-asset FILE` checks one local package against a signed manifest for the running OS and architecture. The separate full-directory check still requires the complete release.
- The [offline audit](docs/update-signing.md) now checks the twelve ordinary release files, including both Mac bundles and their checksums. Verification fixtures cover both manifest versions. No project key is enrolled, so installation remains manual.
- A manual CI run can choose an Intel Mac when the default runner is unavailable. Development packages are available from successful marked [Actions runs](https://github.com/pon4ikisdonut/VSRustium/actions/workflows/ci.yml?query=branch%3Adev).

## [0.2.3](https://github.com/pon4ikisdonut/VSRustium/compare/v0.2.2...v0.2.3) — 2026-12-28

### Downloads

- Windows x64 portable ZIP and Linux x86_64 standalone, AppImage, Debian/Ubuntu and Arch/Artix packages.
- macOS app bundles for Apple Silicon (arm64) and Intel (x86_64). Each ZIP has a SHA-256 file. The bundles use ad hoc signatures and have no Apple notarization.

The [workflow score](docs/PARITY.md) remains **67.5%**. The fixes improve existing workflows without changing their coverage categories.

### Workbench

- Optionally expand HTML and CSS abbreviations with Tab in small documents. Enable the setting in User Settings. Existing snippets, popup completion and shortcut overrides have priority.
- Let extension test adapters cancel discovery, runs and coverage without losing the host. Ignore unfinished results and stop a host that fails to return within two seconds.
- Match named folders in Quick Open and prefer an exact filename over a partial match in another open tab.
- Open local `file:///` folders alongside relative paths in a `.code-workspace` file. Keep their original URI spelling on Save As and check the size of the existing destination before overwriting it.
- Add an optional [Wayland check](scripts/check-wayland-desktop.sh) for typing, CSS expansion, Undo and Ctrl+Shift+X under Weston.
- Expand common CSS declarations with the **Expand Abbreviation** command. An existing terminator is preserved. One Undo restores the original shorthand and caret.
- Choose Python for one notebook session and review the interpreter, working directory and cell before starting a local kernel. Cancelling preserves unapplied edits.
- Route Ctrl+Shift+X to Extensions when the desktop delivers it as Cut. Respect custom shortcuts, preserve ordinary clipboard actions and handle shifted copy in the terminal.
- Review Node launches in the editor even when the desktop has no Zenity installation. Recheck approved files before replacing the current host.
- Open History in Test Explorer to compare recent runs, search failures and revisit a recorded source line. The last eight runs stay in memory for the current workspace session.
- Inspect local language servers in Manage Language Server Trust. Stop a server without open documents to free its slot while keeping the other servers and the current trust decision.
- Activate an installed CommonJS extension for the active file’s language from the Extensions panel after reviewing the package and editor. Opening a document alone never starts the extension.
- Display bounded, static PNG output in notebooks. Interrupt a running cell and keep the Python kernel when it acknowledges cancellation.
- Load missing Base sections for ordinary Git text conflicts. Compare the regenerated conflict with the document before offering Base choices.
- Run a reviewed local preLaunchTask from a named debug configuration. Stop the launch if a prerequisite fails or a reviewed file changes.
- Create a profile with reviewed editor preferences, appearance or supported keyboard shortcuts from the active profile.
- Require confirmation for Amend through both the palette and Source Control. Suspend global shortcuts during dialogs and cap the Debug Console history (#50–52).
- Show the actual edited text in rename previews and bound snippet expansion (#48, #49).
- Keep Sticky Scroll and the editor on the same document byte offsets. Use the same syntax parser for large-file headers and visible text, and discard stale trees when crossing the 512 KiB limit (#53).
- Require SSHFS symlink containment, resolve unmount and test cancellation tools by absolute path and check Git discard targets before removing untracked files (#45).
- Constrain file creation and deletion to the selected workspace. Recheck remote writes and keep extension themes and their includes inside the extension directory (#46, #47).
- Bind local extension installation to the exact reviewed files. Reject redirected or non-private local history snapshots (#42, #43).
- Limit project settings to 1 MiB and reject linked settings files. Create private temporary files on Unix and reject nonlocal language server file URIs (#37, #38, #40).
- Resolve adapters and servers using absolute PATH entries. Isolate Node extension launches from inherited startup options and show debugger environment overrides before approval (#39, #41, #44).
- Ask before starting any local language server. Limit the approval to the folders in this window. Stop the servers from the same review (#35).
- Preserve the launching shell’s PATH in Windows terminals, including compiler directories added for the current session. Explicit task environment values still take precedence.
- Show local task diagnostics for GCC, TypeScript and custom single-line matchers. Link Problems to source locations and clear stale task results after edits.
- Display trees from approved local extensions. Load child items on demand and require confirmation for tree commands. Pass the host bridge over stdin and preserve Unicode line separators inside documents.
- Launch Python debugging inside a trusted single-folder Linux Dev Container. Confirm the exact Docker target and command, translate source paths and reject stale approvals.
- Move periodic Hot Exit writes off the UI thread. Retain the recovery lock through each write and commit the latest edits or the explicit discard on exit. Measure first text and input latency under an isolated X11 display.

## [0.2.2](https://github.com/pon4ikisdonut/VSRustium/compare/v0.2.1...v0.2.2) — 2026-12-28

### Project readiness

The [20-workflow estimate](docs/PARITY.md) remains **67.5%**. The updates below extend existing workflows. The same seven qualify for everyday use and thirteen remain partial.

### Fixes

- Restrict workspace and `.code-workspace` settings to an explicit allowlist so untrusted repositories cannot override `terminal.integrated.shell`, `update.mode`, `workbench.localHistory.enabled`, or arbitrary keys (while keeping `files.autoSave`, `files.autoSaveDelay`, and `files.hotExit`).
- Harden background Git reads by clearing inherited `GIT_*` overrides, disabling lazy fetch, replace objects, pager, `core.fsmonitor`, `textconv`, and external diff drivers.
- Escape ASCII and Unicode typographic single-quote delimiters (`U+2018..=U+201B`) in Windows PowerShell shell tasks and resolve `powershell.exe` from `System32`.
- Recover update checks after a clock rollback or stale rate limit. Apply the same release version rules to downloaded and cached metadata. Use system curl for Open VSX.
- Keep terminal and language-tool I/O responsive, bound protocol queues, and clean up failed PTY launches. Refresh syntax trees when incremental edits are unavailable.
- Preserve selections during line and case commands, handle nested snippet placeholders, and report malformed key chords and JSONC comments.
- Watch changes relative to each project root and rank adjacent Unicode matches correctly. Handle dangling links as existing directory entries and scope Unix file locks to the current user.
- Handle untracked Windows paths, unborn Git branches and multi-file diff headers. Allow reapplying a Watch expression without treating it as its own duplicate.
- Reject duplicate LSP edits targeting the same file through aliases. Check the remote mount before applying changes to unopened files.
- Run container tasks from a custom directory with a POSIX shell. Accept supported three-part glibc versions in Debian package audits.

### Changes

- Preserve comments and per-folder metadata when renaming roots or saving a workspace elsewhere. Refuse writes over changed folder definitions or unsaved workspace JSON.
- Run selected Python tests once and inspect line coverage in Test Explorer. Reject changed files, stale selections and incomplete reports.
- Disable a managed extension for one project, stop affected running commands and retain profile-wide restrictions across updates.
- Add a searchable keyboard shortcut editor, key recording, conflict checks, removal and reset. Keep JSONC comments and update the menu and palette after a change.
- Resolve sequential task dependencies by label, preview the entire plan and stop before the next step on failure, cancellation or a changed definition.
- Keep breakpoints for closed local files across restarts. Check the saved source before applying markers and leave restored conditions and log messages off until reviewed.
- Edit DAP conditional breakpoints, hit counts and logpoints while debugging. Keep markers with edited lines through Undo and Redo and report unsupported modes.
- Request semantic tokens from compatible language servers. Reject stale replies, preserve selection contrast and prevent duplicate edits after language server restarts.
- List commands from enabled managed CommonJS packages before activation. Confirm the exact source, check dependencies and recheck the editor before dispatch.
- Run a language server from a pinned local Linux container after separate confirmation. Translate project paths and reject stale sessions, remote endpoints and targets outside the bind mount.
- Measure selected JS and TS tests in one run. Match nested node:test selections by their complete names and reject extra, repeated or missing results.
- Discover and run tests supplied by a trusted local CommonJS extension. Keep IDs across refresh, rerun failures and inspect reported statement locations in Code Coverage.
- Share a language server when it supports workspace folders. Otherwise, route open files and diagnostics to separate folder processes, up to eight per language.
- Share folder-specific file exclusions across Explorer, Quick Open, search and replace. Skip excluded directories and discard old previews after a filter change.
- Support `files.exclude` sibling conditions in user, workspace and folder JSONC. Recheck the previewed rules when applying replacements and report files hidden by new siblings.
- Show session-local Watch expressions, values, types and errors in the selected debug frame. Ignore stale responses after a step, stop, edit or removal.
- Review stashes in the selected repository. Save with optional untracked files, restore an earlier stash with its index and keep the entry available after a conflict.
- Align conflict lines with context and diff3 base comparisons. Keep one editable draft per conflict, protect against stale documents and confirm before discarding drafts.
- Ignore test results delivered after Cancel. Remember runtime duplicates in unchanged Node test files and stop Unix test descendants holding the launcher’s pipes open.
- Apply the profile’s save rules to files outside the active workspace after a root change, including delayed saves and Save As.
- Keep dirty editors, Undo history, breakpoints and saved baselines attached to their paths after an Explorer file or directory rename.
- Offer to save, discard or keep workspace folders, names and hidden JSON settings drafts when quitting or opening another local project. Recheck editor recovery after the settings change.
- Avoid starting an automatic check or waking the window five seconds after launch when the loaded update mode is manual or disabled.

## [0.2.1](https://github.com/pon4ikisdonut/VSRustium/compare/v0.1.6...v0.2.1) — 2026-12-27

The [0.2.0 tag](https://github.com/pon4ikisdonut/VSRustium/tree/v0.2.0) was withheld from stable distribution. A regular expression could replace text across line breaks outside the preview. This release fixes that issue. Upgrade before using Replace All across a workspace.

### Project readiness

Estimated non-AI workflow coverage is **67.5%**, up **15 percentage points** from 52.5% in 0.1.6. Seven workflows support everyday use and thirteen are partial. Multi-root workspaces, Test Explorer, Marketplace installation, Dev Containers, profiles and manual settings sync each add half a point on the [same 20-workflow checklist](docs/PARITY.md). This estimate measures the breadth of working features. It does not measure stability, visual fidelity or extension compatibility.

### Added

- Open local JSONC `.code-workspace` files and work across named folders. Use Quick Open, search, replace and file watching across roots. Rename folder labels and save the workspace in a new location while retaining unrelated settings.
- Set per-folder editor preferences. Choose tasks and launch profiles by source. Preview resolved paths, named folder variables, commands and environments before authorizing a run.
- Select a repository in Source Control. Each worktree keeps its own branch, changes, draft message and amend state. Decorations, history and diffs follow the file.
- Discover Cargo, unittest, pytest and node:test cases in a tree. Run groups, repeat failures, filter, navigate to source and see diagnostics in Problems. Rust packages and targets distinguish repeated names.
- Discover JS and TS tests without running project code. Refresh the visible tree after edits. Debug a selected Python test via debugpy. Import LCOV line coverage and navigate to missed lines.
- Search Open VSX, install a local VSIX or review a project recommendation. Check registry hashes, inspect dependencies and packs, enable, disable, update or uninstall managed packages. Running extension code requires a separate decision.
- Start, inspect, stop, restart and rebuild Dev Containers. Select a running container, inspect its published ports and use it for terminals, approved tasks or opted-in tests.
- Create a local profile in a new window or use `--profile`. Review and transfer selected editor preferences between profiles through a file you manage. An absolute `VSRUSTIUM_USER_DATA_DIR` isolates application data for tests and portable setups.
- Check for stable releases in the background or from Help. Read the notes, postpone or skip a version, or visit its release page. Set `update.mode` to `manual` or `none` to control requests.

### Interface and tools

- Search and replacement previews show the workspace folder beside each file. Long previews show the first change, including spaces and tabs. Expand **Skipped files** to inspect affected paths and reasons.
- The profile picker uses the theme’s selected text color and keeps the reminder about unsaved edits visible at narrow widths.
- Use Ctrl+1 and Ctrl+2 to focus the left or right editor. Ctrl+2 creates the second pane when needed. Choose View → Editor Layout → Join All Editor Groups to keep both tabs in a single view.
- Pin enclosing scopes in the editor and parent folders in Explorer with Sticky Scroll. Click a pinned line to go to its declaration. The active line has a clearer outline.
- CommonJS extensions can register editor commands, read lines with UTF-16 positions, inspect workspace folders and receive changes between approved command snapshots.
- The Linux SSHFS workflow restores a saved multi-root workspace on disconnect. If the mount disappears, save a local copy outside the mount.

### Fixed

- Fast typing followed by a group switch or Save could send text to the wrong file or write an older version. The editor now applies queued edits in order, including when the window closes.
- Quick Open now accepts a filename typed immediately after Ctrl+P. The first edit after Enter goes into the file you chose.
- Save All now asks for a path for each unsaved document. Cancellation or a conflicting destination stops the batch and leaves the remaining drafts open.
- Map clicks, selections and gutter actions to the displayed row after wrapping or folding. A rapid click in another pane no longer selects an unrelated word.
- Keep both documents in place when switching panes. Click a pane to direct edits and saves to it. Restore the focused side after a restart.
- Keep dynamic node:test results through delayed file events when the declaring file is unchanged. Drop cached results when the source changes or disappears.
- Use Discover for saved JavaScript and TypeScript tests even with automatic refresh off. Static discovery executes no project code. Running tests still requires trust.
- Run all matching descendants of a selected node:test suite. Keep sibling suites separate when a name contains the tree separator.
- Apply only reviewed rows in workspace Replace All. Keep UTF-8 BOMs and mixed line endings. Read each file once during preview, skip stale files and reject plans that exceed the shared line or byte limit. The preview covers readable UTF-8 text files up to 4 MiB each.
- Restore `Ctrl+Home` and `Ctrl+End` navigation and Shift selection across documents. Keep secondary cursors on Home and End, toggle the indentation with Home and reveal the caret on long lines.
- Guard saves against stale contents, concurrent writers and collisions with another open document. Preserve recovery drafts when disabling Hot Exit. Keep modified buffers available after a failed save.
- Restart language server sessions after workspace changes, resend unsaved documents and ignore stale formatting replies. Reject outdated task and debug previews.
- Keep same-named files in different repositories separate. Retain commit drafts on failure. Avoid reopening an outdated folder list from the profile picker.
- Address Windows terminal startup delays and an extension lock race. Keep test results through delayed file notifications when source contents are unchanged.

### Performance

- Reduced copying on open and save. Reuse Ropey indexes for UTF-16 positions and avoid allocating language server payloads when no server needs them.
- In local Windows GNU release measurements, the median warm open of an 8 MiB file fell from 37.43 to 23.07 ms. Inserting one character into a long Unicode line took 4.2 µs, down from 157.4 µs. Search and Quick Open were slightly slower in the second sample. See the [measurements and reproduction steps](docs/PERFORMANCE.md).

### Distribution

- Build Windows and Linux from one checked-in version and revision. A marked build or version tag requests packaging. Ordinary pushes run verification. macOS source checks run independently of packaging.
- Build the executable, Debian package and AppImage on Debian 12. Build the Arch/Artix package in an Arch container. Exercise keyboard edits and recovery after process interruption in a dedicated X11 window. Added a reproducible AppImage and clean, unprivileged launch checks on Debian 12, Ubuntu 24.04, Arch and Artix. The PKGBUILD pins the Debian asset.
- Added an offline release audit and Ed25519 verification tools. The project public key has yet to be enrolled. Use the manual downloads and checksums. Automatic installation remains unavailable.

### Known limitations

- Workspace roots must be local and non-overlapping. Renaming a root does not rewrite references in tasks and launch files. Some language servers index only the first folder.
- Automatic test discovery covers static node:test calls. Python test debugging requires a local interpreter and debugpy. Coverage display requires an external LCOV report.
- One trusted CommonJS extension can run per window with a limited API and the user's account permissions. Registry checksums cannot authenticate a publisher. Install dependencies separately.
- Container files, Git, language servers and debugging still use the host. SSHFS requires Linux, FUSE, a trusted host key and preconfigured authentication. Reconnect manually.
- Manual sync covers 13 editor preferences. It excludes shortcuts, extensions, paths and secrets.

### Still missing

Account-based background sync, a remote extension host, webviews, extension test adapters, full three-way merge editing, arbitrary editor groups, rich notebook output and verified in-app installation remain open. See the [roadmap](TODO.md).

### Downloads

The [0.2.1 release](https://github.com/pon4ikisdonut/VSRustium/releases/tag/v0.2.1) targets Windows x64 and Linux x86_64 with glibc 2.36 or newer. macOS users can [build from source](README.md#build-on-macos).

| Platform | Files |
| --- | --- |
| Windows | [Portable ZIP](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.1/vsrustium-0.2.1-windows-x86_64.zip) · [SHA-256](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.1/vsrustium-0.2.1-windows-x86_64.zip.sha256) |
| Debian and Ubuntu | [amd64 package](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.1/vsrustium_0.2.1_amd64.deb) |
| Arch and Artix | [x86_64 package](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.1/vsrustium-0.2.1-1-x86_64.pkg.tar.zst) · [PKGBUILD](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.1/PKGBUILD) |
| Linux portable | [AppImage](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.1/vsrustium-0.2.1-x86_64.AppImage) · [Standalone executable](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.1/vsr-app) |
| Linux checksums | [SHA256SUMS](https://github.com/pon4ikisdonut/VSRustium/releases/download/v0.2.1/SHA256SUMS) |

See [usage and limitations](README.md#new-in-021) for steps and examples.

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
