# VS Code workflow coverage

The estimate tracks the same 20 equally weighted workflows as the [0.1.6 checklist](https://github.com/pon4ikisdonut/VSRustium/blob/v0.1.6/README.md#how-close-is-it-to-vs-code). AI features are excluded.

## Scoring

An absent feature and a prototype each earn **0**. A prototype has a demo or an entry point but no repeatable user workflow. **Partial** earns **0.5** when a real project can complete a useful subset with clear limits. **Everyday** earns **1** for routine use without a major workaround. **Full parity** would require matching advanced behavior, edge cases and platform support as well. It still earns at most **1**. No row currently claims full parity.

Multiply total points by five to obtain a percentage. Test counts, release formats, screenshots and speed improvements add no points. A regression can lower a score. The result cannot predict extension compatibility, performance on a particular machine or how closely a screenshot matches VS Code.

| Snapshot | Everyday | Partial | Missing or prototype | Points | Coverage |
| --- | ---: | ---: | ---: | ---: | ---: |
| [v0.1.6](https://github.com/pon4ikisdonut/VSRustium/releases/tag/v0.1.6) | 7 | 7 | 6 | 10.5 | 52.5% |
| [main at 8cc3c02](https://github.com/pon4ikisdonut/VSRustium/tree/8cc3c0207b73d0568d621c034add1356ca54c346) | 7 | 11 | 2 | 12.5 | 62.5% |
| [dev after local profiles](https://github.com/pon4ikisdonut/VSRustium/commit/15883a9) | 7 | 12 | 1 | 13 | 65% |
| [dev after manual settings sync](https://github.com/pon4ikisdonut/VSRustium/commit/25d875d) | 7 | 13 | 0 | 13.5 | 67.5% |
| [v0.2.1](https://github.com/pon4ikisdonut/VSRustium/releases/tag/v0.2.1) | 7 | 13 | 0 | 13.5 | 67.5% |
| [v0.2.2](https://github.com/pon4ikisdonut/VSRustium/releases/tag/v0.2.2) | 7 | 13 | 0 | 13.5 | 67.5% |
| [dev after the issue fixes](https://github.com/pon4ikisdonut/VSRustium/commit/570e927e0ed4f55cdcbb33dcea802a4e029bd082) | 7 | 13 | 0 | 13.5 | 67.5% |
| [v0.2.3](https://github.com/pon4ikisdonut/VSRustium/releases/tag/v0.2.3) | 7 | 13 | 0 | 13.5 | 67.5% |
| [v0.2.4](https://github.com/pon4ikisdonut/VSRustium/releases/tag/v0.2.4) | 8 | 12 | 0 | 14 | **70%** |

Multi-root workspaces, Test Explorer, Marketplace installation and Dev Containers each moved from missing to partial on main. Local profiles and selective sync through a user-managed file each add another half point on dev. The latter score requires a working two-profile round trip and a refusal to overwrite a change made after preview. A user who requires an integrated cloud service should count sync as missing for their own assessment.

### 0.2.4 reassessment on Artix Linux

Local multi-root workspaces gained half a point. In the X11 desktop check, a saved workspace contained `Backend/main.txt` and `Frontend/main.txt`. Quick Open selected each by its qualified name. Saving after Ctrl+Tab returned to Backend without changing Frontend. Automated tests covered folder-specific settings and exclusions, conflicting recommendations, independent Git staging, root reordering, draft retention and Save As with JSONC metadata. These checks cover everyday local use. Overlapping folders and remote hosts remain outside that scope.

The other twelve partial workflows retain their limits below. The local run included Python notebooks, debugpy, Node, Cargo, GCC and Python coverage. Live Docker and SSHFS sessions were not part of that run. A passing fixture does not establish support for all servers, extensions or remote setups.

## What each point buys

Use an isolated profile and disposable projects for these checks. [HANDOFF.md](../HANDOFF.md) documents test switches and dependencies. The examples are acceptance criteria. Actual platform runs are recorded separately in the handoff.

| Workflow | Points | Repeatable check | Boundary |
| --- | ---: | --- | --- |
| Single-folder navigation | 1 | Open a nested file with `-g path:line:column`. Pin it, close the other editors, revisit the folder and resume the same draft. On dev, use `Alt+Enter` to open a matching name beside it and verify both paths. | Locations start at one and use UTF-16 columns. Pins apply to tabs in the current window. |
| Text editing | 1 | Select a bracket pair, type a word and undo once. Paste an entire line with no selection. Comment mixed lines, sort two selected blocks, remove duplicates, undo and reopen a Unicode BOM/CRLF file. Preview unsaved Markdown beside the editor. Close the preview and compare a draft with the saved file. | Selection expansion retraces up to 128 steps. Sorting is case sensitive. Native previews have a 128 KiB limit. Two editor groups with move and maximize commands, no cross-window drag. Local Outline can read unsaved symbols without a server. Large files limit syntax work. |
| Workspace search and replace | 1 | Seed a literal query from a selection in regex mode. Preview replacements in two folders, edit one target on disk, then apply. The stale target must be protected. | Check the per-file results. There is no global transaction across files. |
| Local Git | 1 | Switch between two repositories. Keep a draft commit message in each. Stage and unstage one hunk while status refreshes. Track a cached remote branch in the other repository. | Hunk actions need a supported local index and ordinary text up to 512 KiB per version. Branch tracking uses an existing local reference, a free name and a clean worktree. Timeline compares a draft to a historical path. Advanced merge tooling is scored separately. |
| Integrated terminals | 1 | Choose a default local shell, search deep scrollback, rename and switch between sessions, unsplit the renamed pane, interrupt a running program and kill a shell with a command still pending. | Local profiles are per OS. Ctrl+click or Cmd+click opens a single path from the initial local shell folder. Shell integration, remote profiles and dynamic profile providers remain incomplete. |
| Theme switching | 1 | Preview a theme, cancel, then import a self-contained JSONC theme and reopen. Switch to monochrome file icons in one profile. | Three built-in icon choices. External icon packs and theme inheritance remain incomplete. |
| Settings and shortcuts | 1 | Edit one named folder's tab width and save a JSONC shortcut. Check that the other folder is unchanged. On dev, set the label format, hide one scrollbar in just one folder, drag an Activity Bar icon and restore the session. | Advanced conditions still use JSONC. Folder overrides have a fixed scope. Activity Bar pins need Hot Exit for persistence. |
| Language intelligence | 0.5 | Change a Rust function without saving. Peek at its definition from the caller with `Alt+F12`, cancel and retry with `F12`. Restart the server and inspect hints across Unicode line separators. | Read-only workspace previews use open drafts or disk files up to 2 MiB. Ctrl+T searches one approved folder and language at a time. Rust Code Lens can preview local implementations. Go and Peek support static implementation and type definition providers without document selectors. UTF-16 semantic highlighting and end-of-line hints up to 512 KiB. Local inlay selectors support bounded globs and relative patterns based at a file URI or workspace folder. Mapped container paths and notebook selectors remain outside pattern matching. On dev, accept a plain completion range after an emoji or replace a suffix with `Shift+Enter`. Inline hints, complex workspace edits and automatic imports remain open. |
| Debugging | 0.5 | Review a folder-specific preLaunchTask, launch debugpy, break, watch an expression and step into another frame. | Local launches and selected Python launches in a Linux container. In 0.2.4, saved markers support local files up to 8 MiB and require review for expressions. A temporary switch mutes all breakpoints and logpoints. Attach and compound launches remain open. |
| Build tasks | 0.5 | Select the active root’s test task. Review a build with two parallel prerequisites. Fail one and verify that the final command never starts. Cancel the group on a second run. Jump from a multiline diagnostic to its column. | Prerequisites come from one file. Local sequences can contain parallel groups with two to four dependencies. Up to four commands run together. Pre-launch and container plans remain sequential. A local matcher can use up to six lines with a repeating final pattern. A two-step local process plan can wait for exact readiness lines. General background matchers and custom shells remain incomplete. |
| Conflict resolution | 0.5 | Edit a merge result, inspect a diff3 or Git index base and check for remaining markers. | Index reconstruction requires a matching text merge. Save and Finish leaves staging separate. Complete Merge can stage one reviewed 512 KiB UTF-8 result in a local two-branch merge. In 0.2.4, labeled markers can use widths from 3 to 128. Binary, deletion and rename conflicts still need external tools. |
| Extension execution | 0.5 | Review a local CommonJS extension for a matching workspace file, activate it, choose a duplicate label in a filtered Quick Pick and cancel the next prompt. | One approved host. Command, language, native tree and literal `workspaceContains` activation need review. In a saved multi-root workspace, the marker check uses only the active file’s folder. Explicit Node commands support single- and multiple-choice lists, plain-text prompts, message actions and read-only access to 14 editor preferences. On dev, write to two plain Output channels and clear just one. Check single selection and expansion events in a native extension tree. No automatic startup, webviews or full extension API. |
| Notebooks | 0.5 | Run a Python notebook with a deliberate error in the middle. Check that later cells stay untouched, apply the completed results once, clear the output and undo both changes. | Run All, Run Above and Run Cell and Below use a fresh local kernel and accept up to 32 non-empty code cells totaling 128 KiB per range. Text and static PNG output have size limits. On dev, split or join compatible cells without output and undo the change. No interactive rich output or remote kernels. |
| Remote editing | 0.5 | Mount an SSHFS folder on Linux and save a file. After a lost mount, rescue a draft, reconnect and disconnect. | Local tools, SSHFS and a preconfigured SSH identity are required. No remote extension host. |
| Multi-root workspaces | 1 | Switch between same-name files with `Ctrl+Tab`, review conflicting recommendations, change a folder setting and save the workspace elsewhere. | Local non-overlapping roots via paths or absolute file URIs. In 0.2.4, choose one folder in Quick Open or reorder roots without losing unsaved files or Git selection. Single-folder language servers have an eight-process limit per language. Stop Idle frees slots on demand. Updating a label does not rewrite named variables in tasks. |
| Test Explorer | 0.5 | Inspect Python definitions before trust. Run only one file or the discovered Python, node:test or Rust case at the cursor under a filter. Rerun hidden failures and jump to a failing assertion. Try a tagged extension group and switch folders. | Compare matching cases across eight recent local runs in memory. Filter changed results and read the regression and fix counts. Run File requires discovered local unittest, pytest, node:test or standard Cargo cases in a file up to 1 MiB. Coverage for local Python, one node:test file or an approved adapter. On dev, the gutter can run a discovered local definition and open the exact run behind a failed result. Manual Save supports one reviewed Python file, a static node:test selection or one approved adapter source with a matching catalog. No remote extension tests. |
| Marketplace installation | 0.5 | Search Open VSX, choose a stable version, review it, install, disable, update and uninstall a managed extension. | Review dependencies individually and return to the original package. Registry checksums detect corruption. Publisher authentication and automatic dependency installation remain open. |
| Dev Containers | 0.5 | Pin a Docker project container, review Git status, inspect published ports, open a terminal, run a task, stop, restart and rebuild. | In 0.2.4, a single-folder local Linux container can run one language server and a Python debugger. Startup review can show a short, temporary log excerpt on request. Port inspection does not forward traffic. The local Source Control panel stays on the host. A separate read-only status check supports a Linux container with a direct bind. On dev, review the resolved folder name in an explicit bind or verify the default bind at `/workspaces/<folder>`. |
| Profiles | 0.5 | Duplicate a profile with only a checked setting and a shortcut. Open the same project in two profiles and verify independent settings and recovery. | Separate windows. In 0.2.4, rename a local profile in place. No full profile migration or removal UI. |
| Settings Sync | 0.5 | Export preferences from one profile and reconcile a changed value in another. Exchange a shortcut separately, test a conflicting binding and inspect the original file. | Manual exchange of 16 editor keys. Older clients need files without the three new hint and highlighting keys. A separate add-only shortcut file supports 14 built-in commands. No account, transport or background merge. |

## Checks on dev after 0.2.4

- Search for `fold`, execute the first command and unfold. Use Explorer headers to open Outline and Timeline, then return to the same file. Check a narrow split with long, similar paths.
- After a failed test and a passing test in the same file, inspect the first result from the gutter. Verify its saved run number, selection and the absence of another invocation.
- Load an installed test adapter in one folder, cancel and repeat. Check the separate folder trust decision. In a native extension tree, collapse the parent of the selection and confirm that the extension sees an empty selection.
- Start a local container with an explicit user and both workspace fields omitted. Compare its reported mount with the single open folder. Reject a mount of a parent repository.

## Checks added after 0.2.3

- Select a function backwards, enable **Selection** and replace a name that also occurs outside the function. Check Tab, Shift+Tab, single replace, Replace All and both Undo steps. Preserve exact CRLF bytes.
- In a terminal with `test1 xtest2 TEST3 test4_` search for `test[0-9]`. Check four regex matches, two whole-word matches and the invalid pattern warning. Press Escape and verify the terminal receives only the next command.
- Insert linked tags from a local extension, update both names, move backwards and forwards with Shift+Tab and Tab, then undo the edits. Refuse an obsolete selection and unsupported snippet syntax.

- Find a published extension with several stable builds. Refresh the page, review an older build and cancel. Install that build and check that only newer compatible versions are offered for update.
- In an isolated SSHFS session unmount the remote folder with an edit pending. Rescue it with Save As, reconnect explicitly and confirm that Disconnect still restores the original workspace.
- Fold a block recursively, open its parent, expand the whole subtree and fold level 2. Keep the range around the caret visible.
- Without a language server, change a function name in a draft. Open `Ctrl+Shift+O` and filter `@:` by the new name. Jump to the declaration, then return.

- Load a local LCOV report with two missed lines. Verify each mark and navigate both ways. Edit the file, check that the marks disappear and confirm that navigation cannot use the old report.
- Rename a nested function in a draft. Click its enclosing symbol in the breadcrumb bar, choose a declaration and press Back. Hide the file path and check `breadcrumbs.symbolPath` separately.
- Review a stash with different staged and working versions of a file and an untracked addition. Keep an unsaved local edit open. Change the stash list and check that the previous review no longer applies.
- From an approved local command reveal a range containing a non-BMP character and edit it. Check the returned editor identity, actual selection and Undo. Refuse a different document.

- Run a build with a warning and an error in different files. Step with F8, Alt+F8 and Shift+F8, verify both columns and cancel a pending read. Edit the reported file and check that stale positions disappear.
- Start from a reverse selection in a Unicode word. Expand twice, shrink twice and replace the original selection. Confirm one Undo restores the original text.
- Compare a dirty file in the second root with a commit before a rename. Copy the full ID and verify both source and index. In the debugger, deactivate two breakpoints at the first stop and continue past the second.

- Print `src/main.rs:7:5` alone in a local shell. Follow it into a dirty editor and return with Back. Check that the draft and line endings survive.
- Open a disabled requirement, enable it, return and review an optional package. Look up a missing required package by ID and install only that package.
- Compare a release asset, change one byte and repeat. Check cancellation, a renamed copy and a release without a usable digest. This remains a manual download workflow.

- Save an edited Python test twice with Continuous Run enabled. Add a new case and verify that the previous approval expires. Try a save with no changes and Save All.
- Rename a profile with an unsaved draft, reopen it by its new name and check its shortcuts and recovery. Copy a notebook cell with attachments, check its new ID and undo.
- Use Replace All on 65,537 CRLF rows. Undo the word replacement, then include the line ending in the match. The separate line removals exceed the edit limit and must leave the document untouched.

- Hide a discovered local Python test in Test Explorer. Run Debug Test at Cursor, move the caret to cancel, then approve a fresh request and inspect the frame. Use a single test ID. Select parameterized cases in the tree.
- Rename a dirty file with F2 in Explorer. Save it at the new location and undo an earlier edit. In the editor, check that F2 still invokes the language server.
- Find a dense set of short matches, then compare the count and navigation with a full scan. In a separate file, run a reviewed word-range command at three carets and confirm all can be restored. Custom regexes and the local language rules remain limited.

- From Explorer, open the last file after cancelling the Run menu. Split Down, use Quick Open and save the two groups independently.
- Select a word with Ctrl+Shift+L, then test Alt+Enter in both Find fields with a regex. Check the same three selections through a reviewed Node command and Undo. The 512-selection limit, a single local host and the lack of arbitrary groups still apply.
- Run two tests, filter out a failure, open History, rerun failures from the palette and cancel a slow run. Verify execution with test-side markers.

Replace four two-digit values by dragging a column. Type two characters, save and undo once. Compare the restored CRLF bytes and selections. Repeat with `Shift+Alt+I` and a partially selected last line. Stack two editors, save each group separately, drag the divider and rotate them. Exit Zen Mode by mouse and by double Escape, both from a normal window and from full screen. The limit remains two groups with a shared tab bar. Rectangular drags cover visible rows only.

Give two roots the same name and replace a phrase inside the second root’s `src` folder only. Compare the unsaved file against a local branch. Navigate two different-sized changes, pick a different snapshot and verify the current branch and staging area. In an approved Node command, filter a multiple-choice list, accept two identically labeled objects and check that cancelling a second prompt leaves the editor intact.

Use a shared setup task for two branches, one waiting for input. Verify the other branch finishes its own next step before supplying input. Fail it on a second run and check that packaging never starts. In a notebook, run from a middle cell through an exception and apply the results. Verify the saved bytes outside the range. Undo once and run only the cells above the current one. Duplicate an inactive profile and verify the chosen settings on disk.

Use two folders containing a file with the same name. Start a draft in one, select the other for tests and search within its breadcrumb path. Check that the selected file opens at the requested line. Change roots during extension testing and verify that the previous controller loses approval. The [dev instructions](../README.md#on-dev-after-023) cover these steps. These checks deepen the existing rows without changing the score.

Give two Rust projects the same exported name. Search for it with `Ctrl+T` and open the result from the active folder. Check a trait with two local implementations and select the second row in the preview. Switch back, run a test with an identically named neighbor in another Cargo package and check the files written by both. For a trusted Node command, select an object action and then dismiss a second attempt. Only the first command should update the editor.

Pin a recent workspace in one window and remove another entry in a second window. Open the list again and check the pin and both directories. In the editor, fold a nested block, unfold it and try Fold All with a selection. Use Show Code Lenses in a Go file and confirm the generator stays idle. In Testing, filter to failures and run a passing test. Check the last result before clearing the filter.

Repeat the notebook and workspace checks with CRLF files and a selection after the edited cells. Undo should restore the original bytes. While closing multiple tabs, pin a pending editor and finish the save prompt. The pinned tab should stay open. Return to the previous folder twice and check that each unsaved draft appears once.

## Changes on dev since 0.2.2

On development builds after 0.2.2, choose **Manage Language Server Trust** before checking language features. Include a second run with local servers off. Editing and syntax highlighting should still work.

See the [0.2.4 changelog](../CHANGELOG.md) for additions to the workflows above. The current score is **14 out of 20**. Each partial workflow still has at least one important gap.

## Reassessment

For each release, record the tested revision, the operation that now succeeds, remaining gaps and the prior comparable score. Keep desktop interaction, live service checks, simulated fixtures and platform CI results distinct. Reassess a row only when its end-to-end behavior changes.
