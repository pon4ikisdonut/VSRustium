use crate::error::{GitError, Result};
use crate::parse::{
    compute_gutter_marks, parse_branches_output, parse_log_output, parse_status_porcelain_v2_z,
    parse_unified_diff,
};
use crate::types::{BranchInfo, CommitInfo, FileDiff, GitStatus, GutterMark};
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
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
        cmd.current_dir(cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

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
                let is_untracked = st.untracked.iter().any(|c| c.path == rel_str.as_ref());
                if is_untracked {
                    let full = repo_root.join(rel_path);
                    if full.is_file() {
                        tokio::fs::remove_file(&full).await?;
                        return Ok(());
                    }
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
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit_str = limit.to_string();
        let args = [
            OsStr::new("-c"),
            OsStr::new("core.quotepath=false"),
            OsStr::new("log"),
            OsStr::new("-n"),
            OsStr::new(&limit_str),
            OsStr::new("--format=%H%x1f%h%x1f%an%x1f%ae%x1f%at%x1f%s%x1e"),
        ];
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
        let args = [
            OsStr::new("for-each-ref"),
            OsStr::new(
                "--format=%(refname)\x1f%(refname:short)\x1f%(HEAD)\x1f%(upstream:short)\x1f%(upstream:track)\x1f%(objectname:short)",
            ),
            OsStr::new("refs/heads"),
            OsStr::new("refs/remotes"),
        ];
        let output = self.run_raw(repo_root, &args, &[]).await?;
        Ok(parse_branches_output(&output.stdout))
    }
}

fn is_unborn_head_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("could not resolve head")
        || lower.contains("could not resolve 'head'")
        || lower.contains("invalid reference: head")
        || lower.contains("invalid reference: 'head'")
        || lower.contains("ambiguous argument 'head'")
        || lower.contains("unknown revision")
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
