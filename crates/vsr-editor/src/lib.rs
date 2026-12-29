//! Rope-backed editor buffer, undo/redo history, multi-cursor model,
//! incremental UTF-8 decoder, bracket matching, find/replace, and folding.

#![forbid(unsafe_code)]
#![warn(clippy::unwrap_used)]

pub mod brackets;
pub mod buffer;
pub mod cursor;
pub mod document;
pub mod error;
pub mod find;
pub mod folding;
pub mod history;
pub mod utf8_decoder;

pub use brackets::{
    colorize_brackets_in_lines, find_matching_bracket, BracketColorSpan, BracketKind, BracketMatch,
};
pub use buffer::{detect_line_ending, normalize_line_endings, LineEnding, TextBuffer};
pub use cursor::{
    auto_close_pair, comment_prefix_for_language, is_word_char, next_word_boundary,
    normalize_cursors, prev_word_boundary, word_range_at, CaseTransform, Cursor,
};
pub use document::{CursorBoundary, EditorDocument, EncodingInfo, GitDiffMarker, ScrollState};
pub use error::{EditorError, Result};
pub use find::{FindEngine, FindIndex, FindMatch, FindOptions};
pub use folding::{compute_folding_ranges, FoldKind, FoldRange};
pub use history::{EditGroup, EditOp, JournalEntry, PendingSyntaxEdit, Transaction, UndoHistory};
pub use utf8_decoder::{
    decode_utf8_lossy, decode_utf8_strict, has_utf8_bom, BomPolicy, DecodeChunkResult,
    DecodeFinishResult, IncrementalUtf8Decoder, MalformedPolicy, UTF8_BOM,
};
