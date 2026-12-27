use thiserror::Error;
use vsr_core::VsrError;

/// Errors produced by integrated PTY terminal sessions.
#[derive(Debug, Error)]
pub enum TerminalError {
    #[error("Failed to open PTY pair: {0}")]
    PtyOpen(String),

    #[error("Failed to spawn shell '{shell}': {reason}")]
    Spawn { shell: String, reason: String },

    #[error("Failed to clone PTY reader/writer: {0}")]
    PtyIo(String),

    #[error("Terminal write failed: {0}")]
    Write(#[source] std::io::Error),

    #[error("Terminal resize to {rows}x{cols} failed: {reason}")]
    Resize { rows: u16, cols: u16, reason: String },

    #[error("Terminal session is already closed")]
    Closed,

    #[error("Failed to query or wait on terminal process: {0}")]
    Process(String),
}

impl From<TerminalError> for VsrError {
    fn from(err: TerminalError) -> Self {
        Self::Terminal(err.to_string())
    }
}
