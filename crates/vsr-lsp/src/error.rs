use std::collections::HashMap;
use std::path::PathBuf;

use thiserror::Error;
use vsr_core::VsrError;

/// Errors produced by LSP framing, protocol client, DAP, or extension registry operations.
#[derive(Debug, Error)]
pub enum LspError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Invalid frame header: {0}")]
    InvalidHeader(String),

    #[error("Frame size {size} exceeds maximum allowed {max}")]
    FrameTooLarge { size: usize, max: usize },

    #[error("Unexpected EOF while reading framed message")]
    UnexpectedEof,

    #[error("Writer is busy finishing an interrupted frame")]
    WriteInProgress,

    #[error("Write returned zero bytes before frame completed")]
    WriteZero,

    #[error("LSP server process failed to spawn '{command}': {reason}")]
    Spawn { command: String, reason: String },

    #[error("No language server configured or found on PATH for {0}")]
    ServerUnavailable(String),

    #[error("Language server channel is closed")]
    Closed,

    #[error("RPC error {code}: {message}")]
    Rpc { code: i64, message: String },

    #[error("Operation timed out after {0}ms")]
    Timeout(u64),

    #[error("Invalid server response: {0}")]
    Protocol(String),
}

impl From<LspError> for VsrError {
    fn from(err: LspError) -> Self {
        Self::Lsp(err.to_string())
    }
}

/// Errors produced while parsing or scanning extension manifests.
#[derive(Debug, Error)]
pub enum ExtensionError {
    #[error("I/O error at {path}: {source}")]
    IoPath {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("Invalid extension manifest JSON: {0}")]
    InvalidJson(#[from] serde_json::Error),

    #[error("Extension manifest missing required field '{0}'")]
    MissingField(&'static str),
}

impl From<ExtensionError> for VsrError {
    fn from(err: ExtensionError) -> Self {
        Self::Config(err.to_string())
    }
}

/// Convenience alias for `HashMap<String, Vec<vsr_core::Diagnostic>>`.
pub type DiagnosticsMap = HashMap<String, Vec<vsr_core::Diagnostic>>;
