use std::path::PathBuf;
use thiserror::Error;

/// Unified error type shared across VSRustium crates.
#[derive(Debug, Error)]
pub enum VsrError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("I/O error at {path}: {source}")]
    IoPath {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("Configuration error: {0}")]
    Config(String),

    #[error("JSON parse error: {0}")]
    Json(String),

    #[error("Invalid UTF-8 sequence: {0}")]
    Utf8(String),

    #[error("Invalid range or position: {0}")]
    InvalidRange(String),

    #[error("File not found: {0}")]
    NotFound(PathBuf),

    #[error("File is locked by another process: {0}")]
    FileLocked(PathBuf),

    #[error("Git error: {0}")]
    Git(String),

    #[error("LSP error: {0}")]
    Lsp(String),

    #[error("Terminal error: {0}")]
    Terminal(String),

    #[error("Process timed out after {0}ms")]
    Timeout(u64),

    #[error("Operation cancelled")]
    Cancelled,

    #[error("Unsupported feature: {0}")]
    Unsupported(String),

    #[error("{0}")]
    Other(String),
}

impl VsrError {
    /// Wraps an `std::io::Error` with the associated path context.
    #[must_use]
    pub fn io_path(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::IoPath { path: path.into(), source }
    }
}

/// Convenience `Result` alias using [`VsrError`].
pub type Result<T> = std::result::Result<T, VsrError>;
