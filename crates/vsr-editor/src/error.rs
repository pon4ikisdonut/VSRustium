//! Error types for `vsr-editor`.

use thiserror::Error;

/// Result alias for editor operations.
pub type Result<T> = std::result::Result<T, EditorError>;

/// Errors produced by `vsr-editor`.
#[derive(Debug, Error)]
pub enum EditorError {
    /// A byte sequence was not valid UTF-8.
    #[error("invalid UTF-8 at byte offset {offset}: {message}")]
    InvalidUtf8 {
        /// Byte offset relative to the start of the decoded stream.
        offset: usize,
        /// Human-readable description of the malformed sequence.
        message: String,
    },

    /// The UTF-8 stream ended with an incomplete multi-byte character.
    #[error("incomplete UTF-8 sequence at EOF (offset {offset}, {pending_bytes} trailing bytes)")]
    IncompleteUtf8AtEof {
        /// Byte offset where the incomplete sequence starts.
        offset: usize,
        /// Number of unfinished trailing bytes.
        pending_bytes: usize,
    },

    /// A find/replace regex pattern failed to compile.
    #[error("invalid regular expression: {0}")]
    InvalidRegex(#[from] regex::Error),

    /// Building the entire replacement would exceed the editor's undo or expansion limits.
    #[error("Replacement too large ({0}). No changes made.")]
    ReplacementLimit(&'static str),

    /// A requested line or character offset was out of range.
    #[error("position out of bounds: {0}")]
    OutOfBounds(String),

    /// Applying a line operation would exceed the editor budget or merge line breaks.
    #[error("{0}")]
    LineAction(&'static str),

    /// An undo or redo operation could not proceed.
    #[error("history error: {0}")]
    History(String),
}
