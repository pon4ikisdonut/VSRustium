# VSRustium development backlog

Updated 2026-12-27 against main at `425a6e5`. Read [HANDOFF.md](HANDOFF.md) for the architecture, current behavior and verification commands. [CHANGELOG.md](CHANGELOG.md) records shipped and completed work. This file tracks work still to do. All update controls and settings below are **proposals**.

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

**Implemented on dev.** The check, settings, notification, release page link and fixture tests are in place. The action is **View Release**. Installation remains open pending U2–U5.

### U2 — Publish trustworthy releases

- [ ] Use a single version and source commit for all platforms. Fix the separate Linux bot bump described in [HANDOFF.md](HANDOFF.md) before relying on CI-generated version numbers.
- [ ] Generate a signed manifest after all assets are present. Bind version, platform, architecture, installation type, file name, exact byte length, SHA-256 and runtime requirements to each entry. Publish the detached signature and manifest last. Record the release commit.
- [ ] Use a maintained signature verification library and a pinned project public key. Keep signing keys outside the repository and client. Document key rotation, revocation and release recovery. Limit publishing credentials to the protected release job.
- [ ] Reject missing or invalid signatures, unexpected assets, wrong architecture, unsupported runtime requirements and older versions. Current v0.1.6 checksum files alone do not authenticate the publisher. Offer a manual release link for legacy releases.

### U3 — Download, verify and stage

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

- [ ] Mock no update, newer release, skip, snooze, two windows, disabled checks, timeout, 304, 403/429, malformed metadata, missing assets and a newer release appearing during download.
- [ ] Test invalid signatures, hash mismatch, unexpected archive content, unsupported OS/CPU/glibc, insufficient disk space, cancellation, stale locks, interrupted replacement and rollback. Ensure failed verification executes nothing.
- [ ] Exercise an upgrade between two signed fixture versions in disposable environments on Windows, Linux standalone, Debian/Ubuntu and Arch/Artix. Confirm the new version, existing settings, themes, extensions, unsaved text, workspace restoration and package ownership.
- [ ] Document supported installation paths, request frequency, opt-out, signature verification, recovery and remaining manual steps in README, HANDOFF and CHANGELOG. Report platform results individually.

## P1 — Finish the four recently added workflows

- [x] On dev, collect folder and workspace tasks in the background, resolve named folders and revalidate each authorized run. Track debug targets and folder labels separately below.

| Area | Next deliverable | Acceptance check |
| --- | --- | --- |
| Multi-root | [ ] Per-root Git discovery, source control selector and settings | Two repositories with different remotes and formatting rules. Stage in the second without modifying the first. |
| Multi-root | [ ] Folder-specific launch/task variables, project switching and workspace edits | Reopen a named workspace, select a launch target, rename a root label and retain unrelated JSONC settings. |
| Testing | [x] On dev, track Cargo packages, binary and test identity, hierarchy and source navigation | Two binaries with the same test name can run independently. |
| Testing | [x] On dev, pytest, failed-test rerun and per-test diagnostics | Run parameterized tests, cancel a long run, rerun failures and navigate to the correct line. |
| Testing | [ ] Coverage, test debugging and adapter APIs | Exercise an external adapter and report file and line coverage. |
| Extensions | [x] On dev, disable, enable, uninstall and update managed extensions with rollback | Keep external installations read-only and preserve the enabled state. Continue testing locked files and concurrent windows. |
| Extensions | [ ] Activation events, multiple hosts or extensions, dependency handling and API coverage | Run a documented fixture set with independent activation, command disposal, crash recovery and explicit trust. |
| Containers | [ ] End-to-end Docker validation, rebuild, stop and reconnect | In a disposable project verify shell, tests, lifecycle output, failure recovery and file persistence. |
| Containers | [ ] Remote process transport for LSP, tasks, Git, debug and extension execution | A tool installed only inside the container works there. Host fallback always requires an explicit choice. |

## P2 — Daily use and remaining parity

- [ ] **Recovery and trust** — centralize per-folder trust, handle external edits and concurrent windows, test failed saves and remote disconnections. Preserve recovery data across upgrades.
- [ ] **Editor** — arbitrary editor groups, drag and drop, sticky scroll, large-file responsiveness, Unicode and IME behavior. Compare screenshots and keyboard navigation at multiple scales.
- [ ] **Language tools** — audit semantic tokens, code actions, rename, inlay hints, references and multi-server routing against real language servers.
- [ ] **Git and merges** — independent repositories, branch and stash workflows, robust three-way conflict handling, keyboard navigation and explicit staging.
- [ ] **Debug and tasks** — attach, watches, conditional breakpoints, task dependencies, problem matchers and pre-launch tasks. Cover Windows quoting and cancellation.
- [ ] **Settings** — graphical shortcut editor, isolated profiles, explicit opt-in Settings Sync with conflict handling and exclusion of secrets.
- [ ] **Notebooks and remote** — rich output, kernel selection, interruption, SSH reconnect, verified SSHFS cleanup, port forwarding and WSL.
- [ ] **Workbench** — Markdown fidelity, CSS Emmet and Tab expansion, icon themes, keyboard-only navigation, accessibility and localization.
- [ ] **Performance** — record reproducible cold start, idle CPU/RSS, typing latency, project indexing and search benchmarks. Include hardware, build profile and fixture size.
- [ ] **Distribution** — test older glibc baselines, package dependencies and clean installs. Keep macOS source instructions current.

## Before closing a task

- [ ] Add regression tests and exercise the real workflow where possible. Record unavailable environments.
- [ ] Run the relevant checks from HANDOFF, review the diff, commit a coherent unit, push and inspect the resulting CI.
- [ ] Update this list, HANDOFF and the Unreleased changelog. Recalculate README coverage only when an assessed workflow changes. Keep the release and main figures separate.
