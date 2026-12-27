//! Error types for `vsr-syntax`.

use thiserror::Error;

/// Result alias for syntax operations.
pub type Result<T> = std::result::Result<T, SyntaxError>;

/// Errors produced by `vsr-syntax`.
#[derive(Debug, Error)]
pub enum SyntaxError {
    /// Failed to configure a Tree-sitter parser with a grammar.
    #[error("failed to load grammar for {language}: {message}")]
    LanguageLoad {
        /// Language display name.
        language: &'static str,
        /// Underlying Tree-sitter error message.
        message: String,
    },

    /// Failed to compile a Tree-sitter highlight query.
    #[error("invalid highlight query for {language}: {message}")]
    QueryCompile {
        /// Language display name.
        language: &'static str,
        /// Underlying query compilation error message.
        message: String,
    },

    /// Parsing failed or was cancelled.
    #[error("failed to parse source for {language}")]
    ParseFailed {
        /// Language display name.
        language: &'static str,
    },
}
