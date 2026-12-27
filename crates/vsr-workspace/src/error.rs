use std::path::PathBuf;
use thiserror::Error;

/// Typed errors returned by `vsr-workspace` operations.
#[derive(Debug, Error)]
pub enum WorkspaceError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("io error at {path}: {source}")]
    IoPath {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid glob pattern '{pattern}': {source}")]
    InvalidGlob {
        pattern: String,
        #[source]
        source: globset::Error,
    },

    #[error(
        "files.exclude pattern '{0}' expects one sibling filename, optionally with $(basename)"
    )]
    InvalidSibling(String),

    #[error("invalid search regex '{pattern}': {source}")]
    InvalidRegex {
        pattern: String,
        #[source]
        source: regex::Error,
    },

    #[error("file is locked by another handle or process: {0}")]
    FileLocked(PathBuf),

    #[error("path already exists: {0}")]
    AlreadyExists(PathBuf),

    #[error("path does not exist: {0}")]
    NotFound(PathBuf),

    #[error("expected directory: {0}")]
    NotADirectory(PathBuf),

    #[error("delete confirmation is required before deleting: {0}")]
    DeleteNotConfirmed(PathBuf),

    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("file watcher error: {0}")]
    Watcher(#[from] notify::Error),

    #[error("task join error: {0}")]
    Task(String),
}

pub type Result<T> = std::result::Result<T, WorkspaceError>;

impl From<WorkspaceError> for vsr_core::VsrError {
    fn from(err: WorkspaceError) -> Self {
        match err {
            WorkspaceError::Io(io_err) => Self::Io(io_err),
            WorkspaceError::IoPath { path, source } => Self::IoPath { path, source },
            WorkspaceError::FileLocked(path) => Self::FileLocked(path),
            WorkspaceError::NotFound(path) => Self::NotFound(path),
            WorkspaceError::Json(e) => Self::Json(e.to_string()),
            other => Self::Other(other.to_string()),
        }
    }
}
