//! Rope-streaming bracket pair matching and rainbow bracket depth computation.
//!
//! Scans directly over `ropey::Rope` iterators without materializing the entire
//! document into a contiguous `String`, keeping memory flat even on huge files.

use ropey::Rope;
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
    /// True if no matching partner exists within the scan window.
    pub unmatched: bool,
}

/// Maximum bytes scanned ahead of `end_line` when marking open brackets unmatched.
const MAX_LOOKAHEAD_CHARS: usize = 512 * 1024;

/// Finds the matching bracket pair at or immediately before `cursor_char`.
///
/// Streams directly over the rope (zero full-buffer `String` allocation),
/// respects nested delimiters, and ignores brackets inside quoted strings and
/// `//` or `/* */` comments.
pub fn find_matching_bracket(buffer: &TextBuffer, cursor_char: usize) -> Option<BracketMatch> {
    let rope = buffer.rope();
    let len = rope.len_chars();
    if len == 0 {
        return None;
    }

    // Decide whether the target bracket sits at `cursor_char` or `cursor_char - 1`.
    let candidate = if cursor_char < len && BracketKind::classify(rope.char(cursor_char)).is_some()
    {
        Some(cursor_char)
    } else {
        cursor_char
            .checked_sub(1)
            .filter(|&prev| prev < len && BracketKind::classify(rope.char(prev)).is_some())
    }?;

    // Stream through `0..=candidate` once to ensure `candidate` is not inside
    // a comment or string literal and to capture the open-bracket stack up to it.
    struct TargetBracket {
        kind: BracketKind,
        is_open: bool,
        depth: usize,
        matched_open: Option<(usize, usize)>,
    }

    let mut stack: Vec<(usize, BracketKind, usize)> = Vec::new(); // (char_idx, kind, depth)
    let mut state = ScanState::default();
    let mut iter = rope.chars().enumerate().peekable();
    let mut target_info: Option<TargetBracket> = None;

    while let Some((char_idx, ch)) = iter.next() {
        let next = iter.peek().map(|&(_, c)| c);
        if state.step_skip(ch, next) {
            if state.consume_extra {
                iter.next();
                state.consume_extra = false;
            }
            if char_idx == candidate {
                return None; // inside comment or string literal
            }
            continue;
        }

        if let Some((kind, is_open)) = BracketKind::classify(ch) {
            if is_open {
                let depth = stack.len();
                if char_idx == candidate {
                    target_info =
                        Some(TargetBracket { kind, is_open: true, depth, matched_open: None });
                    break;
                }
                stack.push((char_idx, kind, depth));
            } else {
                let found_pos = stack.iter().rposition(|&(_, k, _)| k == kind);
                let matched = found_pos.map(|s_idx| {
                    let (open_idx, _, open_depth) = stack.remove(s_idx);
                    stack.truncate(s_idx);
                    (open_idx, open_depth)
                });
                if char_idx == candidate {
                    let (open_idx, open_depth) = matched?;
                    target_info = Some(TargetBracket {
                        kind,
                        is_open: false,
                        depth: open_depth,
                        matched_open: Some((open_idx, open_depth)),
                    });
                    break;
                }
            }
        } else if char_idx == candidate {
            return None;
        }
    }

    let TargetBracket { kind, is_open, depth, matched_open } = target_info?;
    if !is_open {
        let (open_char, open_depth) = matched_open?;
        return Some(BracketMatch {
            kind,
            open_char,
            close_char: candidate,
            open_pos: buffer.char_to_pos(open_char),
            close_pos: buffer.char_to_pos(candidate),
            depth: open_depth,
        });
    }

    // Opening bracket: continue streaming forward using the existing iterator
    // state to find its matching closing bracket without re-scanning the prefix.
    let mut nesting = 1usize;
    while let Some((char_idx, ch)) = iter.next() {
        let next = iter.peek().map(|&(_, c)| c);
        if state.step_skip(ch, next) {
            if state.consume_extra {
                iter.next();
                state.consume_extra = false;
            }
            continue;
        }
        if let Some((k, open)) = BracketKind::classify(ch) {
            if k == kind {
                if open {
                    nesting += 1;
                } else {
                    nesting -= 1;
                    if nesting == 0 {
                        return Some(BracketMatch {
                            kind,
                            open_char: candidate,
                            close_char: char_idx,
                            open_pos: buffer.char_to_pos(candidate),
                            close_pos: buffer.char_to_pos(char_idx),
                            depth,
                        });
                    }
                }
            }
        }
    }

    None
}

/// Computes rainbow bracket depths for all brackets visible in `start_line..end_line`.
///
/// Streams directly over the rope through `end_line` (plus a bounded lookahead
/// solely to flag unmatched opening brackets) without allocating `buffer.text()`.
pub fn colorize_brackets_in_lines(
    buffer: &TextBuffer,
    start_line: usize,
    end_line: usize,
) -> Vec<BracketColorSpan> {
    if start_line >= end_line || buffer.is_empty() {
        return Vec::new();
    }
    let rope = buffer.rope();
    let clamped_end_line = end_line.min(rope.len_lines());
    let start_char = buffer.line_to_char(start_line);
    let end_char = if clamped_end_line >= rope.len_lines() {
        rope.len_chars()
    } else {
        buffer.line_to_char(clamped_end_line)
    };

    let mut stack: Vec<(usize, BracketKind, usize, Option<usize>)> = Vec::new();
    // (char_idx, kind, depth, optional index into `out`)
    let mut out: Vec<BracketColorSpan> = Vec::new();
    let mut state = ScanState::default();

    let resume_at = scan_rope_range(rope, 0, end_char, &mut state, |char_idx, kind, is_open| {
        let visible = char_idx >= start_char;
        if is_open {
            let depth = stack.len();
            let out_idx = if visible {
                let pos = buffer.char_to_pos(char_idx);
                let idx = out.len();
                out.push(BracketColorSpan {
                    char_idx,
                    line: pos.line,
                    character: pos.character,
                    kind,
                    depth,
                    unmatched: true, // cleared when matching close is encountered
                });
                Some(idx)
            } else {
                None
            };
            stack.push((char_idx, kind, depth, out_idx));
        } else if let Some(s_idx) = stack.iter().rposition(|&(_, k, _, _)| k == kind) {
            let (_, _, open_depth, open_out_idx) = stack.remove(s_idx);
            stack.truncate(s_idx);
            if let Some(oi) = open_out_idx {
                out[oi].unmatched = false;
            }
            if visible {
                let pos = buffer.char_to_pos(char_idx);
                out.push(BracketColorSpan {
                    char_idx,
                    line: pos.line,
                    character: pos.character,
                    kind,
                    depth: open_depth,
                    unmatched: false,
                });
            }
        } else if visible {
            let pos = buffer.char_to_pos(char_idx);
            out.push(BracketColorSpan {
                char_idx,
                line: pos.line,
                character: pos.character,
                kind,
                depth: 0,
                unmatched: true,
            });
        }
    });

    // Check whether any visible opening brackets left on the stack close shortly
    // after the viewport (bounded lookahead so 100k-line files stay instant).
    let has_visible_open = stack.iter().any(|&(_, _, _, oi)| oi.is_some());
    if has_visible_open && resume_at < rope.len_chars() {
        let lookahead_end = end_char.saturating_add(MAX_LOOKAHEAD_CHARS).min(rope.len_chars());
        let mut iter = rope.chars_at(resume_at).peekable();
        let mut offset = 0usize;
        while resume_at + offset < lookahead_end {
            let Some(ch) = iter.next() else {
                break;
            };
            let next = iter.peek().copied();
            if state.step_skip(ch, next) {
                if state.consume_extra {
                    iter.next();
                    offset += 1;
                    state.consume_extra = false;
                }
                offset += 1;
                continue;
            }
            if let Some((kind, is_open)) = BracketKind::classify(ch) {
                if is_open {
                    let depth = stack.len();
                    stack.push((resume_at + offset, kind, depth, None));
                } else if let Some(s_idx) = stack.iter().rposition(|&(_, k, _, _)| k == kind) {
                    let (_, _, _, open_out_idx) = stack.remove(s_idx);
                    stack.truncate(s_idx);
                    if let Some(oi) = open_out_idx {
                        out[oi].unmatched = false;
                    }
                    if !stack.iter().any(|&(_, _, _, oi)| oi.is_some()) {
                        break;
                    }
                }
            }
            offset += 1;
        }
    }

    out
}

fn scan_rope_range(
    rope: &Rope,
    from_char: usize,
    to_char: usize,
    state: &mut ScanState,
    mut on_bracket: impl FnMut(usize, BracketKind, bool),
) -> usize {
    let mut iter = rope.chars_at(from_char).peekable();
    let mut char_idx = from_char;
    while char_idx < to_char {
        let Some(ch) = iter.next() else {
            break;
        };
        let next = iter.peek().copied();
        if state.step_skip(ch, next) {
            if state.consume_extra {
                iter.next();
                char_idx += 1;
                state.consume_extra = false;
            }
            char_idx += 1;
            continue;
        }
        if let Some((kind, is_open)) = BracketKind::classify(ch) {
            on_bracket(char_idx, kind, is_open);
        }
        char_idx += 1;
    }
    char_idx
}

#[derive(Debug, Default)]
struct ScanState {
    in_line_comment: bool,
    in_block_comment: bool,
    in_string: Option<char>,
    escaped: bool,
    consume_extra: bool,
}

impl ScanState {
    /// Returns `true` if `ch` belongs to a comment or string literal (and should
    /// be skipped during bracket matching).
    fn step_skip(&mut self, ch: char, next: Option<char>) -> bool {
        if self.in_line_comment {
            if ch == '\n' {
                self.in_line_comment = false;
            }
            return true;
        }
        if self.in_block_comment {
            if ch == '*' && next == Some('/') {
                self.in_block_comment = false;
                self.consume_extra = true;
            }
            return true;
        }
        if let Some(quote) = self.in_string {
            if self.escaped {
                self.escaped = false;
            } else if ch == '\\' {
                self.escaped = true;
            } else if ch == quote {
                self.in_string = None;
            }
            return true;
        }
        if ch == '/' {
            if next == Some('/') {
                self.in_line_comment = true;
                self.consume_extra = true;
                return true;
            }
            if next == Some('*') {
                self.in_block_comment = true;
                self.consume_extra = true;
                return true;
            }
        }
        if ch == '"' || ch == '\'' || ch == '`' {
            self.in_string = Some(ch);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resuming_after_a_split_comment_delimiter_does_not_rescan_its_second_char() {
        let rope = Rope::from_str("(/*/ ) */ )");
        let mut state = ScanState::default();
        let next = scan_rope_range(&rope, 0, 2, &mut state, |_, _, _| {});
        assert_eq!(next, 3);
        let mut closings = Vec::new();
        scan_rope_range(&rope, next, rope.len_chars(), &mut state, |index, _, is_open| {
            if !is_open {
                closings.push(index);
            }
        });
        assert_eq!(closings, [10]);
    }
}
