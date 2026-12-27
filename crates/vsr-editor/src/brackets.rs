//! Bracket pair matching and rainbow bracket depth computation.

use serde::{Deserialize, Serialize};
use vsr_core::Position;

use crate::buffer::TextBuffer;

/// Bracket family supported by pair matching and rainbow colorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BracketKind {
    /// Parentheses `()`.
    Paren,
    /// Square brackets `[]`.
    Square,
    /// Curly braces `{}`.
    Curly,
}

impl BracketKind {
    /// Classifies `ch` as `(kind, is_open)` if it is a supported bracket.
    pub fn classify(ch: char) -> Option<(Self, bool)> {
        match ch {
            '(' => Some((Self::Paren, true)),
            ')' => Some((Self::Paren, false)),
            '[' => Some((Self::Square, true)),
            ']' => Some((Self::Square, false)),
            '{' => Some((Self::Curly, true)),
            '}' => Some((Self::Curly, false)),
            _ => None,
        }
    }
}

/// Matched opening and closing bracket pair with nesting depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BracketMatch {
    /// Bracket family.
    pub kind: BracketKind,
    /// Char index of the opening bracket.
    pub open_char: usize,
    /// Char index of the closing bracket.
    pub close_char: usize,
    /// Line/column position of the opening bracket.
    pub open_pos: Position,
    /// Line/column position of the closing bracket.
    pub close_pos: Position,
    /// Zero-based nesting depth for rainbow bracket pair colorization.
    pub depth: usize,
}

/// Bracket occurrence within a line/range annotated with rainbow depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BracketColorSpan {
    /// Char index in the buffer.
    pub char_idx: usize,
    /// Line index in the buffer.
    pub line: usize,
    /// Character column within `line`.
    pub character: usize,
    /// Bracket family.
    pub kind: BracketKind,
    /// Nesting depth (0-based).
    pub depth: usize,
    /// True if no matching partner exists in the document.
    pub unmatched: bool,
}

/// Finds the matching bracket pair at or immediately before `cursor_char`.
///
/// Respects nested delimiters and ignores brackets inside quoted string literals
/// and `//` or `/* */` comments.
pub fn find_matching_bracket(buffer: &TextBuffer, cursor_char: usize) -> Option<BracketMatch> {
    let text = buffer.text();
    let tokens = scan_brackets(&text);
    if tokens.is_empty() {
        return None;
    }

    // Prefer a bracket directly at `cursor_char`, falling back to `cursor_char - 1`.
    let target = tokens.iter().find(|t| t.char_idx == cursor_char).or_else(|| {
        cursor_char.checked_sub(1).and_then(|prev| tokens.iter().find(|t| t.char_idx == prev))
    })?;

    let partner = target.match_idx?;
    let (open_tok, close_tok) =
        if target.is_open { (*target, tokens[partner]) } else { (tokens[partner], *target) };

    Some(BracketMatch {
        kind: open_tok.kind,
        open_char: open_tok.char_idx,
        close_char: close_tok.char_idx,
        open_pos: buffer.char_to_pos(open_tok.char_idx),
        close_pos: buffer.char_to_pos(close_tok.char_idx),
        depth: open_tok.depth,
    })
}

/// Computes rainbow bracket depths for all brackets visible in `start_line..end_line`.
///
/// Uses full-document scanning bounded by `max_scan_bytes` (default 2 MiB) so
/// viewport rendering stays fast even on huge files.
pub fn colorize_brackets_in_lines(
    buffer: &TextBuffer,
    start_line: usize,
    end_line: usize,
) -> Vec<BracketColorSpan> {
    const MAX_SCAN_BYTES: usize = 2 * 1024 * 1024;
    if buffer.len_bytes() > MAX_SCAN_BYTES {
        return Vec::new();
    }
    let text = buffer.text();
    let tokens = scan_brackets(&text);
    let mut out = Vec::new();
    for tok in tokens {
        let pos = buffer.char_to_pos(tok.char_idx);
        if pos.line >= start_line && pos.line < end_line {
            out.push(BracketColorSpan {
                char_idx: tok.char_idx,
                line: pos.line,
                character: pos.character,
                kind: tok.kind,
                depth: tok.depth,
                unmatched: tok.match_idx.is_none(),
            });
        }
    }
    out
}

#[derive(Debug, Clone, Copy)]
struct BracketToken {
    char_idx: usize,
    kind: BracketKind,
    is_open: bool,
    depth: usize,
    match_idx: Option<usize>,
}

fn scan_brackets(text: &str) -> Vec<BracketToken> {
    let mut tokens: Vec<BracketToken> = Vec::new();
    let mut stack: Vec<usize> = Vec::new(); // indices into `tokens`
    let mut chars = text.chars().enumerate().peekable();

    let mut in_line_comment = false;
    let mut in_block_comment = false;
    let mut in_string: Option<char> = None;
    let mut escaped = false;

    while let Some((char_idx, ch)) = chars.next() {
        if in_line_comment {
            if ch == '\n' {
                in_line_comment = false;
            }
            continue;
        }
        if in_block_comment {
            if ch == '*' && chars.peek().is_some_and(|&(_, next)| next == '/') {
                chars.next();
                in_block_comment = false;
            }
            continue;
        }
        if let Some(quote) = in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == quote {
                in_string = None;
            }
            continue;
        }

        // Start of comment or string literal.
        if ch == '/' {
            if let Some(&(_, '/')) = chars.peek() {
                chars.next();
                in_line_comment = true;
                continue;
            }
            if let Some(&(_, '*')) = chars.peek() {
                chars.next();
                in_block_comment = true;
                continue;
            }
        }
        if ch == '"' || ch == '\'' || ch == '`' {
            in_string = Some(ch);
            continue;
        }

        if let Some((kind, is_open)) = BracketKind::classify(ch) {
            if is_open {
                let depth = stack.len();
                let tok_idx = tokens.len();
                tokens.push(BracketToken { char_idx, kind, is_open: true, depth, match_idx: None });
                stack.push(tok_idx);
            } else {
                // Find the most recent matching open bracket on the stack.
                let mut found_pos = None;
                for s_idx in (0..stack.len()).rev() {
                    if tokens[stack[s_idx]].kind == kind {
                        found_pos = Some(s_idx);
                        break;
                    }
                }
                if let Some(s_idx) = found_pos {
                    let open_idx = stack.remove(s_idx);
                    // Drop any unclosed inner brackets between s_idx and top so
                    // malformed code doesn't corrupt outer pairing depths.
                    stack.truncate(s_idx);
                    let close_idx = tokens.len();
                    let depth = tokens[open_idx].depth;
                    tokens[open_idx].match_idx = Some(close_idx);
                    tokens.push(BracketToken {
                        char_idx,
                        kind,
                        is_open: false,
                        depth,
                        match_idx: Some(open_idx),
                    });
                } else {
                    tokens.push(BracketToken {
                        char_idx,
                        kind,
                        is_open: false,
                        depth: 0,
                        match_idx: None,
                    });
                }
            }
        }
    }

    tokens
}
