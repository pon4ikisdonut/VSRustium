# Issue Guidelines

These rules keep issues in **VSRustium** easy to reproduce, triage, and close.

## 1. Before opening an issue

- Search both **open and closed** issues to avoid duplicates.
- Check the latest `main` release or `dev` branch — the bug may already be fixed.
- For feature requests, check [TODO.md](../TODO.md). VSRustium intentionally excludes built-in AI chat and Copilot features.
- Never include passwords, API tokens, private keys, or sensitive local file contents in logs or snippets.

## 2. One issue per bug

- File separate issues for unrelated bugs so each can be reviewed, fixed, and closed independently.
- Use a short, descriptive title:
  - `<area>: <what fails and where>` (e.g. `editor: build_move_lines_up_ops collapses Ctrl+L selection`)
  - For security/hardening issues: `security(<severity>): <summary>` (e.g. `security(medium): ...`)

## 3. Required information

Every **bug report** should include:
- Exact version or commit SHA (`v0.2.3` or `dev @ <sha>`).
- Operating system (and architecture if relevant).
- Minimal steps to reproduce, plus **expected vs actual** behavior.
- Exact file path and line numbers if identified in source code.

## 4. Security reports

- For **critical** vulnerabilities with active exploit risk, use [GitHub Security Advisories](https://github.com/pon4ikisdonut/VSRustium/security/advisories/new) instead of a public issue.
- Public security/hardening issues should stay concise and defensive: describe the root cause, impact, and suggested fix without weaponized exploit payloads.

## 5. Labels

Assign one type label (`bug`, `enhancement`, `documentation`, `question`, etc.), one or more `area:*` labels, and an `os:*` label **only** when the issue is OS-specific.

### Area labels (`area:*`)

| Label | Scope |
| --- | --- |
| `area: editor` | `vsr-editor`, cursors, history, `vsr-syntax` |
| `area: ui` | Workbench UI, overlays, dialogs, shortcuts |
| `area: lsp-dap` | `vsr-lsp`, LSP clients, DAP debugging |
| `area: terminal` | `vsr-terminal`, PTY, shell profiles |
| `area: git` | `vsr-git`, Source Control, stash, merge, branches |
| `area: workspace` | `vsr-workspace`, locks, watchers, search, snapshots |
| `area: config` | `vsr-config`, settings, JSONC, keybindings, snippets, themes |
| `area: extensions` | Extension host, VSIX, Open VSX, recommendations |
| `area: containers` | Dev Containers, Docker transport, container tasks/LSP |
| `area: notebook` | Notebooks, Python kernel, PNG output |
| `area: testing` | Test Explorer, coverage, test adapters |
| `area: remote` | SSH and SSHFS mounts |
| `area: updates` | Update checks, manifests, release signing |
| `area: packaging` | CI, scripts, Linux/macOS/Windows packaging |

### OS labels (`os:*`)

| Label | Scope |
| --- | --- |
| `os: windows` | Windows-specific issue |
| `os: linux` | Linux-specific issue |
| `os: macos` | macOS-specific issue |

## 6. Closing issues

- Link the fixing PR or commit (`Fixes #<number>`).
- Verify against the relevant tests before closing.
- If an issue is a duplicate or out of scope, leave a brief note and apply `duplicate`, `invalid`, or `wontfix`.
