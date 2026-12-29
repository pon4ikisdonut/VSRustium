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
| [dev after 0.2.3](https://github.com/pon4ikisdonut/VSRustium/compare/v0.2.3...dev) | 7 | 13 | 0 | 13.5 | **67.5%** |

Multi-root workspaces, Test Explorer, Marketplace installation and Dev Containers each moved from missing to partial on main. Local profiles and selective sync through a user-managed file each add another half point on dev. The latter score requires a working two-profile round trip and a refusal to overwrite a change made after preview. A user who requires an integrated cloud service should count sync as missing for their own assessment.

## What each point buys

Use an isolated profile and disposable projects for these checks. [HANDOFF.md](../HANDOFF.md) documents test switches and dependencies. The examples are acceptance criteria. Actual platform runs are recorded separately in the handoff.

| Workflow | Points | Repeatable check | Boundary |
| --- | ---: | --- | --- |
| Single-folder navigation | 1 | Open a folder, find a nested file in Quick Open, reveal it and reopen the last closed tab. | The Explorer uses a lazy tree and local filesystem semantics. |
| Text editing | 1 | Select multiple ranges, edit Unicode, undo, save and reopen a BOM/CRLF file. Try saving to a second open tab. | Large files limit syntax work. Drag to split or swap two editors on dev. Additional groups and cross-window drags remain open. |
| Workspace search and replace | 1 | Preview regex replacements in two folders, edit one target on disk, then apply. The stale target must be protected. | Check the per-file results. There is no global transaction across files. |
| Local Git | 1 | Switch between two repositories, edit their commit drafts and stage in only one. | Requires the Git executable. Advanced merge tooling is scored separately. |
| Integrated terminals | 1 | Start a local shell, resize, split and close a PTY. | On dev, choose and persist a local default shell per OS. Shell integration, remote profiles and dynamic profile providers remain incomplete. |
| Theme switching | 1 | Preview a theme, cancel, then import a self-contained JSONC theme and reopen. | External icon packs and theme inheritance have limits. |
| Settings and shortcuts | 1 | Edit one named folder's tab width and save a JSONC shortcut. Check that the other folder is unchanged. | Advanced conditions still use JSONC. Folder overrides have a fixed scope. |
| Language intelligence | 0.5 | Open two Rust roots, approve local servers on dev, change one buffer without saving, restart rust-analyzer and check the new session. | Features depend on the installed server. On dev, UTF-16 semantic highlighting supports full, delta and range results up to 512 KiB. Read-only type and parameter hints appear beside visible lines. Complex workspace edits and dynamic registrations remain incomplete. |
| Debugging | 0.5 | Review a folder-specific preLaunchTask, launch debugpy, break, watch an expression and step into another frame. | Local launches and selected Python launches in a Linux container. On dev, saved markers support local files up to 8 MiB and require review for expressions. Attach and compound launches remain open. |
| Build tasks | 0.5 | Resolve a named folder, review a process task and rerun it after editing tasks.json. | Dependencies require the same file and sequence order. Local single-line matchers work on dev. Parallel tasks, background matching and custom shells remain incomplete. |
| Conflict resolution | 0.5 | Edit a merge result, inspect a diff3 or Git index base and check for remaining markers. | Index reconstruction requires a matching text merge. Staging is separate. On dev, labeled markers can use widths from 3 to 128. Binary, deletion and rename conflicts still need external tools. |
| Extension execution | 0.5 | Approve a local CommonJS extension, run an editor command and dispose its subscriptions. | One approved host. Includes reviewed command, language and native tree activation, editor events, test controllers and native tree providers. No webviews or full extension API. |
| Notebooks | 0.5 | Run two Python cells in one kernel, interrupt a third and apply a PNG result. | Select a local Python interpreter per notebook. On dev, edit cell order, preview Markdown, apply an output once and undo. Text and static PNG output have size limits. No interactive rich output or remote kernels. |
| Remote editing | 0.5 | Mount a trusted SSHFS folder on Linux, save a file and disconnect. | Local tools, SSHFS and a preconfigured SSH identity are required. No remote extension host. |
| Multi-root workspaces | 0.5 | Name two roots, edit their settings, choose one repository and save the workspace in another directory. | Local non-overlapping roots via paths or absolute file URIs. On dev, reorder them without losing unsaved files or Git selection. Single-folder language servers have an eight-process limit per language. Stop Idle frees slots on demand. Updating a label does not rewrite named variables in tasks. |
| Test Explorer | 0.5 | Inspect Python definitions before trusting the folder. Discover runtime tests, debug one, rerun failures and import LCOV. In a multi-root project, run a tagged extension group and switch folders. | Eight recent runs in memory. Static discovery for node:test and a source preview for Python. Coverage for local Python, one node:test file or an approved adapter. One local extension host at a time. No continuous runs or remote extension tests. |
| Marketplace installation | 0.5 | Search Open VSX, review a version, install, disable, update and uninstall a managed extension. | Registry checksums detect corruption. Publisher authentication and automatic dependency installation remain open. |
| Dev Containers | 0.5 | Pin a Docker project container, open a terminal, run a task, stop, restart and rebuild. | On dev, a single-folder local Linux container can run one language server and a Python debugger. Editing and Git stay on the host. |
| Profiles | 0.5 | Create a profile with selected preferences. Open the same project in two profiles and verify independent settings and recovery. | Separate windows. No full profile migration, rename or removal UI. |
| Settings Sync | 0.5 | Export editor preferences to a new file, import selected keys into another profile, then reconcile a changed value. | Manual transfer of 13 editor keys through a folder the user synchronizes. No account, transport, background merge or shortcut sync. |

## Checks added after 0.2.3

Use two folders containing a file with the same name. Start a draft in one, select the other for tests and search within its breadcrumb path. Check that the selected file opens at the requested line. Change roots during extension testing and verify that the previous controller loses approval. The [dev instructions](../README.md#on-dev-after-023) cover these steps. These checks deepen the existing rows without changing the score.

## Changes on dev since 0.2.2

On development builds after 0.2.2, choose **Manage Language Server Trust** before checking language features. Include a second run with local servers off. Editing and syntax highlighting should still work.

See the [unreleased changes](../CHANGELOG.md) for additions to the workflows above. The current score remains **13.5 out of 20**. Each partial workflow still has at least one important gap.

## Reassessment

For each release, record the tested revision, the operation that now succeeds, remaining gaps and the prior comparable score. Keep desktop interaction, live service checks, simulated fixtures and platform CI results distinct. Reassess a row only when its end-to-end behavior changes.
