//! Normalized semantic highlight token kinds and byte-aligned spans.

use serde::{Deserialize, Serialize};

/// Normalized syntax token classification mapped directly to `vsr-config::ColorTheme`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum HighlightKind {
    Keyword,
    ControlKeyword,
    Type,
    Function,
    Method,
    Variable,
    Parameter,
    Property,
    Field,
    Constant,
    Number,
    String,
    Escape,
    Comment,
    Operator,
    Punctuation,
    Attribute,
    Macro,
    Lifetime,
    Namespace,
    Tag,
    Regex,
    Embedded,
    #[default]
    Plain,
}

impl HighlightKind {
    /// Maps a Tree-sitter highlight capture name (e.g. `"function.method"`,
    /// `"keyword.control.return"`, `"string.escape"`) into a normalized [`HighlightKind`].
    pub fn from_capture_name(name: &str) -> Self {
        let base = name.split('.').next().unwrap_or(name);
        match name {
            "keyword.control"
            | "keyword.return"
            | "keyword.conditional"
            | "keyword.repeat"
            | "keyword.exception"
            | "keyword.import"
            | "keyword.control.import"
            | "keyword.control.return"
            | "keyword.control.flow" => return Self::ControlKeyword,
            "string.escape" | "escape" | "constant.character.escape" => return Self::Escape,
            "string.regexp" | "string.regex" => return Self::Regex,
            "string.special.symbol" | "string.special.key" => return Self::Property,
            "function.method" | "function.method.call" => return Self::Method,
            "function.macro" | "macro" => return Self::Macro,
            "variable.parameter" | "parameter" => return Self::Parameter,
            "variable.member" | "variable.other.member" => return Self::Field,
            "variable.builtin" | "variable.special" => return Self::Keyword,
            "constant.builtin" | "boolean" => return Self::Constant,
            "constant.numeric" => return Self::Number,
            "attribute" | "attribute.builtin" | "decorator" => return Self::Attribute,
            "label" if name == "label" => {}
            "punctuation.special" => return Self::Operator,
            "punctuation.bracket" | "punctuation.delimiter" => return Self::Punctuation,
            "module" | "namespace" => return Self::Namespace,
            "markup.heading" => return Self::ControlKeyword,
            "markup.raw" | "markup.inline" => return Self::String,
            "markup.link" => return Self::Namespace,
            "markup.strong" | "markup.italic" => return Self::Keyword,
            "tag.error" => return Self::Tag,
            "embedded" => return Self::Embedded,
            _ => {}
        }

        match base {
            "keyword" | "storage" | "repeat" | "conditional" | "include" | "exception" => {
                if matches!(base, "repeat" | "conditional" | "include" | "exception") {
                    Self::ControlKeyword
                } else {
                    Self::Keyword
                }
            }
            "type" | "constructor" => Self::Type,
            "function" | "method" => {
                if base == "method" {
                    Self::Method
                } else {
                    Self::Function
                }
            }
            "variable" => Self::Variable,
            "parameter" => Self::Parameter,
            "property" => Self::Property,
            "field" => Self::Field,
            "constant" => Self::Constant,
            "number" | "float" => Self::Number,
            "string" | "character" => Self::String,
            "escape" => Self::Escape,
            "comment" => Self::Comment,
            "operator" => Self::Operator,
            "punctuation" => Self::Punctuation,
            "attribute" | "annotation" | "preproc" => Self::Attribute,
            "macro" => Self::Macro,
            "lifetime" | "label" => Self::Lifetime,
            "namespace" | "module" => Self::Namespace,
            "tag" => Self::Tag,
            "regex" | "regexp" => Self::Regex,
            "embedded" => Self::Embedded,
            _ => Self::Plain,
        }
    }

    /// Precedence rank used when resolving nested/overlapping captures.
    /// Higher values win when captures overlap.
    pub fn precedence(self) -> u8 {
        match self {
            Self::Plain => 0,
            Self::Embedded => 1,
            Self::Variable => 2,
            Self::Punctuation => 3,
            Self::Operator => 4,
            Self::Namespace => 5,
            Self::Tag => 5,
            Self::Parameter => 6,
            Self::Field => 6,
            Self::Property => 6,
            Self::Type => 7,
            Self::Function => 8,
            Self::Method => 8,
            Self::Constant => 9,
            Self::Number => 9,
            Self::Attribute => 10,
            Self::Macro => 10,
            Self::Keyword => 11,
            Self::ControlKeyword => 12,
            Self::Lifetime => 12,
            Self::Regex => 13,
            Self::String => 14,
            Self::Comment => 15,
            Self::Escape => 16,
        }
    }
}

/// A non-overlapping UTF-8 byte-aligned syntax span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HighlightSpan {
    /// Start byte offset (guaranteed to lie on a UTF-8 char boundary).
    pub byte_start: usize,
    /// Exclusive end byte offset (guaranteed to lie on a UTF-8 char boundary).
    pub byte_end: usize,
    /// Resolved semantic highlight kind.
    pub kind: HighlightKind,
}

impl HighlightSpan {
    /// Creates a new span.
    pub const fn new(byte_start: usize, byte_end: usize, kind: HighlightKind) -> Self {
        Self { byte_start, byte_end, kind }
    }
}

/// Clamps a byte offset to `0..=text.len()`, snapping backward to a valid UTF-8 boundary.
pub fn floor_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut i = byte_idx.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Clamps a byte offset to `0..=text.len()`, snapping forward to a valid UTF-8 boundary.
pub fn ceil_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut i = byte_idx.min(text.len());
    while i < text.len() && !text.is_char_boundary(i) {
        i += 1;
    }
    i
}
