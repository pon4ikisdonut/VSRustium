//! Tree-sitter incremental syntax highlighting engine with normalized semantic
//! tokens and fast lexical fallback for VSRustium.

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used)]

pub mod error;
pub mod highlighter;
pub mod lexer;
pub mod queries;
pub mod resolver;
pub mod token;

pub use error::{Result, SyntaxError};
pub use highlighter::{SyntaxEdit, SyntaxHighlighter};
pub use lexer::lex_highlight_range;
pub use queries::{compile_grammar, grammar_spec, CompiledGrammar};
pub use resolver::{resolve_captures, RawCapture};
pub use token::{ceil_char_boundary, floor_char_boundary, HighlightKind, HighlightSpan};
