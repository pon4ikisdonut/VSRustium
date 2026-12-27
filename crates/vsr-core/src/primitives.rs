use serde::{Deserialize, Serialize};
use std::fmt;

/// Unique identifier for an open editor document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DocumentId(pub u64);

impl DocumentId {
    /// Creates a new `DocumentId` from a raw numeric value.
    #[must_use]
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    /// Returns the underlying numeric identifier.
    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for DocumentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "doc:{}", self.0)
    }
}

/// Zero-based line and character position in a document.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Position {
    /// Zero-based line index.
    pub line: usize,
    /// Zero-based character (Unicode scalar) offset within the line.
    pub character: usize,
}

impl Position {
    /// Creates a new `Position`.
    #[must_use]
    pub const fn new(line: usize, character: usize) -> Self {
        Self { line, character }
    }

    /// Returns `(0, 0)`.
    #[must_use]
    pub const fn zero() -> Self {
        Self { line: 0, character: 0 }
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line + 1, self.character + 1)
    }
}

/// A half-open range `[start, end)` in a document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

impl Range {
    /// Creates a new `Range` preserving the given endpoints.
    #[must_use]
    pub const fn new(start: Position, end: Position) -> Self {
        Self { start, end }
    }

    /// Creates a normalized `Range` where `start <= end`.
    #[must_use]
    pub fn normalized(a: Position, b: Position) -> Self {
        if a <= b {
            Self { start: a, end: b }
        } else {
            Self { start: b, end: a }
        }
    }

    /// Creates a collapsed zero-width range at `pos`.
    #[must_use]
    pub const fn empty_at(pos: Position) -> Self {
        Self { start: pos, end: pos }
    }

    /// Returns `true` if `start == end`.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// Returns `true` if `pos` lies inside `[start, end)`.
    #[must_use]
    pub fn contains(&self, pos: Position) -> bool {
        let norm = Self::normalized(self.start, self.end);
        pos >= norm.start && pos < norm.end
    }

    /// Returns `true` if `pos` lies inside `[start, end]`.
    #[must_use]
    pub fn contains_inclusive(&self, pos: Position) -> bool {
        let norm = Self::normalized(self.start, self.end);
        pos >= norm.start && pos <= norm.end
    }

    /// Returns `true` if two ranges overlap or share a non-empty span.
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        let a = Self::normalized(self.start, self.end);
        let b = Self::normalized(other.start, other.end);
        a.start < b.end && b.start < a.end
    }
}

/// An editor selection defined by an anchor and a moving head (cursor).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Selection {
    pub anchor: Position,
    pub head: Position,
}

impl Selection {
    /// Creates a new selection from `anchor` to `head`.
    #[must_use]
    pub const fn new(anchor: Position, head: Position) -> Self {
        Self { anchor, head }
    }

    /// Creates a collapsed cursor selection at `pos`.
    #[must_use]
    pub const fn cursor(pos: Position) -> Self {
        Self { anchor: pos, head: pos }
    }

    /// Returns `true` when anchor and head are identical.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// Returns `true` when the head precedes the anchor.
    #[must_use]
    pub fn is_reversed(&self) -> bool {
        self.head < self.anchor
    }

    /// Returns the normalized range spanned by this selection.
    #[must_use]
    pub fn range(&self) -> Range {
        Range::normalized(self.anchor, self.head)
    }

    /// Returns the smaller endpoint.
    #[must_use]
    pub fn start(&self) -> Position {
        self.range().start
    }

    /// Returns the larger endpoint.
    #[must_use]
    pub fn end(&self) -> Position {
        self.range().end
    }
}

/// A text edit replacing `range` with `new_text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextEdit {
    pub range: Range,
    pub new_text: String,
}

impl TextEdit {
    /// Creates a new `TextEdit`.
    #[must_use]
    pub fn new(range: Range, new_text: impl Into<String>) -> Self {
        Self { range, new_text: new_text.into() }
    }

    /// Creates an insertion edit at `pos`.
    #[must_use]
    pub fn insert(pos: Position, text: impl Into<String>) -> Self {
        Self::new(Range::empty_at(pos), text)
    }

    /// Creates a deletion edit covering `range`.
    #[must_use]
    pub fn delete(range: Range) -> Self {
        Self::new(range, String::new())
    }
}

/// Line ending style used in a document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LineEnding {
    #[default]
    #[serde(rename = "\n")]
    Lf,
    #[serde(rename = "\r\n")]
    Crlf,
}

impl LineEnding {
    /// Returns the raw line terminator string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
        }
    }

    /// Returns the status-bar label (`"LF"` or `"CRLF"`).
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::Crlf => "CRLF",
        }
    }
}

impl fmt::Display for LineEnding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}
