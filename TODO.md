# VSRustium development backlog

Updated 2026-12-31 for `dev`. Read [HANDOFF.md](HANDOFF.md) for the architecture and verification commands. [CHANGELOG.md](CHANGELOG.md) records completed work. [PARITY.md](docs/PARITY.md) explains which workflows remain partial.

The goal is a fast native Rust editor for everyday use with familiar VS Code workflows. Keep AI features out of the product. Priorities reflect the next development pass. Check off work only when the user path works, tests cover failures and the limitations are documented.

## P0 — In-app application updates

**User story.** On startup the editor quietly checks for a newer stable VSRustium release. If one exists, it shows the installed version, available version, download size and release notes. The user can choose **Download and Install**, **Remind Me Later** or **Skip This Version**. One approval starts the download, verification and installation process. The editor asks before restarting and protects unsaved work. An OS authorization prompt may still be necessary.

### U1 — Detect updates and show the offer

- [x] Add a testable update model in `crates/vsr-app/src/updates.rs` with a transport abstraction, mock clock, persisted per-user state and typed events. Keep network and filesystem work off the UI thread. Poll completion in `app.rs` and request repaints only as needed.
- [x] Read the installed version from Cargo package metadata. Compare with SemVer, including the 0.1.9 to 0.1.10 boundary. Strip one optional tag prefix `v`. Reject malformed versions, drafts, prereleases, equal versions and downgrades.
- [x] Check the project's GitHub Releases endpoint over HTTPS. Only published stable releases qualify. Never use branch heads, Actions artifacts or workspace-provided URLs. Handle a published release whose Windows assets are still uploading. Retry later without permanently skipping that release.
- [x] Add a user-only `update.mode` setting with `default` (automatic check), `manual` and `none`. Use a 24-hour interval, a short delay after first paint, a shared per-user check lock, ETag caching, timeouts, rate-limit backoff and an offline path. Respect disabled checks. No traffic during tests, smoke checks or version queries.
- [x] Register **Help → Check for Updates…** and the same Command Palette action. Manual checks report up-to-date, skipped, unavailable, disabled and offline states. Avoid recurring background error popups. Never send open file names, workspace paths or document contents.
- [x] Show the offer in a nonblocking notification. Allow viewing release notes as untrusted text, postponing and skipping just that version. A manual check can show a skipped version. Deduplicate offers across windows.

**Implemented on dev.** The notification offers **View Release**. When GitHub provides a SHA-256 for the selected asset, **Compare File…** checks an existing local file and **Copy SHA-256** copies the expected hash. The publisher remains unverified. Installation still requires U2–U5.

- [x] Match the size and name of the Apple Silicon or Intel download to the running build. Offer Check Again if that package has not been published yet.

### U2 — Publish trustworthy releases

- [x] On dev, use a single version and source commit for all platforms. Verify all three platform builds and the clean Linux installations before publication.
- [x] Audit a complete release directory before distribution. [Offline tooling](docs/update-signing.md) checks twelve files for 0.2.3 and later (eight for earlier versions), validates package contents, creates a canonical manifest and supports detached Ed25519 signatures. The Rust verifier checks signed fixtures and rejects missing, altered or unexpected files.
- [ ] Enroll the maintainer's public key through a reviewed change. Rehearse recovery and rotation before using the offline signer for public releases. Publish the manifest and detached signature only after validating the exact final files. Keep private keys out of CI, the repository and the client.
- [x] Check an individual local package against the signed manifest and the build OS and architecture. Test wrong targets, changed data, renamed files, missing signatures and the empty pin. Retain the strict full-directory verifier for publishers.
- [x] Verify a local package against the signed catalog, client platform, explicitly chosen channel and declared runtime. Reject an unknown channel, mixed runtime families, old versions and ambiguous targets.
- [x] Measure glibc on Linux x86_64 GNU and the system version on macOS for an explicitly selected channel. Check authentication and package integrity before running any fixed system tool. Cover missing keys, mismatched versions and unexpected output.
- [x] On Windows x64, check a signed portable ZIP against the running client version. Reject unknown builds and server editions. Cover Windows 10 and 11 boundaries.
- [x] Use the running executable and local Linux package records or AppDir contents for an advisory download size. Check the system package, standalone binary and extracted AppImage on Debian, Ubuntu, Arch and Artix.
- [ ] Establish installation ownership and check the running system before enabling an install action. A package size hint alone is insufficient. Keep the release link and manual checksums. The empty pin must continue to reject installation.

### U3 — Download, verify and stage

- [x] Inspect the authenticated Windows ZIP in memory before extraction. Cover bad CRCs, non-regular entries, ambiguous headers, extra data, size limits and a mismatched executable version.

- [ ] After approval, stream to a unique private temporary file. Bound redirects, response size, extraction size and duration. Check free space and allow cancellation. Show bytes, progress, clear errors and retry. Clean up unsuccessful attempts.
- [ ] Verify signature, version, byte count and hash before extraction or execution. Refuse symlinks, path traversal, duplicate entries and unexpected executables. Validate the staged executable with `--version` and `--smoke-test` only after authentication.
- [ ] Keep a journal and a last-known-good copy for portable installs. Hold an installation lock across windows. Revalidate staged files before replacement. Reject repositories or workspace settings that attempt to change the update source, helper or trust keys.

### U4 — Install and restart safely

- [ ] Identify the installation channel using package metadata or an explicit installation marker. If uncertain, open the release page. Never overwrite package-managed files directly.
- [ ] **Windows x64 portable ZIP** — use a separate verified helper, wait for the relevant processes to exit, replace only owned files, preserve user files, support paths containing spaces and Unicode, and recover from locked files or interrupted replacement.
- [ ] **Linux x86_64 standalone** — check architecture, glibc and permissions. Stage beside the executable, preserve executable permissions, replace atomically and retain a rollback copy. Never replace a development build under Cargo automatically.
- [ ] **Arch Linux and Artix Linux** — download the verified `.pkg.tar.zst`. Use a supported package installer or an explicit user-approved transaction equivalent to `pacman -U`. Preserve pacman ownership. Test Artix without assuming systemd.
- [ ] **Debian and Ubuntu** — hand the verified `.deb` to an appropriate system installer with dependency resolution. Detect incompatible glibc. For unsupported systems, provide the file location and manual instructions.
- [ ] **macOS and source builds** — show release notes and build instructions until supported signed binaries exist. Do not silently run build scripts or request passwords in the editor.
- [ ] Integrate with Save All, hot exit, workspace locks and running terminals, tests and debugging. Offer **Restart Now** and **Later**. Cancelled or failed saves must abort restart. Restore the workspace after launch. Detect failed portable startup, recover the previous build and explain what happened.

### U5 — Acceptance tests before enabling automatic installation

- [x] Test manual 0.1.6 → 0.2.1 upgrades, rollbacks and repeat upgrades on Ubuntu 26.04, Arch and Artix, and version switching between separate Windows ZIP directories. Check settings, package ownership on Linux and recovery of a draft on Ubuntu.

- [ ] Mock no update, newer release, skip, snooze, two windows, disabled checks, timeout, 304, 403/429, malformed metadata, missing assets and a newer release appearing during download.
- [ ] Test invalid signatures, hash mismatch, unexpected archive content, unsupported OS/CPU/glibc, insufficient disk space, cancellation, stale locks, interrupted replacement and rollback. Ensure failed verification executes nothing.
- [ ] Exercise an upgrade between two signed fixture versions in disposable environments on Windows, Linux standalone, Debian/Ubuntu and Arch/Artix. Confirm the new version, existing settings, themes, extensions, unsaved text, workspace restoration and package ownership.
- [ ] Document supported installation paths, request frequency, opt-out, signature verification, recovery and remaining manual steps in README, HANDOFF and CHANGELOG. Report platform results individually.

## P1 — Workspace, testing, extension and container workflows

| Area | Next deliverable | Acceptance check |
| --- | --- | --- |
| Multi-root | [x] Per-root Git discovery, source control selector and settings | Two repositories with different remotes and formatting rules. Stage in the second without modifying the first. |
| Multi-root | [x] Folder-qualified tasks and launch configurations, workspace edits and LSP reconnection | Save, rename and reopen named roots. Preserve unrelated JSONC settings and check stale launch previews. |
| Multi-root | [x] Keep surviving folder objects and refuse stale workspace saves | Edit a folder label, remove a sibling and save elsewhere. Check comments, extra fields and both open and external edits. |
| Multi-root | [x] Limit search and replacement to an Explorer folder | Use identical root names and paths. Keep the scope through replacement, check ignored ancestors and invalidate the selection when a root disappears. |
| Multi-root | [x] Folder-specific file exclusions | Check directory pruning, explicit false values, Quick Open, replacement previews and filter changes. |
| Multi-root | [x] Conditional sibling exclusions | Match the same folder entry in Explorer, Quick Open, search and preview. Refuse newly hidden targets when applying a preview. |
| Multi-root | [x] Route single-folder language servers | Resolve different local headers of the same name in separate roots and restart one server with an unsaved buffer. |
| Multi-root | [x] Release idle language servers on demand | Close a document in one root, stop its server, check late replies and preserve the other root's unsaved buffer. |
| Multi-root | [x] Support local `folders[].uri` entries | Mix paths and escaped file URIs. Preserve URI spelling, comments and unknown fields. Reject remote authorities and duplicate keys. |
| Multi-root | [x] Reorder folders and scope file navigation | Move a root, save JSONC, reopen and search inside either copy of an identically named folder. Keep unsaved tabs, Git drafts and document ownership. |
| Testing | [x] Compare two local runs | Swap two outcomes in a three-test run. Compare to a newer baseline, check filters and exclude missing or ambiguous IDs from the fix count. |
| Workspace | [x] Quick Open in Workspace Folder | Start without an active file. Open one of two same-name files at a specific line and column, then switch to an unscoped search. |
| Testing | [x] On dev, track Cargo packages, binary and test identity, hierarchy and source navigation | Two binaries with the same test name can run independently. |
| Testing | [x] On dev, pytest, failed-test rerun and per-test diagnostics | Run parameterized tests, cancel a long run, rerun failures and navigate to the correct line. |
| Testing | [x] Static node:test discovery and refresh, Python test debugging and LCOV import | Discover nested JS/TS tests without execution. Stop at a real Python breakpoint and navigate to an uncovered line. |
| Testing | [x] Measure local Python coverage | Check a selected test, a filtered failing group, source changes and missing packages. |
| Testing | [x] Measure selected node:test cases in one local file | Include nested JS and TS groups, source checks, failed assertions and cancellation. |
| Testing | [x] Local extension test adapters | Run an extension-provided test, preserve its ID through a refresh and display its file and line coverage. |
| Testing | [x] Browse recent runs in memory | Filter failures, check counts on large runs and revisit a source line in the active folder. Clear records on reopen. |
| Testing | [x] Cancel an adapter action in a local folder | Keep a responsive host, discard pending output and stop a hung handler. Verify the next run and recheck consent after replacement. |
| Testing | [x] Python source preview | Navigate to a saved pytest or unittest definition without importing it. Keep the collector's parameter IDs, failures and review controls intact during a refresh. |
| Testing | [x] Tagged profiles and provisional results | Filter groups and coverage by inherited tags, interrupt a run, change a source and verify the next report. |
| Testing | [x] One approved test folder in a multi-root window | Confirm the specific installed package and active file's folder. Switch roots during a run. Revoke the adapter and require fresh approval. |
| Testing | [x] Keep the last result visible when a tree filter hides the test | Run one passing test with `@failed` active. Check its group, open the run and clear the filter without rerunning. |
| Testing | [x] Review and debug the test at the caret | Hide that Python case under another test's name. Move the caret to cancel review, retry, stop in the correct case and verify its neighbor never ran. |
| Testing | [x] Run reviewed Python cases on manual Save | Change one local file twice. Verify the exact unittest or pytest IDs. Check unchanged saves, Auto Save, Save All, cancellation and changed test locations. |
| Testing | [x] Show line coverage and navigate misses in the editor | Compare LCOV with two missed CRLF lines. Check wrapping, Back, hiding marks, a stale report, a draft and a conflicting save. |
| Testing | [x] Run a local definition from the gutter | Test a failing and a passing node:test case independently, keep the selection and hide buttons on unsaved edits. Cover pytest parameters, unittest and Cargo. |
| Testing | [x] Repeat an approved single-source adapter selection after a manual save | Refresh first, run only the reviewed group and cancel on a different catalog, profile or host. |
| Testing | [x] Inspect a failed test in the gutter | Right-click the failed definition after a later passing run. Review the correct saved result and dismiss it without running the neighbor. |
| Testing | [x] Load an installed adapter in a single folder | Review and cancel a local package, then approve it. Verify a separate decision for discovery, reject stale package identities and keep direct folder loading. |
| Testing | [ ] More adapter workflows | Support concurrent folder sessions, multiple source files and remote adapters with explicit review. |
| Testing | [x] Run discovered local tests in the current file | Use two modules with the same test name. Include hidden cases, leave the neighbor untouched and reject changed sources. Check pytest, unittest and node:test. |
| Testing | [x] Run the unittest or pytest case at the cursor | Include decorated and parameterized cases. Repeat the original choice after moving the cursor and reject late collection changes. |
| Testing | [x] Run a discovered local node:test call at the cursor | Select a multiline test in a nested suite under a filter, repeat with BOM and CRLF, and reject dynamic or stale selections. |
| Testing | [x] Run a local Cargo test at the cursor or the tests in a source file | Repeat a name across packages, binaries and integration tests. Check hidden cases, expected panics, ignored tests and source changes. |
| Extensions | [x] Pick an action from a trusted Node message | Check item identity, message levels, mouse and keyboard choice, dismissal and a label changed while waiting. |
| Extensions | [x] Expose resolved editor preferences during explicit Node commands | Use an active file in each of two roots. Check that the values follow the owner and are unavailable to delayed callbacks and other URIs. |
| Extensions | [x] On dev, disable, enable, uninstall and update managed extensions with rollback | Keep external installations read-only and preserve the enabled state. Continue testing locked files and concurrent windows. |
| Extensions | [x] Recommendations, dependency checks and editor snapshot events | Distinguish required packages from packs and reject missing or disabled requirements. Dispose commands on shutdown. |
| Extensions | [x] Workspace-specific enablement | Verify two folders, profile-wide restrictions, the active host and its required packages. |
| Extensions | [x] Explicit command activation for managed CommonJS packages | Review the exact command source, cancel host replacement and check command disposal. |
| Extensions | [x] Native extension trees | Load provider children on demand, refresh by event, preserve expanded IDs and reject stale command actions. |
| Extensions | [x] Review a managed package for the active document language | Open a file without running code, reject a stale review and activate a Node extension without dispatching a command. |
| Extensions | [x] Review extension activation in the workbench | Test approval, cancellation, a changed module, an editor switch and returning to Test Explorer. |
| Extensions | [x] Explicit and implicit `onView` activation | Open a managed extension tree without an item command. Check cancellation, ambiguous IDs, missing providers and changed packages. |
| Extensions | [x] Scope a marker review to a saved workspace folder | Check only the active file’s root. Cancel, activate without the draft and switch roots. Stop the scoped host on a mismatch. |
| Extensions | [x] Review a literal `workspaceContains` match in a single folder | Activate an installed package only after review. Replace the matched file, a parent or the package between preview and confirmation and require a fresh review. |
| Extensions | [x] Word and range functions for the active text document | Check a line ending, mixed Unicode, regex flags and bounds, then change three words from a reviewed command. One Undo must restore all carets. |
| Extensions | [x] Reveal a range in the active local text editor | Check an unsaved CRLF buffer with non-BMP text. Capture the selection, edit it and undo. Refuse another URI, a split surrogate and a changed editor. |
| Extensions | [x] Select a stable Open VSX release | Refresh the list, cancel the review, install an earlier version, then upgrade. Check the target platform and digest. |
| Extensions | [x] Insert a linked snippet from a local command | Check a UTF-16 position, range and reversed selection. Tab between fields, keep duplicate fields in sync and undo a CRLF insertion. |
| Extensions | [x] Separate plain output channels | Run the fixture twice, hide one channel, filter and clear it and confirm the second still holds its own report. |
| Extensions | [x] Observe changes in a native single-selection tree | Check expansion, collapse, selection, refresh, disposal and a separately confirmed item command. |
| Extensions | [ ] More activation events, multiple hosts and more APIs | Run a documented fixture set with independent activation, crash recovery and explicit trust. |
| Extensions | [x] Check multiple Quick Pick rows in a reviewed Node command | Preserve hidden checks while filtering and distinguish an empty list from cancellation. Validate object identity for duplicate labels. |
| Extensions | [x] Native single-choice input during a reviewed Node command | Filter duplicate labels, preserve the original choice object, cancel and change the editor while waiting. |
| Extensions | [x] Review conflicting workspace recommendations | Compare two folders and the workspace file. Show both sources, keep exclusions out of installation actions and avoid network requests on review. |
| Containers | [x] Verified Docker lifecycle and container tasks | Exercise shell, task, test selection, stop, start, reconnect and rebuild with a disposable project. |
| Containers | [x] Run a language server in a pinned Linux Dev Container | Confirm the command and verify an unsaved edit, URI mapping, diagnostics, invalidation and explicit host fallback. |
| Containers | [x] Python debugging over a pinned local Linux container | Launch a saved program, check paths and variables, edit breakpoints, stop and invalidate approval on restart. |
| Containers | [x] Review a read-only Git snapshot in the selected container | Show staged and unstaged changes to the same file. Preserve the index. Refuse an old approval after a restart. |
| Containers | [x] Resolve the open folder name in an explicit bind | Check the exact source and target in Docker and the reviewed container path. Reject partial substitutions and ambiguous roots. |
| Containers | [x] Verify the default project mount | Omit both workspace fields, keep an explicit user and inspect the actual Linux bind. Refuse a parent Git mount, a volume over source files and partial configuration. |
| Containers | [ ] More LSP layouts, Git mutations, other adapters and extension transport | A tool installed only inside the container works there. Host fallback always requires an explicit choice. |
| Containers | [x] Inspect published ports of the selected local Docker container | Check IPv4 and IPv6 bindings, changed process identity, expiration and refusal to copy a public binding. |

## P2 — Daily use and remaining parity

- [x] **Workbench** — rank exact command names, words and IDs, navigate Explorer headers and keep the distinguishing part of long tab labels visible. Check the Rust example in a wide window and a split at 720 × 446.

- [x] **Workbench** — open a Quick Open result beside an unsaved editor by keyboard and mouse. Check a deferred query, a missing path and two files with the same name.
- [x] **Workbench** — restore pinned Activity Bar views without duplicating a draft when another window changes only the layout. Test four similar tab paths, narrow command rows and separate scrollbar settings in two panes.

- [x] **Editor** — group nearby replacements without moving breakpoints across unchanged rows. Check dense matches, empty captures, budget errors, exact Undo and one-off Find navigation.
- [x] **Profiles** — rename a named profile without moving its directory. Check a stale second window, a reserved name and reopening by the new name.
- [x] **Notebooks** — copy a clean cell up or down. Keep attachments and custom metadata, clear stale results, verify unique IDs and undo the copy.
- [x] **Explorer** — rename the focused file with F2, preserve its final extension, cancel, retry and save an existing draft at the new path. Keep symbol rename in the editor.
- [x] **Find** — compare compact and fully resolved results at block boundaries, on Unicode lines and with empty regex matches. Measure retained capacity and search time using the same input.

- [x] **Find** — select all literal occurrences or the active Find results. Exercise Unicode, zero-width matches, overlaps, CRLF, 512 cursors and a search completing after the query changes.
- [x] **Explorer** — navigate local Outline entries in an unsaved file. Check nesting, methods and a non-BMP character before a name with language servers off.
- [x] **Explorer** — navigate visible rows, restore focus after a menu closes and refuse a stale selection. Test a short drag and immediate Quick Open in a new editor group.
- [x] **Testing** — dispatch Run All, Rerun Last Run, Rerun Failed and Cancel via the palette. Check the live profile with filtered rows and History open.
- [x] **Extension host** — read all selections in an explicit command. Check rejected offsets, size accounting, stale replies and a single Undo.

- [x] **Editor** — navigate and select bracket pairs. Test crossed delimiters, Unicode, folded rows and a late match for an edited document.
- [x] **Editor** — undo a continuous replacement in one step and measure grouping separately from typing and rendering.
- [x] **Navigation** — share Back and Forward history across the toolbar, palette, menu and keyboard. Restore selections on unchanged versions and skip closed tabs.

- [x] **Editor** — copy or cut a whole line at one caret. Keep the column on paste, reject stale clipboard evidence and test undo, final empty lines and CRLF.
- [x] **Search** — seed Find and Replace in Files with a literal selection. Keep the filters, focus and replacement text. Reject stale replies and clear a stale preview.
- [x] **Settings** — exchange up to 16 typed editor preferences and copy them into local profile templates. Preserve keys absent from older files and explain the compatibility limit.
- [x] **Tasks** — choose the active root's test group, review the resolved command and require a selection for ambiguous defaults.
- [x] **Extension prompts** — exercise a text box and a list in one explicit command, preserving spaces and blocking edits after cancellation.

- [x] Offer opt-in HTML and CSS expansion on Tab with explicit completion, snippet, selection and indentation tests.
- [x] Verify native Wayland rendering and edits under nested Weston with an isolated profile, UTF-8, CRLF and exact saved file checks.
- [x] Preserve Shift on desktop clipboard events. Test opening Extensions with selected text, user overrides and mixed input batches.
- [x] **Notebooks** — decode bounded PNG output, apply the edited cell, interrupt an active execution and verify reuse of the same kernel.
- [x] **Git merges** — read all three regular Git stages, match each conflict before offering Base and preserve drafts, line endings and Undo.
- [x] **Debug and tasks** — run a reviewed local preLaunchTask and sequential prerequisites, then start the debugger only if the approved inputs still match.
- [x] **Profiles** — review the editor, appearance and shortcut categories separately. Verify skipped rules, competing creators and changes after preview.
- [x] Review Amend requests, keep global shortcuts out of modal dialogs and bound console history.
- [x] Verify multiline Unicode rename previews, snippet budgets and Sticky Scroll on large files.
- [x] Compare pinned C++ parameter colors with the declaration above 512 KiB. Check the lexer fallback and edits that cross the size limit in both directions.
- [x] Require SSHFS link containment and refuse redirected paths when discarding untracked files.
- [x] Keep Explorer changes inside the owning root and check extension theme files and all includes.
- [x] Compare local extensions with the reviewed bytes before installation and restrict local history access.
- [x] Bound reads and saves of workspace settings, keep temporary writes private on Unix and reject network file URIs from language servers.
- [x] Resolve developer tools from absolute directories and show all debug environment overrides during review.
- [x] Start local language servers only after a workspace review. Test cancellation, changing roots, revocation and secondary servers.
- [x] **Recovery** — guard writes against competing editors, save conflicts and a lost SSHFS mount. Retain drafts when disabling Hot Exit.
- [ ] **Trust** — centralize per-folder trust and verify recovery across upgrades, crashes and network outages.
- [x] **Editor** — add Sticky Scroll for the editor and Explorer and reduce the cost of Unicode input and file loading.
- [x] **Editor** — stack two groups, drag and reset the divider, rotate the layout, restore the session and resize with a side preview.
- [x] **Window** — enter and leave Zen Mode by mouse and keyboard. Check panel restoration, F11, dialogs, drag cancellation and recovery of a draft.
- [x] **Editor** — select a column with Shift+Alt and drag, add or remove a caret, use the keyboard above and below, append text to selected lines, and undo a multi-cursor word in one step. Cover tabs, short lines, mixed line endings and breakpoints.
- [x] **Editor** — drag to split or swap two editors. Check Escape and Undo with dirty buffers. Support keyboard breadcrumb search and file path visibility settings.
- [x] **Editor** — pin tabs, revisit a workspace during a background checkpoint and preserve newer edits from a second window. Open a file at a UTF-16 location with `--goto`.
- [x] **Editor** — sort and deduplicate selected rows. Check a repeated command after reducing a selection to one line, disjoint ranges, BOM, CRLF, breakpoints and Undo.
- [x] **Test Explorer** — filter completed and live results, keep failures outside the visible subset eligible for rerun and verify the dialog at multiple window sizes.
- [x] **Terminals** — copy or interrupt once per desktop key event. Kill a Unix terminal with pending input and verify that no command is submitted.
- [x] **Editor** — expand and retrace selections, including reverse and merged selections, using the current syntax tree or local text.
- [x] **Editor** — step through diagnostics across files or in one editor, recheck task sources and skip unavailable files on the next press.
- [x] **Editor** — follow enclosing declarations in the breadcrumb bar. Open the picker at an unsaved symbol and go back. Verify all three modes without new language requests.
- [x] **Editor** — fold and expand a subtree, fold levels 1–7 and keep the caret visible. Filter and group the current file’s declarations without starting a server.
- [x] **Editor** — limit Find and Replace to a forward or backward selection. Keep the range through replacements, check real word boundaries, tab between fields and pause after unrelated edits.
- [x] **Editor** — move, expand, maximize and restore a pair of groups. Check both orientations, cancel a close and save each draft independently.
- [ ] **Editor** — arbitrary groups, drag between windows, large-file responsiveness, Unicode and IME behavior. Compare screenshots and keyboard navigation at multiple scales.
- [x] **Language tools** — full semantic foreground tokens with stale response guards, refresh, Unicode and a live rust-analyzer regression.
- [x] **Language tools** — apply semantic token deltas and request ranges on range-only servers. Check stale results and full refresh after invalid edits. Verify type and parameter hints with rust-analyzer.
- [x] **Language tools** — peek at unsaved definitions, cancel without navigating and open a target. Add and remove hint providers without showing results from an old registration.
- [x] **Language tools** — replay incremental and full changes on one server through a CRLF split. Check ranges, semantic tokens and hints with Unicode separators.
- [x] **Language tools** — match local file patterns on static and dynamic inlay providers. Handle an empty result during indexing, refresh once when loading finishes and leave idle editors alone.
- [x] **Language tools** — search folder symbols with Ctrl+T. Review local Rust implementations in the Peek window and test the same URI with different punctuation escaping and drive-letter casing.
- [x] **Language tools** — match local relative URI and workspace-folder patterns on static and dynamic inlay hint registrations.
- [x] **Language tools** — use static UTF-16 providers to navigate to implementations and types. Test two implementation previews, a direct jump to a type and recovery from an early empty response.
- [x] **Language tools** — show completion details at the caret and apply plain server ranges. Test dual ranges, rapid keys, UTF-16, filter text and stale replies.
- [ ] **Language tools** — broaden real-server checks for actions, rename, hints and references across languages. Extend selector coverage to notebook cells and add inline placement that preserves cursor geometry.
- [x] **Merges** — aligned Current, Incoming and diff3 Base comparisons, per-conflict drafts, keyboard navigation and safe save.
- [x] **Git stashes** — review and save literal paths with optional untracked files, apply by object ID with the index, handle conflicts and retain the entry.
- [x] **Git and merges** — review local branch creation against HEAD in the selected worktree. Check labeled custom marker widths, literal separators and the correct index base.
- [x] **Git** — select a cached tracking branch from the status bar or Source Control. Check for local drafts, changed commits, conflicting names and worktree changes.
- [x] **Git** — compare a Timeline commit with a draft, including a previous name traced through Git history.
- [x] **Git stashes** — compare the saved working copy, index and untracked versions from the selected repository. Review with a dirty file. Invalidate the selection if the stash list changes.
- [x] **Git and merges** — stage one reviewed resolution and keep the other conflicts, branch tips and unrelated changes intact. Recheck the file, attributes, roots and index after review.
- [ ] **Git and merges** — expand branch workflows, handle non-text conflicts and improve explicit staging across repositories.
- [x] **Task diagnostics** — match GCC and TypeScript output, navigate from Problems and preserve unrelated diagnostics. Verify colored stderr and a clean rebuild with GCC.
- [x] **Tasks** — same-source sequential dependencies with reviewed host and container commands, cancellation and rerun.
- [x] **Saved breakpoints** — restore local markers by profile and workspace, verify closed files and require fresh approval for expressions. Check recovery, Undo and live removal with debugpy.
- [x] **Debug** — conditional breakpoints, hit counts, logpoints and live removal. Test with debugpy.
- [x] **Debug** — session Watch panel, selected frames, stepping, explicit refresh, inline errors and stale response handling.
- [x] **Task diagnostics** — collect repeated diagnostic lines under a filename, reset at invalid input and open the exact row and column from Problems.
- [x] **Debug** — deactivate breakpoints and logpoints for a workspace without deleting per-line settings and restore them during a session.
- [x] **Testing** — run a reviewed node:test selection after a manual save. Check unchanged saves, duplicate names under different suites and changes to other tests or the executable.
- [x] **Dev Containers** — inspect startup, request the log tail and mark lines recorded in the previous second. Reject an outdated request after a restart.
- [x] **Tasks** — wait for one local process to emit a ready line before running a foreground command. Verify timeouts, early exit, cancellation and Windows descendant cleanup.
- [ ] **Debug and tasks** — attach, remote problem matchers and general background dependencies in pre-launch plans. Cover Windows quoting and cancellation.
- [x] **Tasks** — nest local sequences and parallel groups, schedule a shared prerequisite once and reject inconsistent orders. Verify progress past a waiting branch, failure and cancellation.
- [x] **Notebooks** — run cells above the current cell or from it to the end. Skip markup, preserve results outside the range and undo applied outputs once.
- [x] **Profiles** — duplicate a selected local profile after reviewing individual settings and shortcut rules. Exclude shadowed rules, commands, history and trust. Recheck source files and destination names.
- [x] **Settings** — isolated local profiles and manual file sync with a strict settings allowlist and conflict detection.
- [x] **Settings** — graphical shortcut editing, recording, conflicts, live menu hints and JSONC editing.
- [x] **Tasks** — start independent reviewed local prerequisites in parallel. Cancel the group and try a failing child. Choose the active folder's default pre-launch build.
- [x] **Settings** — exchange compatible shortcuts through a separate sync file. Preserve conflicts and reject shortcuts that intercept clipboard actions.
- [x] **Notebooks** — review and run multiple code cells in order. Stop after an exception. Apply or clear outputs, keep metadata and undo one batch.
- [x] **Workbench** — expand numbered Emmet lists with implicit elements and verify Undo on CRLF source.
- [x] **Workbench** — render Markdown lists with checkboxes, tables with literal pipes and nested code fences in native previews. Test both populated and empty clipboard paths.
- [x] **Workbench** — open a live Markdown preview beside unsaved text, move it below a narrow editor and close just the preview. Preserve the other editor group and check focus-change autosave.
- [x] **Themes** — select a built-in icon style for the current profile. Restore the picker height after filtering and test a workspace override.
- [x] **Terminals** — rename, reset and cycle through open sessions. Check the target process receives only the intended shell input.
- [x] **Git** — stage and unstage a reviewed text hunk, preserving a second staged file and the exact working bytes. Check stale comparisons, CRLF conversion and both diff layouts.
- [x] **Git** — overlap a watcher status read with a reviewed hunk write, switch repositories and verify both staged and unrelated paths in the late reply.
- [x] **Editor** — switch recent tabs with Ctrl+Tab, disambiguate identical names across roots and cancel the preview without a focus-change save.
- [x] **Editor** — add or remove a line-comment layer on mixed selections. Preserve Copy outside the chord, CRLF and Undo.
- [x] **Git** — compare the active text with a local branch without switching branches. Preserve unsaved changes, Undo and the index. Check changed refs and a different selected repository.
- [x] **Editor** — compare an unsaved file against its current disk copy. Protect the draft during comparison. Test external changes, narrow conflict actions and a new revision between pointer press and release.
- [x] **Terminals** — search by whole word or regex. Combine modes in a live PTY, handle invalid expressions, warn about skipped lines and return input to the shell.
- [x] **Terminals** — search retained output across soft wraps. Check deep history, case, wide cells, resize, a shell command after Escape and full-screen terminal programs.
- [x] **Notebooks** — run two kernels concurrently and verify independent in-memory histories, counters and variables.
- [ ] **Settings** — profile management and optional account sync with reviewed conflict resolution.
- [x] **Notebook interpreter** — choose a local Python executable, review the first launch, detect a changed target and preserve unapplied work on cancellation.
- [x] **Notebook cells** — edit structure, preview Markdown, move with the keyboard, cancel Python launch and apply an output exactly once. Undo restores the original JSON.
- [x] **Terminal profiles** — select a local named shell, set or reset the default for new and split sessions, preserve User JSONC and refuse stale changes.
- [x] **Remote** — rescue unsaved edits from a lost Linux SSHFS mount, explicitly reconnect the same folder, then restore the previous local workspace on disconnect.
- [x] **Notebooks** — split at the source cursor, join in either direction and restore exact saved bytes with Undo. Decline unsafe metadata or output loss.
- [ ] **Notebooks and remote** — interactive output, non-Python kernels, port forwarding and WSL.
- [x] **CSS Emmet** — expand common CSS shorthands through the command, preserve semicolons and support one-step undo.
- [x] **Workbench** — pin and remove recent workspaces from Welcome and Open Recent. Check a narrow window, a restart and an update in another window.
- [x] **Editor** — fold and unfold blocks from the keyboard. Leave selected lines visible, bound Fold All and test mismatched brackets.
- [x] **Language tools** — inspect Code Lens titles and jump to their lines without executing server commands. Test an actual `gopls` session and late replies.
- [x] **Terminal** — open a single visible local file location with Ctrl+click or Cmd+click and keep an existing draft.
- [x] **Extensions** — review a required or optional package and return to the source extension after explicit lookup or installation.
- [x] **Terminals** — navigate both panes, find a renamed shell by name or number, unsplit it and close only the confirmed session.
- [ ] **Workbench** — Markdown fidelity, broader Emmet syntax, external icon packs, keyboard-only navigation, accessibility and localization.
- [x] **Performance** — reproducible [startup, memory and editor measurements](docs/PERFORMANCE.md) with a controlled executable page cache on Linux.
- [x] **Performance** — move developer tool discovery off the desktop thread, keep manual adapter choices and compare release builds on the same long search path.
- [x] **Input latency** — measure the first settled text and the delay to an updated line in Xvfb. Test 4 KiB and 8 MiB files with and without recovery. Move periodic recovery writes off the UI thread.
- [ ] **Performance** — repeat on native Linux storage and with large real repositories. Check Windows input latency, breakpoint metadata and exit stalls.
- [x] **Distribution** — build on Debian 12 and check clean native package and AppImage launches on Debian, Ubuntu, Arch and Artix.
- [ ] **Distribution** — test upgrades and rollback on existing installations. Keep macOS source instructions current.

## Before closing a task

- [ ] Add regression tests and exercise the real workflow where possible. Record unavailable environments.
- [ ] Run the relevant checks from HANDOFF, review the diff, commit a coherent unit, push and inspect the resulting CI.
- [ ] Update this list, HANDOFF and the Unreleased changelog. Recalculate README coverage only when an assessed workflow changes. Keep the release and main figures separate.
