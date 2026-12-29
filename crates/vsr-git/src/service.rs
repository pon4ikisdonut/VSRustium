use crate::error::{GitError, Result};
use crate::parse::{
    compute_gutter_marks, parse_blame_porcelain, parse_branches_output, parse_log_output,
    parse_status_porcelain_v2_z, parse_unified_diff,
};
use crate::types::{BlameLine, BranchInfo, CommitInfo, FileDiff, GitStatus, GutterMark};
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use tokio::process::Command;

/// Configurable async wrapper around the native `git` executable.
///
/// Every subprocess call passes explicit arguments (never `sh -c`), disables interactive credential
/// prompts (`GIT_TERMINAL_PROMPT=0`), and separates path arguments with `--` to prevent option
/// injection.
#[derive(Debug, Clone)]
pub struct GitService {
    git_bin: OsString,
}

impl Default for GitService {
    fn default() -> Self {
        Self::new()
    }
}

impl GitService {
    /// Create a service using `git` from `PATH`.
    pub fn new() -> Self {
        Self { git_bin: OsString::from("git") }
    }

    /// Create a service pointing at an explicit `git` executable path.
    pub fn with_binary(git_bin: impl Into<OsString>) -> Self {
        Self { git_bin: git_bin.into() }
    }

    async fn run_raw(
        &self,
        cwd: &Path,
        args: &[&OsStr],
        allow_exit_codes: &[i32],
    ) -> Result<std::process::Output> {
        let mut cmd = Command::new(&self.git_bin);
        // Strip inherited GIT_* overrides so ambient environment variables cannot
        // redirect repository discovery, config, diff drivers, or SSH commands.
        for name in [
            "GIT_DIR",
            "GIT_COMMON_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_NAMESPACE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_PREFIX",
            "GIT_SHALLOW_FILE",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
            "GIT_GLOB_PATHSPECS",
            "GIT_NOGLOB_PATHSPECS",
            "GIT_ICASE_PATHSPECS",
            "GIT_EXTERNAL_DIFF",
            "GIT_SSH_COMMAND",
            "GIT_ASKPASS",
            "GIT_PAGER",
        ] {
            cmd.env_remove(name);
        }
        cmd.current_dir(cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            // Background status and diff must not compete with a user operation
            // just to refresh the cached index. Git still takes required locks.
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .env("LC_ALL", "C")
            .args([
                OsStr::new("--no-pager"),
                OsStr::new("-c"),
                OsStr::new("core.fsmonitor=false"),
                OsStr::new("-c"),
                OsStr::new("core.pager=cat"),
                OsStr::new("-c"),
                OsStr::new("color.ui=false"),
            ])
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        if args.first() == Some(&OsStr::new("--git-dir=.git")) {
            // A partial clone may try to fetch missing objects during a switch.
            cmd.env("GIT_ALLOW_PROTOCOL", "");
        }
        tracing::debug!(cwd = %cwd.display(), args = ?args, "invoking git");
        let output = cmd.output().await.map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                GitError::GitNotFound
            } else {
                GitError::Io(err)
            }
        })?;

        let code = output.status.code();
        if output.status.success() || code.is_some_and(|c| allow_exit_codes.contains(&c)) {
            return Ok(output);
        }

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if stderr.to_ascii_lowercase().contains("not a git repository") {
            return Err(GitError::NotARepository(cwd.to_path_buf()));
        }

        let joined = args.iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ");

        Err(GitError::CommandFailed { args: joined, code, stderr })
    }

    /// Returns `true` if the configured `git` binary can be invoked.
    pub async fn is_available(&self) -> bool {
        Command::new(&self.git_bin)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .is_ok_and(|s| s.success())
    }

    /// Discover the enclosing Git repository root directory for `path`, if any.
    pub async fn discover_repo(&self, path: &Path) -> Option<PathBuf> {
        let search_dir = if path.is_file() { path.parent()? } else { path };

        if !search_dir.exists() {
            return None;
        }

        let args = [OsStr::new("rev-parse"), OsStr::new("--show-toplevel")];
        let output = self.run_raw(search_dir, &args, &[]).await.ok()?;
        let root_str = String::from_utf8_lossy(&output.stdout);
        let trimmed = root_str.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    }

    /// Query repository branch info and changed files using `git status --porcelain=v2 -b -z`.
    pub async fn status(&self, repo_root: &Path) -> Result<GitStatus> {
        let args = [
            OsStr::new("-c"),
            OsStr::new("core.quotepath=false"),
            OsStr::new("status"),
            OsStr::new("--porcelain=v2"),
            OsStr::new("-b"),
            OsStr::new("-z"),
            OsStr::new("-uall"),
        ];
        let output = self.run_raw(repo_root, &args, &[]).await?;
        parse_status_porcelain_v2_z(&output.stdout)
    }

    /// Return the unified diff (raw + structured hunks) for `rel_path`.
    pub async fn file_diff(
        &self,
        repo_root: &Path,
        rel_path: &Path,
        staged: bool,
    ) -> Result<FileDiff> {
        validate_rel_path(rel_path)?;
        let mut args: Vec<&OsStr> = vec![
            OsStr::new("-c"),
            OsStr::new("core.quotepath=false"),
            OsStr::new("diff"),
            OsStr::new("--no-color"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
        ];
        if staged {
            args.push(OsStr::new("--cached"));
        }
        args.push(OsStr::new("--"));
        args.push(rel_path.as_os_str());

        let output = self.run_raw(repo_root, &args, &[]).await?;
        let raw = String::from_utf8_lossy(&output.stdout).into_owned();
        let display_path = rel_path.to_string_lossy().into_owned();
        Ok(parse_unified_diff(&raw, &display_path, staged))
    }

    /// Compute VS Code-style gutter markers (`Added` / `Modified` / `Deleted`) for `rel_path`.
    ///
    /// Diffs the working tree file against `HEAD` (falling back to index diff for unborn repos).
    pub async fn line_gutter_diff(
        &self,
        repo_root: &Path,
        rel_path: &Path,
    ) -> Result<Vec<GutterMark>> {
        validate_rel_path(rel_path)?;
        let args = [
            OsStr::new("-c"),
            OsStr::new("core.quotepath=false"),
            OsStr::new("diff"),
            OsStr::new("--no-color"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new("-U0"),
            OsStr::new("HEAD"),
            OsStr::new("--"),
            rel_path.as_os_str(),
        ];

        let output = match self.run_raw(repo_root, &args, &[]).await {
            Ok(out) => out,
            Err(GitError::CommandFailed { stderr, .. }) if is_unborn_head_error(&stderr) => {
                let fallback = [
                    OsStr::new("-c"),
                    OsStr::new("core.quotepath=false"),
                    OsStr::new("diff"),
                    OsStr::new("--no-color"),
                    OsStr::new("--no-ext-diff"),
                    OsStr::new("--no-textconv"),
                    OsStr::new("-U0"),
                    OsStr::new("--"),
                    rel_path.as_os_str(),
                ];
                self.run_raw(repo_root, &fallback, &[]).await?
            }
            Err(err) => return Err(err),
        };

        let raw = String::from_utf8_lossy(&output.stdout);
        Ok(compute_gutter_marks(&raw))
    }

    /// Stage a single repository-relative path.
    pub async fn stage(&self, repo_root: &Path, rel_path: &Path) -> Result<()> {
        validate_rel_path(rel_path)?;
        let args = [OsStr::new("add"), OsStr::new("--"), rel_path.as_os_str()];
        self.run_raw(repo_root, &args, &[]).await?;
        Ok(())
    }

    /// Unstage a single repository-relative path without discarding working tree edits.
    pub async fn unstage(&self, repo_root: &Path, rel_path: &Path) -> Result<()> {
        validate_rel_path(rel_path)?;
        let args =
            [OsStr::new("restore"), OsStr::new("--staged"), OsStr::new("--"), rel_path.as_os_str()];
        match self.run_raw(repo_root, &args, &[]).await {
            Ok(_) => Ok(()),
            // On an unborn branch with no HEAD commit yet, fall back to `git rm --cached`.
            Err(GitError::CommandFailed { stderr, .. }) if is_unborn_head_error(&stderr) => {
                let fallback = [
                    OsStr::new("rm"),
                    OsStr::new("--cached"),
                    OsStr::new("--quiet"),
                    OsStr::new("--"),
                    rel_path.as_os_str(),
                ];
                self.run_raw(repo_root, &fallback, &[]).await?;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    /// Stage all changes in the repository (`git add -A`).
    pub async fn stage_all(&self, repo_root: &Path) -> Result<()> {
        let args = [OsStr::new("add"), OsStr::new("-A")];
        self.run_raw(repo_root, &args, &[]).await?;
        Ok(())
    }

    /// Unstage all staged changes in the index.
    pub async fn unstage_all(&self, repo_root: &Path) -> Result<()> {
        let args = [OsStr::new("restore"), OsStr::new("--staged"), OsStr::new(".")];
        match self.run_raw(repo_root, &args, &[]).await {
            Ok(_) => Ok(()),
            Err(GitError::CommandFailed { stderr, .. }) if is_unborn_head_error(&stderr) => {
                let fallback = [
                    OsStr::new("rm"),
                    OsStr::new("-r"),
                    OsStr::new("--cached"),
                    OsStr::new("--quiet"),
                    OsStr::new("."),
                ];
                self.run_raw(repo_root, &fallback, &[]).await?;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    /// Discard unstaged working tree changes for `rel_path`.
    ///
    /// For tracked files, restores the file from the index via `git checkout -- <path>`.
    /// For untracked files, removes the file from disk only if it is confirmed untracked by `status`.
    pub async fn discard_changes(&self, repo_root: &Path, rel_path: &Path) -> Result<()> {
        validate_rel_path(rel_path)?;
        let args = [OsStr::new("checkout"), OsStr::new("--"), rel_path.as_os_str()];

        match self.run_raw(repo_root, &args, &[]).await {
            Ok(_) => Ok(()),
            Err(GitError::CommandFailed { stderr, .. })
                if stderr.contains("did not match any file(s) known to git") =>
            {
                let st = self.status(repo_root).await?;
                let rel_str = rel_path.to_string_lossy();
                #[cfg(windows)]
                let rel_str = rel_str.replace('\\', "/");
                let is_untracked = st.untracked.iter().any(|c| c.path == rel_str);
                if is_untracked {
                    let root = repo_root.to_owned();
                    let relative = rel_path.to_owned();
                    return tokio::task::spawn_blocking(move || {
                        remove_untracked_file(&root, &relative)
                    })
                    .await
                    .map_err(std::io::Error::other)?;
                }
                Err(GitError::InvalidPath(format!(
                    "path is neither tracked nor an untracked file: {rel_str}"
                )))
            }
            Err(err) => Err(err),
        }
    }

    /// Commit staged changes with `message`, returning the new commit hash.
    pub async fn commit(&self, repo_root: &Path, message: &str) -> Result<String> {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return Err(GitError::EmptyCommitMessage);
        }
        let args = [OsStr::new("commit"), OsStr::new("-m"), OsStr::new(trimmed)];
        self.run_raw(repo_root, &args, &[]).await?;

        let rev_args = [OsStr::new("rev-parse"), OsStr::new("HEAD")];
        let rev_out = self.run_raw(repo_root, &rev_args, &[]).await?;
        Ok(String::from_utf8_lossy(&rev_out.stdout).trim().to_owned())
    }

    /// Fetch up to `limit` most recent commits on the current branch.
    pub async fn recent_commits(&self, repo_root: &Path, limit: usize) -> Result<Vec<CommitInfo>> {
        self.commit_log(repo_root, None, limit).await
    }

    /// Fetch history for one literal repository-relative file, following renames.
    pub async fn file_history(
        &self,
        repo_root: &Path,
        rel_path: &Path,
        limit: usize,
    ) -> Result<Vec<CommitInfo>> {
        validate_rel_path(rel_path)?;
        self.commit_log(repo_root, Some(rel_path), limit).await
    }

    async fn commit_log(
        &self,
        repo_root: &Path,
        rel_path: Option<&Path>,
        limit: usize,
    ) -> Result<Vec<CommitInfo>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit_str = limit.to_string();
        let mut args = vec![
            OsStr::new("-c"),
            OsStr::new("core.quotepath=false"),
            OsStr::new("log"),
            OsStr::new("-n"),
            OsStr::new(&limit_str),
            OsStr::new("--format=%H%x1f%h%x1f%an%x1f%ae%x1f%at%x1f%s%x1e"),
        ];
        if let Some(path) = rel_path {
            args.extend([OsStr::new("--follow"), OsStr::new("--"), path.as_os_str()]);
        }
        match self.run_raw(repo_root, &args, &[]).await {
            Ok(out) => Ok(parse_log_output(&out.stdout)),
            // Newly initialized repo with no commits yet.
            Err(GitError::CommandFailed { stderr, .. })
                if stderr.contains("does not have any commits yet") =>
            {
                Ok(Vec::new())
            }
            Err(err) => Err(err),
        }
    }

    /// List local and remote branches with current-branch and tracking info.
    pub async fn branches(&self, repo_root: &Path) -> Result<Vec<BranchInfo>> {
        // A same-named tag can turn refname:short into "heads/topic". Strip
        // exactly refs/heads/ or refs/remotes/ so the picker keeps the real name.
        let args = [
            OsStr::new("for-each-ref"),
            OsStr::new(
                "--format=%(refname)\x1f%(refname:lstrip=2)\x1f%(HEAD)\x1f%(upstream:short)\x1f%(upstream:track)\x1f%(objectname)\x1f%(symref)",
            ),
            OsStr::new("refs/heads"),
            OsStr::new("refs/remotes"),
        ];
        let output = self.run_raw(repo_root, &args, &[]).await?;
        Ok(parse_branches_output(&output.stdout))
    }

    /// Read the contents of `rel_path` at git revision `rev` (e.g. `"HEAD"`, `"HEAD~1"`, branch).
    ///
    /// Intended for side-by-side diff base content vs the working tree.
    pub async fn show_file_at_ref(
        &self,
        repo_root: &Path,
        rel_path: &Path,
        rev: &str,
    ) -> Result<String> {
        validate_rel_path(rel_path)?;
        let rev_trimmed = rev.trim();
        validate_ref_name(rev_trimmed, "revision")?;
        let normalized_rel = rel_path.to_string_lossy().replace('\\', "/");
        let spec = format!("{rev_trimmed}:{normalized_rel}");
        let args = [
            OsStr::new("-c"),
            OsStr::new("core.quotepath=false"),
            OsStr::new("show"),
            OsStr::new(&spec),
        ];
        let output = self.run_raw(repo_root, &args, &[]).await?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Switch to a literal local branch, preserving compatible uncommitted work.
    pub async fn checkout_branch(&self, repo_root: &Path, name: &str) -> Result<()> {
        validate_ref_name(name, "branch name")?;
        if name != name.trim()
            || name.contains(char::is_control)
            || name.contains(['*', '?', '[', '\\', ':', '^', '~'])
            || name.contains("@{")
            || name == "@"
            || name.eq_ignore_ascii_case("HEAD")
            || name.to_ascii_uppercase().ends_with("_HEAD")
            || name.split_once('/').is_some_and(|(prefix, _)| {
                ["refs", "heads", "tags", "remotes"].iter().any(|s| prefix.eq_ignore_ascii_case(s))
            })
            || (matches!(name.len(), 40 | 64) && name.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(GitError::InvalidPath("Expected a literal local branch name.".into()));
        }

        // for-each-ref also matches descendants. Compare the full spelling,
        // require a commit and an empty symref, and retain the exact object ID.
        let target = format!("refs/heads/{name}");
        let check = [
            "--git-dir=.git",
            "--work-tree=.",
            "for-each-ref",
            "--count=1",
            "--format=%(HEAD)%(refname)%00%(objecttype)%00%(symref)%00%(objectname)",
            &target,
        ]
        .map(OsStr::new);
        let mut expected = self.run_raw(repo_root, &check, &[]).await?.stdout;
        let prefix = format!("{target}\0commit\0\0");
        if !expected.get(1..).is_some_and(|row| row.starts_with(prefix.as_bytes())) {
            return Err(GitError::InvalidPath(
                "Expected an existing, non-symbolic local branch. Refresh the branch list.".into(),
            ));
        }
        expected[0] = b'*';
        // Even if the branch disappears after inspection, never create a
        // tracking branch, detach, or treat the argument as a checkout path.
        let args = [
            "--git-dir=.git",
            "--work-tree=.",
            "-c",
            "core.hooksPath=/dev/null",
            "switch",
            "--no-guess",
            "--no-overwrite-ignore",
            "--no-recurse-submodules",
            name,
        ]
        .map(OsStr::new);
        self.run_raw(repo_root, &args, &[]).await?;
        if self.run_raw(repo_root, &check, &[]).await?.stdout != expected {
            return Err(GitError::InvalidOutput(
                "Switch completed but HEAD or the branch changed. Check Git status.".into(),
            ));
        }
        Ok(())
    }

    /// Create a new branch `name`, optionally checking it out immediately.
    pub async fn create_branch(&self, repo_root: &Path, name: &str, checkout: bool) -> Result<()> {
        validate_ref_name(name, "branch name")?;
        // Git can expand @{-N} to a different branch. Never normalize a
        // reviewed name, including leading or trailing whitespace.
        if name != name.trim() || name.contains("@{") || matches!(name, "@" | "HEAD") {
            return Err(GitError::InvalidPath("Expected a literal branch name".into()));
        }
        if checkout {
            // Create and switch in one operation. Never force, inherit an
            // upstream, run checkout hooks or recurse into submodules. Pin
            // discovery to this worktree even if its .git disappears.
            let args = [
                "--git-dir=.git",
                "--work-tree=.",
                "-c",
                "core.hooksPath=/dev/null",
                "switch",
                "--no-recurse-submodules",
                "--no-track",
                "-c",
                name,
            ]
            .map(OsStr::new);
            self.run_raw(repo_root, &args, &[]).await?;
        } else {
            let args = [OsStr::new("branch"), OsStr::new("--"), OsStr::new(name)];
            self.run_raw(repo_root, &args, &[]).await?;
        }
        Ok(())
    }

    /// Create a new tracking branch from a reviewed, locally cached remote ref.
    /// The caller checks the worktree and mapping under its mutation lock.
    pub async fn checkout_tracking(
        &self,
        root: &Path,
        remote: &str,
        name: &str,
        oid: &str,
    ) -> Result<()> {
        for value in [remote, name] {
            validate_ref_name(value, "tracking branch")?;
            if value.contains("@{")
                || value.contains(['*', '?', '[', '\\'])
                || value.contains(char::is_control)
                || value.eq_ignore_ascii_case("HEAD")
            {
                return Err(GitError::InvalidPath("Expected a literal tracking branch".into()));
            }
        }
        let target = format!("refs/remotes/{remote}/{name}");
        // A dangling local symref is absent from for-each-ref, but a write
        // through it could create a branch under an entirely different name.
        let destination = format!("refs/heads/{name}");
        let symbolic = [
            "--git-dir=.git",
            "--work-tree=.",
            "symbolic-ref",
            "--quiet",
            "--no-recurse",
            &destination,
        ]
        .map(OsStr::new);
        if self.run_raw(root, &symbolic, &[1]).await?.status.success() {
            return Err(GitError::InvalidPath("Local branch is a symbolic reference.".into()));
        }
        let check = [
            "--git-dir=.git",
            "--work-tree=.",
            "for-each-ref",
            "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(symref)",
            &target,
        ]
        .map(OsStr::new);
        let actual = self.run_raw(root, &check, &[]).await?;
        if !matches!(oid.len(), 40 | 64)
            || !oid.bytes().all(|b| b.is_ascii_hexdigit())
            || actual.stdout != format!("{target}\0commit\0{oid}\0\n").as_bytes()
        {
            return Err(GitError::InvalidPath("Remote ref changed. Review it again.".into()));
        }
        let args = [
            "--git-dir=.git",
            "--work-tree=.",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "branch.autoSetupRebase=never",
            "switch",
            "--no-guess",
            "--no-overwrite-ignore",
            "--no-recurse-submodules",
            "--track=direct",
            "-c",
            name,
            &target,
        ]
        .map(OsStr::new);
        self.run_raw(root, &args, &[]).await?;
        Ok(())
    }

    /// Delete local branch `name` (`-d`, or `-D` when `force` is `true`).
    pub async fn delete_branch(&self, repo_root: &Path, name: &str, force: bool) -> Result<()> {
        let name = name.trim();
        validate_ref_name(name, "branch name")?;
        let flag = if force { "-D" } else { "-d" };
        let args = [OsStr::new("branch"), OsStr::new(flag), OsStr::new("--"), OsStr::new(name)];
        self.run_raw(repo_root, &args, &[]).await?;
        Ok(())
    }

    /// Amend the latest commit, optionally replacing its message.
    ///
    /// Pass `None` to keep the existing commit message (`--no-edit`). Returns the new `HEAD` hash.
    pub async fn amend_commit(&self, repo_root: &Path, message: Option<&str>) -> Result<String> {
        match message {
            Some(msg) => {
                let trimmed = msg.trim();
                if trimmed.is_empty() {
                    return Err(GitError::EmptyCommitMessage);
                }
                let args = [
                    OsStr::new("commit"),
                    OsStr::new("--amend"),
                    OsStr::new("-m"),
                    OsStr::new(trimmed),
                ];
                self.run_raw(repo_root, &args, &[]).await?;
            }
            None => {
                let args = [OsStr::new("commit"), OsStr::new("--amend"), OsStr::new("--no-edit")];
                self.run_raw(repo_root, &args, &[]).await?;
            }
        }
        let rev_args = [OsStr::new("rev-parse"), OsStr::new("HEAD")];
        let rev_out = self.run_raw(repo_root, &rev_args, &[]).await?;
        Ok(String::from_utf8_lossy(&rev_out.stdout).trim().to_owned())
    }

    /// Push working tree and index changes onto the stash stack.
    pub async fn stash_push(&self, repo_root: &Path, message: Option<&str>) -> Result<String> {
        let trimmed = message.map(str::trim).filter(|s| !s.is_empty());
        let output = if let Some(msg) = trimmed {
            let args = [OsStr::new("stash"), OsStr::new("push"), OsStr::new("-m"), OsStr::new(msg)];
            self.run_raw(repo_root, &args, &[]).await?
        } else {
            let args = [OsStr::new("stash"), OsStr::new("push")];
            self.run_raw(repo_root, &args, &[]).await?
        };
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    /// Apply and drop the most recent stash entry.
    pub async fn stash_pop(&self, repo_root: &Path) -> Result<String> {
        let args = [OsStr::new("stash"), OsStr::new("pop")];
        let output = self.run_raw(repo_root, &args, &[]).await?;
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    /// Non-interactively fetch updates from configured remotes (`git fetch --prune`).
    pub async fn fetch(&self, repo_root: &Path) -> Result<String> {
        let args = [OsStr::new("fetch"), OsStr::new("--prune")];
        let output = self.run_raw(repo_root, &args, &[]).await?;
        Ok(combine_trimmed_output(&output))
    }

    /// Non-interactively pull updates for the current branch (`git pull --no-edit`).
    pub async fn pull(&self, repo_root: &Path) -> Result<String> {
        let args = [OsStr::new("pull"), OsStr::new("--no-edit")];
        let output = self.run_raw(repo_root, &args, &[]).await?;
        Ok(combine_trimmed_output(&output))
    }

    /// Non-interactively push the current branch to its upstream remote (`git push`).
    pub async fn push(&self, repo_root: &Path) -> Result<String> {
        let args = [OsStr::new("push")];
        let output = self.run_raw(repo_root, &args, &[]).await?;
        Ok(combine_trimmed_output(&output))
    }

    /// Compute per-line blame annotations for `rel_path` via `git blame --porcelain`.
    pub async fn blame(&self, repo_root: &Path, rel_path: &Path) -> Result<Vec<BlameLine>> {
        validate_rel_path(rel_path)?;
        let args = [
            OsStr::new("-c"),
            OsStr::new("core.quotepath=false"),
            OsStr::new("blame"),
            OsStr::new("--porcelain"),
            OsStr::new("--no-ext-diff"),
            OsStr::new("--no-textconv"),
            OsStr::new("--"),
            rel_path.as_os_str(),
        ];
        match self.run_raw(repo_root, &args, &[]).await {
            Ok(out) => Ok(parse_blame_porcelain(&out.stdout)),
            Err(GitError::CommandFailed { stderr, .. }) if is_unborn_head_error(&stderr) => {
                Ok(Vec::new())
            }
            Err(err) => Err(err),
        }
    }
}

fn combine_trimmed_output(output: &std::process::Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    match (stdout.is_empty(), stderr.is_empty()) {
        (false, true) => stdout,
        (true, false) => stderr,
        (true, true) => String::new(),
        (false, false) => format!("{stdout}\n{stderr}"),
    }
}

fn validate_ref_name(name: &str, label: &str) -> Result<()> {
    if name.is_empty() {
        return Err(GitError::InvalidPath(format!("{label} must not be empty")));
    }
    if name.starts_with('-') {
        return Err(GitError::InvalidPath(format!("{label} must not start with '-': {name}")));
    }
    Ok(())
}

fn is_unborn_head_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("could not resolve head")
        || lower.contains("could not resolve 'head'")
        || lower.contains("invalid reference: head")
        || lower.contains("invalid reference: 'head'")
        || lower.contains("ambiguous argument 'head'")
        || lower.contains("no such ref: head")
        || lower.contains("no such ref: 'head'")
        || lower.contains("unknown revision")
}

fn invalid_untracked(relative: &Path) -> GitError {
    GitError::InvalidPath(format!(
        "Expected an untracked regular file without links: {}",
        relative.display()
    ))
}

// Resolve each folder relative to the preceding handle. A renamed or replaced
// ancestor cannot redirect the final unlink through a new symlink. A concurrent
// replacement of the final name is still possible, so never unlink a directory.
#[cfg(unix)]
fn remove_untracked_file(root: &Path, relative: &Path) -> Result<()> {
    use rustix::fs::{open, openat, statat, unlinkat, AtFlags, FileType, Mode, OFlags};
    let invalid = || invalid_untracked(relative);
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut parent = open(root, flags, Mode::empty()).map_err(|_| invalid())?;
    let mut components = relative.components().peekable();
    while let Some(Component::Normal(name)) = components.next() {
        if components.peek().is_some() {
            parent = openat(&parent, name, flags, Mode::empty()).map_err(|_| invalid())?;
            continue;
        }
        let stat =
            statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(std::io::Error::from)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(invalid());
        }
        unlinkat(&parent, name, AtFlags::empty()).map_err(std::io::Error::from)?;
        return Ok(());
    }
    Err(invalid())
}

// Recheck the whole path after status, with no async yield between the
// metadata checks and unlink. A separate process can still race these calls.
#[cfg(not(unix))]
fn remove_untracked_file(root: &Path, relative: &Path) -> Result<()> {
    let invalid = || invalid_untracked(relative);
    let mut path = root.to_owned();
    let mut components = relative.components();
    loop {
        let next = components.next();
        let meta = path.symlink_metadata()?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err(invalid());
            }
        }
        match next {
            Some(Component::Normal(name)) if meta.is_dir() => path.push(name),
            None if path != root && meta.is_file() => {
                std::fs::remove_file(path)?;
                return Ok(());
            }
            _ => return Err(invalid()),
        }
    }
}

fn validate_rel_path(rel_path: &Path) -> Result<()> {
    if rel_path.as_os_str().is_empty() {
        return Err(GitError::InvalidPath("path must not be empty".to_owned()));
    }
    if rel_path.is_absolute() {
        return Err(GitError::InvalidPath(format!(
            "expected repository-relative path, got absolute path: {}",
            rel_path.display()
        )));
    }
    if rel_path.components().any(|component| component == Component::ParentDir) {
        return Err(GitError::InvalidPath(format!(
            "parent directory components are not allowed: {}",
            rel_path.display()
        )));
    }
    Ok(())
}

/// Discover the enclosing Git repository root directory for `path`, if any.
pub async fn discover_repo(path: impl AsRef<Path>) -> Option<PathBuf> {
    GitService::new().discover_repo(path.as_ref()).await
}

/// Query repository status using `git status --porcelain=v2 -b -z`.
pub async fn status(repo_root: impl AsRef<Path>) -> Result<GitStatus> {
    GitService::new().status(repo_root.as_ref()).await
}

/// Return unified diff text and structured hunks for `rel_path`.
pub async fn file_diff(
    repo_root: impl AsRef<Path>,
    rel_path: impl AsRef<Path>,
    staged: bool,
) -> Result<FileDiff> {
    GitService::new().file_diff(repo_root.as_ref(), rel_path.as_ref(), staged).await
}

/// Compute VS Code-style line gutter diff markers for `rel_path`.
pub async fn line_gutter_diff(
    repo_root: impl AsRef<Path>,
    rel_path: impl AsRef<Path>,
) -> Result<Vec<GutterMark>> {
    GitService::new().line_gutter_diff(repo_root.as_ref(), rel_path.as_ref()).await
}

/// Stage a single repository-relative file.
pub async fn stage(repo_root: impl AsRef<Path>, rel_path: impl AsRef<Path>) -> Result<()> {
    GitService::new().stage(repo_root.as_ref(), rel_path.as_ref()).await
}

/// Unstage a single repository-relative file.
pub async fn unstage(repo_root: impl AsRef<Path>, rel_path: impl AsRef<Path>) -> Result<()> {
    GitService::new().unstage(repo_root.as_ref(), rel_path.as_ref()).await
}

/// Stage all changes in `repo_root`.
pub async fn stage_all(repo_root: impl AsRef<Path>) -> Result<()> {
    GitService::new().stage_all(repo_root.as_ref()).await
}

/// Unstage all staged changes in `repo_root`.
pub async fn unstage_all(repo_root: impl AsRef<Path>) -> Result<()> {
    GitService::new().unstage_all(repo_root.as_ref()).await
}

/// Discard unstaged working tree changes for `rel_path`.
pub async fn discard_changes(
    repo_root: impl AsRef<Path>,
    rel_path: impl AsRef<Path>,
) -> Result<()> {
    GitService::new().discard_changes(repo_root.as_ref(), rel_path.as_ref()).await
}

/// Commit staged changes with `message`, returning the new commit hash.
pub async fn commit(repo_root: impl AsRef<Path>, message: &str) -> Result<String> {
    GitService::new().commit(repo_root.as_ref(), message).await
}

/// Fetch up to `limit` most recent commits.
pub async fn recent_commits(repo_root: impl AsRef<Path>, limit: usize) -> Result<Vec<CommitInfo>> {
    GitService::new().recent_commits(repo_root.as_ref(), limit).await
}

/// List local and remote branches.
pub async fn branches(repo_root: impl AsRef<Path>) -> Result<Vec<BranchInfo>> {
    GitService::new().branches(repo_root.as_ref()).await
}

/// Read the contents of `rel_path` at git revision `rev` (e.g. `"HEAD"`).
pub async fn show_file_at_ref(
    repo_root: impl AsRef<Path>,
    rel_path: impl AsRef<Path>,
    rev: &str,
) -> Result<String> {
    GitService::new().show_file_at_ref(repo_root.as_ref(), rel_path.as_ref(), rev).await
}

/// Switch the working tree to an existing branch `name`.
pub async fn checkout_branch(repo_root: impl AsRef<Path>, name: &str) -> Result<()> {
    GitService::new().checkout_branch(repo_root.as_ref(), name).await
}

/// Create a new branch `name`, optionally checking it out immediately.
pub async fn create_branch(repo_root: impl AsRef<Path>, name: &str, checkout: bool) -> Result<()> {
    GitService::new().create_branch(repo_root.as_ref(), name, checkout).await
}

/// Delete local branch `name` (`-d`, or `-D` when `force` is `true`).
pub async fn delete_branch(repo_root: impl AsRef<Path>, name: &str, force: bool) -> Result<()> {
    GitService::new().delete_branch(repo_root.as_ref(), name, force).await
}

/// Amend the latest commit, optionally replacing its message.
pub async fn amend_commit(repo_root: impl AsRef<Path>, message: Option<&str>) -> Result<String> {
    GitService::new().amend_commit(repo_root.as_ref(), message).await
}

/// Push changes onto the stash stack.
pub async fn stash_push(repo_root: impl AsRef<Path>, message: Option<&str>) -> Result<String> {
    GitService::new().stash_push(repo_root.as_ref(), message).await
}

/// Pop the top stash entry.
pub async fn stash_pop(repo_root: impl AsRef<Path>) -> Result<String> {
    GitService::new().stash_pop(repo_root.as_ref()).await
}

/// Non-interactively fetch from configured remotes.
pub async fn fetch(repo_root: impl AsRef<Path>) -> Result<String> {
    GitService::new().fetch(repo_root.as_ref()).await
}

/// Non-interactively pull for the current branch.
pub async fn pull(repo_root: impl AsRef<Path>) -> Result<String> {
    GitService::new().pull(repo_root.as_ref()).await
}

/// Non-interactively push the current branch.
pub async fn push(repo_root: impl AsRef<Path>) -> Result<String> {
    GitService::new().push(repo_root.as_ref()).await
}

/// Compute per-line blame annotations for `rel_path`.
pub async fn blame(
    repo_root: impl AsRef<Path>,
    rel_path: impl AsRef<Path>,
) -> Result<Vec<BlameLine>> {
    GitService::new().blame(repo_root.as_ref(), rel_path.as_ref()).await
}

#[cfg(test)]
mod discard_tests {
    use super::*;
    use std::fs;

    #[test]
    fn untracked_discard_only_removes_regular_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        fs::create_dir(root.join("nested"))?;
        fs::write(root.join("nested/new.txt"), "new")?;
        assert!(remove_untracked_file(root, Path::new("nested")).is_err());
        assert!(remove_untracked_file(root, Path::new("../new.txt")).is_err());
        remove_untracked_file(root, Path::new("nested/new.txt"))?;
        assert!(!root.join("nested/new.txt").exists());
        assert!(root.join("nested").is_dir());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn untracked_discard_rejects_replaced_parent_and_leaf() -> Result<()> {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().join("repo");
        let outside = tmp.path().join("outside");
        fs::create_dir(&root)?;
        fs::create_dir(&outside)?;
        let file = outside.join("keep.txt");
        fs::write(&file, "keep")?;
        symlink(&outside, root.join("folder"))?;
        symlink(&file, root.join("link"))?;
        for relative in ["folder/keep.txt", "link"] {
            assert!(matches!(
                remove_untracked_file(&root, Path::new(relative)),
                Err(GitError::InvalidPath(_))
            ));
        }
        assert!(root.join("link").is_symlink());
        assert_eq!(fs::read_to_string(file)?, "keep");
        Ok(())
    }
}
