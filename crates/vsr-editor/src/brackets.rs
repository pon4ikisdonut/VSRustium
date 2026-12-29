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

    // A forward lookup needs only the kinds (one byte per level). Keep
    // opening offsets only when the target is a closing bracket.
    let (_, forward) = BracketKind::classify(rope.char(candidate))?;
    let mut stack = BracketStack::default();
    let mut offsets = Vec::new();
    let mut target_depth = 0;
    let mut state = ScanState::default();
    let mut iter = rope.chars().enumerate().peekable();
    while let Some((char_idx, ch)) = iter.next() {
        let next = iter.peek().map(|&(_, c)| c);
        if state.step_skip(ch, next) {
            if char_idx == candidate {
                return None;
            }
            if state.consume_extra {
                iter.next();
                state.consume_extra = false;
            }
            continue;
        }
        let Some((kind, open)) = BracketKind::classify(ch) else { continue };
        if open {
            if char_idx == candidate {
                target_depth = stack.len();
            }
            if !forward {
                offsets.push(char_idx);
            }
            stack.push(kind, ());
        } else {
            let matched = stack.close(kind);
            if char_idx == candidate || (char_idx > candidate && stack.len() <= target_depth) {
                matched?;
                let open_char = if forward { candidate } else { *offsets.last()? };
                return Some(BracketMatch {
                    kind,
                    open_char,
                    close_char: char_idx,
                    open_pos: buffer.char_to_pos(open_char),
                    close_pos: buffer.char_to_pos(char_idx),
                    depth: stack.len(),
                });
            }
            offsets.truncate(stack.len());
        }
    }
    None
}

/// Use identical pairing rules for both directions and rainbow highlighting.
/// Counts let a stray closer fail in O(1) even after a deep unmatched prefix.
#[derive(Default)]
struct BracketStack<T> {
    entries: Vec<(BracketKind, T)>,
    counts: [usize; 3],
}

impl<T> BracketStack<T> {
    fn len(&self) -> usize {
        self.entries.len()
    }

    fn push(&mut self, kind: BracketKind, data: T) {
        self.entries.push((kind, data));
        self.counts[kind as usize] += 1;
    }

    fn close(&mut self, kind: BracketKind) -> Option<T> {
        if self.counts[kind as usize] == 0 {
            return None;
        }
        // On ([)] discard both crossed openers, preserving outer scopes.
        let mut crossed = false;
        while let Some((open, data)) = self.entries.pop() {
            self.counts[open as usize] -= 1;
            if open == kind {
                return (!crossed).then_some(data);
            }
            crossed = true;
        }
        None
    }
}

/// Smallest strictly larger pair around each normalized selection, including
/// the delimiters. Scan once for all carets. Callers bound the document size.
pub fn enclosing_brackets(
    buffer: &TextBuffer,
    cursors: &[crate::Cursor],
) -> Vec<Option<std::ops::Range<usize>>> {
    let mut pending: std::collections::BTreeMap<_, _> =
        cursors.iter().enumerate().map(|(i, c)| (c.start(), i)).collect();
    let mut pairs = vec![None; cursors.len()];
    let mut stack = BracketStack::default();
    scan_rope_range(
        buffer.rope(),
        0,
        buffer.len_chars(),
        &mut ScanState::default(),
        |at, kind, open| {
            if pending.is_empty() {
                return;
            }
            if open {
                stack.push(kind, at);
                return;
            }
            let Some(left) = stack.close(kind) else { return };
            // Inner pairs close first. A selection extending past this pair
            // also rules out all later starts because cursors don't overlap.
            while let Some((&start, &i)) = pending.range(left..=at + 1).next() {
                let end = cursors[i].end();
                if end > at + 1 || (start == left && end == at + 1) {
                    break;
                }
                // At a shared boundary prefer the opening under the caret.
                if start == at + 1 && matches!(buffer.char_at(start), Some('(' | '[' | '{')) {
                    break;
                }
                pairs[i] = Some(left..at + 1);
                pending.remove(&start);
            }
        },
    );
    pairs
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

    let mut stack = BracketStack::default();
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
            stack.push(kind, out_idx);
        } else if let Some(open_out_idx) = stack.close(kind) {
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
                    depth: stack.len(),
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
    if let Some(first_visible) = stack.entries.iter().position(|(_, oi)| oi.is_some()) {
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
                    stack.push(kind, None);
                } else {
                    if let Some(Some(oi)) = stack.close(kind) {
                        out[oi].unmatched = false;
                    }
                    if stack.len() <= first_visible {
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
    fn enclosing_brackets_skip_trivia_and_already_selected_pairs_for_multiple_carets() {
        use crate::Cursor;
        let b = TextBuffer::from_text("{[🌐x] \"()\" /*[]*/\r\n(abc)}");
        let cursors = [2, 4, 8, 14, 21].map(Cursor::collapsed);
        assert_eq!(
            enclosing_brackets(&b, &cursors),
            [Some(1..5), Some(1..5), Some(0..25), Some(0..25), Some(19..24)]
        );
        assert_eq!(enclosing_brackets(&b, &[Cursor::selection(5, 1)]), [Some(0..25)]);
        assert_eq!(enclosing_brackets(&b, &[Cursor::selection(0, 25)]), [None]);
        let crossed = TextBuffer::from_text("([)]");
        assert_eq!(enclosing_brackets(&crossed, &[Cursor::collapsed(2)]), [None]);
        let adjacent = TextBuffer::from_text("()[]");
        assert_eq!(
            enclosing_brackets(&adjacent, &[Cursor::collapsed(2), Cursor::collapsed(4)]),
            [Some(2..4), Some(2..4)]
        );
    }

    #[test]
    fn crossed_pairs_are_unmatched_in_both_directions_and_across_viewports() {
        let text = "{([🌐\r\n)]()}\r\n[()]";
        let buf = TextBuffer::from_text(text);
        for i in [1, 2, 6, 7] {
            assert_eq!(find_matching_bracket(&buf, i), None);
        }
        for (start, end, depth) in [(0, 10, 0), (8, 9, 1), (13, 16, 0), (14, 15, 1)] {
            let pair = find_matching_bracket(&buf, start).expect("valid pair");
            assert_eq!((pair.open_char, pair.close_char, pair.depth), (start, end, depth));
            assert_eq!(find_matching_bracket(&buf, end), Some(pair));
        }
        let spans = colorize_brackets_in_lines(&buf, 0, 3);
        let unmatched: Vec<_> = spans.iter().filter(|s| s.unmatched).map(|s| s.char_idx).collect();
        assert_eq!(unmatched, [1, 2, 6, 7]);
        let sliced: Vec<_> =
            (0..3).flat_map(|line| colorize_brackets_in_lines(&buf, line, line + 1)).collect();
        assert_eq!(sliced, spans);
    }

    #[test]
    fn stray_closers_do_not_discard_real_pairs_in_a_deep_prefix() {
        let n = 8192;
        let text = format!("{}{}{}", "(".repeat(n), "]".repeat(n), ")".repeat(n));
        let buf = TextBuffer::from_text(&text);
        let pair = find_matching_bracket(&buf, 0).expect("outer pair");
        assert_eq!(pair.close_char, 3 * n - 1);
        assert_eq!(find_matching_bracket(&buf, 3 * n), Some(pair));
        assert_eq!(find_matching_bracket(&buf, n), None);
    }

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
