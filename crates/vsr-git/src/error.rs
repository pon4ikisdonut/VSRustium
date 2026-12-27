use std::path::PathBuf;
use thiserror::Error;

/// Typed errors returned by `vsr-git` operations.
#[derive(Debug, Error)]
pub enum GitError {
    /// The `git` executable could not be found in `PATH` or at the configured path.
    #[error("git executable not found")]
    GitNotFound,

    /// The target directory is not inside a Git work tree.
    #[error("not a git repository: {0}")]
    NotARepository(PathBuf),

    /// A `git` subprocess exited with a non-zero status code.
    #[error("git {args} failed (exit {code:?}): {stderr}")]
    CommandFailed { args: String, code: Option<i32>, stderr: String },

    /// Output from `git` could not be parsed into the expected structure.
    #[error("invalid git output: {0}")]
    InvalidOutput(String),

    /// An invalid path (for example, empty or absolute where relative is expected) was supplied.
    #[error("invalid path: {0}")]
    InvalidPath(String),

    /// A commit was attempted with an empty or whitespace-only message.
    #[error("commit message must not be empty")]
    EmptyCommitMessage,

    /// Underlying I/O error while launching `git` or inspecting files.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, GitError>;

impl From<GitError> for vsr_core::VsrError {
    fn from(err: GitError) -> Self {
        match err {
            GitError::Io(io_err) => Self::Io(io_err),
            other => Self::Git(other.to_string()),
        }
    }
}
