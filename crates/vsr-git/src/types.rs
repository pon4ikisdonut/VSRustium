use serde::{Deserialize, Serialize};

/// Status classification for a single file in a Git working tree or index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GitFileState {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflicted,
    Ignored,
}

impl GitFileState {
    /// Single-letter VS Code Source Control badge label (e.g. `M`, `A`, `D`, `R`, `U`, `C`).
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Copied => "C",
            Self::TypeChanged => "T",
            Self::Untracked => "U",
            Self::Conflicted => "!",
            Self::Ignored => "I",
        }
    }
}

/// A single changed, untracked, or conflicted file entry reported by `git status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitFileChange {
    /// Repository-relative path (UTF-8 lossy if the filesystem path contains non-UTF-8 bytes).
    pub path: String,
    /// Original path for renames and copies.
    pub orig_path: Option<String>,
    /// Change state for this entry in its bucket (staged / unstaged / untracked / conflicted).
    pub state: GitFileState,
}

/// Snapshot of a repository's branch, ahead/behind counts, and file changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    /// Current branch name, or `None` when HEAD is detached.
    pub branch: Option<String>,
    /// Current HEAD commit OID, or `None` for an unborn branch.
    pub head_oid: Option<String>,
    /// Tracking upstream ref name if configured.
    pub upstream: Option<String>,
    /// Commits ahead of upstream.
    pub ahead: u32,
    /// Commits behind upstream.
    pub behind: u32,
    /// Files with staged (index) changes.
    pub staged: Vec<GitFileChange>,
    /// Files with unstaged (worktree) changes.
    pub unstaged: Vec<GitFileChange>,
    /// Untracked files.
    pub untracked: Vec<GitFileChange>,
    /// Unmerged / conflicted files.
    pub conflicted: Vec<GitFileChange>,
}

impl GitStatus {
    /// Total number of changed files across all buckets.
    pub fn total_changes(&self) -> usize {
        self.staged.len() + self.unstaged.len() + self.untracked.len() + self.conflicted.len()
    }

    /// Returns `true` when there are no staged, unstaged, untracked, or conflicted entries.
    pub fn is_clean(&self) -> bool {
        self.total_changes() == 0
    }
}

/// Kind of line inside a unified diff hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffLineKind {
    Context,
    Added,
    Deleted,
}

/// A single line inside a unified diff hunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    /// 1-based line number in the old file, if present.
    pub old_line: Option<usize>,
    /// 1-based line number in the new file, if present.
    pub new_line: Option<usize>,
    /// Line text without the leading `+`, `-`, or ` ` marker and without trailing newline.
    pub content: String,
}

/// A structured unified diff hunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffHunk {
    pub header: String,
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub lines: Vec<DiffLine>,
}

/// Unified diff text plus parsed structured hunks for a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    pub staged: bool,
    pub raw: String,
    pub hunks: Vec<DiffHunk>,
}

/// Gutter change indicator type matching VS Code's editor gutter bars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GutterMarkKind {
    /// Green bar: newly added lines.
    Added,
    /// Blue bar: modified/replaced lines.
    Modified,
    /// Red triangle/marker: lines deleted at this position.
    Deleted,
}

/// A 1-based inclusive line range annotated in the editor gutter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GutterMark {
    /// 1-based starting line in the current file (clamped to `>= 1` for deletions at top of file).
    pub start_line: usize,
    /// 1-based inclusive ending line in the current file.
    pub end_line: usize,
    pub kind: GutterMarkKind,
}

/// Metadata for a commit returned by `recent_commits`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitInfo {
    pub hash: String,
    pub short_hash: String,
    pub author_name: String,
    pub author_email: String,
    /// Commit author Unix timestamp (seconds since epoch).
    pub timestamp: i64,
    pub subject: String,
}

/// Metadata for a local or remote branch returned by `branches`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchInfo {
    pub name: String,
    pub is_current: bool,
    pub is_remote: bool,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub last_commit_hash: Option<String>,
}

/// Blame annotation for a single line returned by `blame`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlameLine {
    /// 1-based line number in the working copy.
    pub line: usize,
    /// Abbreviated commit hash (typically 7 chars; `"0000000"` for uncommitted changes).
    pub commit_short: String,
    pub author: String,
    pub summary: String,
    /// Commit author Unix timestamp (seconds since epoch).
    pub timestamp: i64,
}
