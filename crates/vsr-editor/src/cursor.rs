//! Multi-cursor selection model, word navigation, and smart editing operations.

use serde::{Deserialize, Serialize};
use vsr_core::{LanguageId, Position, Selection};

use crate::buffer::TextBuffer;
use crate::history::EditOp;

/// A single cursor or selection anchored at Unicode scalar value (`char`) indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Cursor {
    /// Fixed end of the selection (where drag or shift-movement started).
    pub anchor: usize,
    /// Moving caret end of the selection.
    pub head: usize,
    /// Preserved visual column for vertical arrow navigation.
    pub preferred_col: Option<usize>,
}

impl Cursor {
    /// Creates a collapsed caret at `pos` (char index).
    pub fn collapsed(pos: usize) -> Self {
        Self { anchor: pos, head: pos, preferred_col: None }
    }

    /// Creates a selection from `anchor` to `head` (char indices).
    pub fn selection(anchor: usize, head: usize) -> Self {
        Self { anchor, head, preferred_col: None }
    }

    /// Inclusive start char index of the selection.
    pub fn start(&self) -> usize {
        self.anchor.min(self.head)
    }

    /// Exclusive end char index of the selection.
    pub fn end(&self) -> usize {
        self.anchor.max(self.head)
    }

    /// Returns `true` if no text is selected.
    pub fn is_collapsed(&self) -> bool {
        self.anchor == self.head
    }

    /// Returns `true` if the cursor selects backward (`head < anchor`).
    pub fn is_reversed(&self) -> bool {
        self.head < self.anchor
    }

    /// Returns the selection length in characters.
    pub fn len_chars(&self) -> usize {
        self.end() - self.start()
    }

    /// Returns `(start, end)` char indices.
    pub fn range(&self) -> (usize, usize) {
        (self.start(), self.end())
    }

    /// Extracts the selected text from `buffer`.
    pub fn selected_text(&self, buffer: &TextBuffer) -> String {
        if self.is_collapsed() {
            String::new()
        } else {
            buffer.slice_chars(self.start(), self.end())
        }
    }

    /// Clamps anchor and head to `0..=buffer.len_chars()`.
    pub fn clamp(&mut self, buffer: &TextBuffer) {
        self.anchor = buffer.clamp_char(self.anchor);
        self.head = buffer.clamp_char(self.head);
    }

    /// Converts this cursor into a line/character [`vsr_core::Selection`].
    pub fn to_core_selection(&self, buffer: &TextBuffer) -> Selection {
        Selection { anchor: buffer.char_to_pos(self.anchor), head: buffer.char_to_pos(self.head) }
    }

    /// Converts a line/character [`vsr_core::Selection`] into a [`Cursor`].
    pub fn from_core_selection(buffer: &TextBuffer, sel: Selection) -> Self {
        Self {
            anchor: buffer.pos_to_char(sel.anchor),
            head: buffer.pos_to_char(sel.head),
            preferred_col: None,
        }
    }

    /// Returns the caret's `(line, character)` position.
    pub fn head_position(&self, buffer: &TextBuffer) -> Position {
        buffer.char_to_pos(self.head)
    }

    /// Returns `true` if `self` and `other` overlap or share a collapsed caret position.
    pub fn overlaps(&self, other: &Self) -> bool {
        let (a_start, a_end) = self.range();
        let (b_start, b_end) = other.range();
        if a_start == b_start && a_end == b_end {
            return true;
        }
        if self.is_collapsed() {
            return a_start >= b_start && a_start <= b_end;
        }
        if other.is_collapsed() {
            return b_start >= a_start && b_start <= a_end;
        }
        a_start < b_end && b_start < a_end
    }
}

/// Sorts cursors by `(start, end)` and merges overlapping or duplicate selections.
///
/// Guarantees at least one cursor remains if `cursors` is initially non-empty.
pub fn normalize_cursors(cursors: &mut Vec<Cursor>, buffer: &TextBuffer) {
    if cursors.is_empty() {
        cursors.push(Cursor::collapsed(0));
        return;
    }
    for c in cursors.iter_mut() {
        c.clamp(buffer);
    }
    cursors.sort_by_key(|c| (c.start(), c.end()));

    let mut merged: Vec<Cursor> = Vec::with_capacity(cursors.len());
    for cursor in cursors.drain(..) {
        if let Some(last) = merged.last_mut() {
            let overlaps = if last.is_collapsed() && cursor.is_collapsed() {
                last.head == cursor.head
            } else {
                last.overlaps(&cursor)
            };
            if overlaps {
                let start = last.start().min(cursor.start());
                let end = last.end().max(cursor.end());
                let reversed = cursor.is_reversed();
                *last = if reversed {
                    Cursor { anchor: end, head: start, preferred_col: cursor.preferred_col }
                } else {
                    Cursor {
                        anchor: start,
                        head: end,
                        preferred_col: cursor.preferred_col.or(last.preferred_col),
                    }
                };
                continue;
            }
        }
        merged.push(cursor);
    }
    *cursors = merged;
}

/// Returns `true` if `ch` is treated as part of an identifier/word.
pub fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Returns the `(start_char, end_char)` range of the word or token at `char_idx`.
pub fn word_range_at(buffer: &TextBuffer, char_idx: usize) -> (usize, usize) {
    let len = buffer.len_chars();
    if len == 0 {
        return (0, 0);
    }
    let idx = char_idx.min(len);

    // Pick a reference character at or immediately before the cursor.
    let probe = if let Some(ch) = buffer.char_at(idx) {
        if is_word_char(ch) {
            Some((idx, true))
        } else if idx > 0 {
            buffer
                .char_at(idx - 1)
                .filter(|c| is_word_char(*c))
                .map(|_| (idx - 1, true))
                .or(Some((idx, false)))
        } else {
            Some((idx, false))
        }
    } else if idx > 0 {
        buffer.char_at(idx - 1).map(|c| (idx - 1, is_word_char(c)))
    } else {
        None
    };

    let Some((anchor, want_word)) = probe else {
        return (idx, idx);
    };

    let classify = |c: char| -> u8 {
        if is_word_char(c) {
            0
        } else if c.is_whitespace() && c != '\n' && c != '\r' {
            1
        } else {
            2
        }
    };
    let Some(anchor_ch) = buffer.char_at(anchor) else {
        return (idx, idx);
    };
    if anchor_ch == '\n' || anchor_ch == '\r' {
        return (anchor, anchor);
    }
    let target_class = if want_word { 0 } else { classify(anchor_ch) };

    let mut start = anchor;
    while start > 0 {
        if let Some(prev) = buffer.char_at(start - 1) {
            if prev == '\n' || prev == '\r' || classify(prev) != target_class {
                break;
            }
            start -= 1;
        } else {
            break;
        }
    }

    let mut end = anchor + 1;
    while end < len {
        if let Some(next) = buffer.char_at(end) {
            if next == '\n' || next == '\r' || classify(next) != target_class {
                break;
            }
            end += 1;
        } else {
            break;
        }
    }

    (start, end)
}

/// Finds the previous word boundary strictly before `char_idx` (or `0`).
pub fn prev_word_boundary(buffer: &TextBuffer, char_idx: usize) -> usize {
    let mut i = buffer.clamp_char(char_idx);
    if i == 0 {
        return 0;
    }
    // Skip horizontal whitespace first.
    while i > 0 {
        match buffer.char_at(i - 1) {
            Some(' ' | '\t') => i -= 1,
            _ => break,
        }
    }
    if i == 0 {
        return 0;
    }
    let Some(ch) = buffer.char_at(i - 1) else {
        return i;
    };
    if ch == '\n' || ch == '\r' {
        i -= 1;
        if ch == '\n' && i > 0 && buffer.char_at(i - 1) == Some('\r') {
            i -= 1;
        }
        return i;
    }
    let want_word = is_word_char(ch);
    while i > 0 {
        match buffer.char_at(i - 1) {
            Some(c)
                if c != '\n' && c != '\r' && !c.is_whitespace() && is_word_char(c) == want_word =>
            {
                i -= 1;
            }
            _ => break,
        }
    }
    i
}

/// Finds the next word boundary strictly after `char_idx` (or `len_chars()`).
pub fn next_word_boundary(buffer: &TextBuffer, char_idx: usize) -> usize {
    let len = buffer.len_chars();
    let mut i = buffer.clamp_char(char_idx);
    if i >= len {
        return len;
    }
    let Some(ch) = buffer.char_at(i) else {
        return i;
    };
    if ch == '\r' {
        i += 1;
        if i < len && buffer.char_at(i) == Some('\n') {
            i += 1;
        }
        return i;
    }
    if ch == '\n' {
        return i + 1;
    }
    if !ch.is_whitespace() {
        let want_word = is_word_char(ch);
        while i < len {
            match buffer.char_at(i) {
                Some(c)
                    if c != '\n'
                        && c != '\r'
                        && !c.is_whitespace()
                        && is_word_char(c) == want_word =>
                {
                    i += 1;
                }
                _ => break,
            }
        }
    }
    while i < len {
        match buffer.char_at(i) {
            Some(' ' | '\t') => i += 1,
            _ => break,
        }
    }
    i
}

/// Returns the matching closing delimiter if `open` is an auto-closable pair.
pub fn auto_close_pair(open: char) -> Option<char> {
    match open {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        '\'' => Some('\''),
        '`' => Some('`'),
        _ => None,
    }
}

/// Returns `true` if `ch` is a closing delimiter that typing over can skip.
pub fn is_closing_delim(ch: char) -> bool {
    matches!(ch, ')' | ']' | '}' | '"' | '\'' | '`')
}

/// Returns the default line comment prefix for `language`, if the language supports line comments.
pub fn comment_prefix_for_language(language: LanguageId) -> Option<&'static str> {
    language.line_comment_prefix()
}

/// Returns the leading indentation string of `line_idx` (spaces and tabs only).
pub fn line_leading_indent(buffer: &TextBuffer, line_idx: usize) -> String {
    let content = buffer.line_content(line_idx);
    content.chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

/// Returns the single indent unit string based on `insert_spaces` and `tab_size`.
pub fn indent_unit(insert_spaces: bool, tab_size: usize) -> String {
    if insert_spaces {
        " ".repeat(tab_size.max(1))
    } else {
        "\t".to_string()
    }
}

/// Returns unique sorted `(start_line, end_line)` line intervals covered by `cursors`.
///
/// For non-collapsed selections ending at column 0 on a subsequent line, that
/// trailing empty line is excluded (matching VS Code behavior).
pub fn selected_line_ranges(buffer: &TextBuffer, cursors: &[Cursor]) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for cursor in cursors {
        let start_pos = buffer.char_to_pos(cursor.start());
        let mut end_pos = buffer.char_to_pos(cursor.end());
        if !cursor.is_collapsed() && end_pos.character == 0 && end_pos.line > start_pos.line {
            end_pos.line -= 1;
        }
        ranges.push((start_pos.line, end_pos.line));
    }
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 + 1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }
    merged
}

/// Builds a reverse-ordered batch of line-indentation ops (safe to apply sequentially).
pub fn build_indent_ops(
    buffer: &TextBuffer,
    cursors: &[Cursor],
    insert_spaces: bool,
    tab_size: usize,
) -> (Vec<EditOp>, Vec<Cursor>) {
    let unit = indent_unit(insert_spaces, tab_size);
    let unit_len = unit.chars().count();
    let line_ranges = selected_line_ranges(buffer, cursors);
    let mut ops = Vec::new();
    let mut line_set = Vec::new();

    for (start_line, end_line) in line_ranges {
        for line in start_line..=end_line {
            line_set.push(line);
        }
    }
    line_set.sort_unstable();
    line_set.dedup();

    // Apply edits from bottom line to top line so earlier offsets stay valid.
    for &line in line_set.iter().rev() {
        let start_char = buffer.line_to_char(line);
        ops.push(EditOp::insert(start_char, unit.clone()));
    }

    let shift_pos = |char_idx: usize| -> usize {
        let line = buffer.char_to_line(char_idx);
        let before_or_at = line_set.iter().filter(|&&l| l <= line).count();
        char_idx + before_or_at * unit_len
    };

    let new_cursors = cursors
        .iter()
        .map(|c| Cursor {
            anchor: shift_pos(c.anchor),
            head: shift_pos(c.head),
            preferred_col: None,
        })
        .collect();

    (ops, new_cursors)
}

/// Builds a reverse-ordered batch of line-dedent ops.
pub fn build_dedent_ops(
    buffer: &TextBuffer,
    cursors: &[Cursor],
    tab_size: usize,
) -> (Vec<EditOp>, Vec<Cursor>) {
    let max_spaces = tab_size.max(1);
    let line_ranges = selected_line_ranges(buffer, cursors);
    let mut lines: Vec<usize> = Vec::new();
    for (s, e) in line_ranges {
        for l in s..=e {
            lines.push(l);
        }
    }
    lines.sort_unstable();
    lines.dedup();

    let mut removals: Vec<(usize, usize, String)> = Vec::new(); // (line, removed_len, removed_text)
    for &line in &lines {
        let content = buffer.line_content(line);
        let mut chars = content.chars();
        let mut remove_len = 0usize;
        if let Some(first) = chars.next() {
            if first == '\t' {
                remove_len = 1;
            } else if first == ' ' {
                remove_len = 1;
                for c in chars.take(max_spaces - 1) {
                    if c == ' ' {
                        remove_len += 1;
                    } else {
                        break;
                    }
                }
            }
        }
        if remove_len > 0 {
            let removed: String = content.chars().take(remove_len).collect();
            removals.push((line, remove_len, removed));
        }
    }

    let mut ops = Vec::with_capacity(removals.len());
    for &(line, _, ref text) in removals.iter().rev() {
        let start_char = buffer.line_to_char(line);
        ops.push(EditOp::delete(start_char, text.clone()));
    }

    let shift_pos = |char_idx: usize| -> usize {
        let pos = buffer.char_to_pos(char_idx);
        let mut delta = 0usize;
        for &(line, rem_len, _) in &removals {
            if line < pos.line {
                delta += rem_len;
            } else if line == pos.line {
                delta += rem_len.min(pos.character);
            }
        }
        char_idx.saturating_sub(delta)
    };

    let new_cursors = cursors
        .iter()
        .map(|c| Cursor {
            anchor: shift_pos(c.anchor),
            head: shift_pos(c.head),
            preferred_col: None,
        })
        .collect();

    (ops, new_cursors)
}

/// Builds ops to toggle a line comment (e.g. `//`, `#`, `--`) on all selected lines.
pub fn build_toggle_comment_ops(
    buffer: &TextBuffer,
    cursors: &[Cursor],
    prefix: &str,
) -> (Vec<EditOp>, Vec<Cursor>) {
    let line_ranges = selected_line_ranges(buffer, cursors);
    let mut lines: Vec<usize> = Vec::new();
    for (s, e) in line_ranges {
        for l in s..=e {
            lines.push(l);
        }
    }
    lines.sort_unstable();
    lines.dedup();

    let non_empty_lines: Vec<usize> =
        lines.iter().copied().filter(|&l| !buffer.line_content(l).trim().is_empty()).collect();
    let target_lines = if non_empty_lines.is_empty() { lines } else { non_empty_lines };

    let all_commented = !target_lines.is_empty()
        && target_lines
            .iter()
            .all(|&l| buffer.line_content(l).trim_start_matches([' ', '\t']).starts_with(prefix));

    let prefix_with_space = format!("{prefix} ");
    let prefix_len = prefix.chars().count();
    let prefix_space_len = prefix_with_space.chars().count();

    // Per-line edit descriptor: (line, col_char, old_len, old_text, new_text).
    let mut edits: Vec<(usize, usize, String, String)> = Vec::new();
    if all_commented {
        for &line in &target_lines {
            let content = buffer.line_content(line);
            let leading_chars = content.chars().take_while(|c| *c == ' ' || *c == '\t').count();
            let rest: String = content.chars().skip(leading_chars).collect();
            let remove_str = if rest.starts_with(&prefix_with_space) {
                prefix_with_space.clone()
            } else {
                prefix.to_string()
            };
            edits.push((line, leading_chars, remove_str, String::new()));
        }
    } else {
        let min_indent = target_lines
            .iter()
            .map(|&l| {
                buffer.line_content(l).chars().take_while(|c| *c == ' ' || *c == '\t').count()
            })
            .min()
            .unwrap_or(0);
        for &line in &target_lines {
            let line_len = buffer.line_len_chars(line);
            let col = min_indent.min(line_len);
            edits.push((line, col, String::new(), prefix_with_space.clone()));
        }
    }

    let mut ops = Vec::with_capacity(edits.len());
    for &(line, col, ref old_t, ref new_t) in edits.iter().rev() {
        let start = buffer.line_to_char(line) + col;
        ops.push(EditOp::new(start, old_t.clone(), new_t.clone()));
    }

    let shift_pos = |char_idx: usize| -> usize {
        let pos = buffer.char_to_pos(char_idx);
        let mut signed_delta: isize = 0;
        for &(line, col, ref old_t, ref new_t) in &edits {
            let old_l = old_t.chars().count() as isize;
            let new_l = new_t.chars().count() as isize;
            let diff = new_l - old_l;
            if line < pos.line {
                signed_delta += diff;
            } else if line == pos.line && pos.character >= col {
                if diff < 0 {
                    let remove = (-diff).min((pos.character - col) as isize);
                    signed_delta -= remove;
                } else {
                    signed_delta += diff;
                }
            }
        }
        let _ = (prefix_len, prefix_space_len);
        (char_idx as isize + signed_delta).max(0) as usize
    };

    let new_cursors = cursors
        .iter()
        .map(|c| Cursor {
            anchor: shift_pos(c.anchor),
            head: shift_pos(c.head),
            preferred_col: None,
        })
        .collect();

    (ops, new_cursors)
}

/// Case transformation applied by `editor.action.transformTo*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaseTransform {
    /// Converts text to UPPERCASE.
    Upper,
    /// Converts text to lowercase.
    Lower,
    /// Converts each word's first letter to uppercase and the rest to lowercase.
    Title,
}

impl CaseTransform {
    /// Transforms `input` according to this variant.
    pub fn apply(self, input: &str) -> String {
        match self {
            Self::Upper => input.to_uppercase(),
            Self::Lower => input.to_lowercase(),
            Self::Title => {
                let mut out = String::with_capacity(input.len());
                let mut start_of_word = true;
                for ch in input.chars() {
                    if ch.is_alphanumeric() {
                        if start_of_word {
                            out.extend(ch.to_uppercase());
                            start_of_word = false;
                        } else {
                            out.extend(ch.to_lowercase());
                        }
                    } else {
                        out.push(ch);
                        start_of_word = true;
                    }
                }
                out
            }
        }
    }
}

/// Builds a reverse-ordered batch of ops swapping every disjoint selected line
/// block one line up.
///
/// `selected_line_ranges` merges adjacent intervals, so `end_a + 1 < start_b`,
/// guaranteeing swap spans `(prev_a..=end_a)` and `(prev_b..=end_b)` never overlap.
pub fn build_move_lines_up_ops(
    buffer: &TextBuffer,
    cursors: &[Cursor],
) -> Option<(Vec<EditOp>, Vec<Cursor>)> {
    let ranges = selected_line_ranges(buffer, cursors);
    let movable: Vec<(usize, usize)> = ranges.into_iter().filter(|&(start, _)| start > 0).collect();
    if movable.is_empty() {
        return None;
    }

    let ending = buffer.line_ending().as_str();
    let ending_len = ending.chars().count();
    let mut ops = Vec::with_capacity(movable.len());
    let mut moved_info: Vec<(usize, usize, usize)> = Vec::with_capacity(movable.len());

    // Process from bottom to top so earlier line indices remain untouched.
    for &(start_line, end_line) in movable.iter().rev() {
        let prev_line = start_line - 1;
        let prev_text = buffer.line_content(prev_line);
        let mut moved: Vec<String> =
            (start_line..=end_line).map(|l| buffer.line_content(l)).collect();
        moved.push(prev_text.clone());

        let replace_start = buffer.line_to_char(prev_line);
        let replace_end = buffer.line_to_char(end_line) + buffer.line_len_chars(end_line);
        let old_text = buffer.slice_chars(replace_start, replace_end);
        let new_text = moved.join(ending);
        let shift = prev_text.chars().count() + ending_len;

        ops.push(EditOp::new(replace_start, old_text, new_text));
        moved_info.push((start_line, end_line, shift));
    }

    let shift_pos = |char_idx: usize| -> usize {
        let line = buffer.char_to_line(char_idx);
        for &(s, e, shift) in &moved_info {
            if line >= s && line <= e {
                return char_idx.saturating_sub(shift);
            }
        }
        char_idx
    };

    let new_cursors = cursors
        .iter()
        .map(|c| Cursor {
            anchor: shift_pos(c.anchor),
            head: shift_pos(c.head),
            preferred_col: c.preferred_col,
        })
        .collect();

    Some((ops, new_cursors))
}

/// Builds a reverse-ordered batch of ops swapping every disjoint selected line
/// block one line down.
pub fn build_move_lines_down_ops(
    buffer: &TextBuffer,
    cursors: &[Cursor],
) -> Option<(Vec<EditOp>, Vec<Cursor>)> {
    let total_lines = buffer.len_lines();
    let ranges = selected_line_ranges(buffer, cursors);
    let movable: Vec<(usize, usize)> =
        ranges.into_iter().filter(|&(_, end)| end + 1 < total_lines).collect();
    if movable.is_empty() {
        return None;
    }

    let ending = buffer.line_ending().as_str();
    let ending_len = ending.chars().count();
    let mut ops = Vec::with_capacity(movable.len());
    let mut moved_info: Vec<(usize, usize, usize)> = Vec::with_capacity(movable.len());

    // Process from bottom to top so earlier line indices remain untouched.
    for &(start_line, end_line) in movable.iter().rev() {
        let next_line = end_line + 1;
        let next_text = buffer.line_content(next_line);
        let mut moved: Vec<String> = Vec::with_capacity(end_line - start_line + 2);
        moved.push(next_text.clone());
        for l in start_line..=end_line {
            moved.push(buffer.line_content(l));
        }

        let replace_start = buffer.line_to_char(start_line);
        let replace_end = buffer.line_to_char(next_line) + buffer.line_len_chars(next_line);
        let old_text = buffer.slice_chars(replace_start, replace_end);
        let new_text = moved.join(ending);
        let shift = next_text.chars().count() + ending_len;

        ops.push(EditOp::new(replace_start, old_text, new_text));
        moved_info.push((start_line, end_line, shift));
    }

    let shift_pos = |char_idx: usize| -> usize {
        let line = buffer.char_to_line(char_idx);
        for &(s, e, shift) in &moved_info {
            if line >= s && line <= e {
                return char_idx + shift;
            }
        }
        char_idx
    };

    let new_cursors = cursors
        .iter()
        .map(|c| Cursor {
            anchor: shift_pos(c.anchor),
            head: shift_pos(c.head),
            preferred_col: c.preferred_col,
        })
        .collect();

    Some((ops, new_cursors))
}

/// Builds reverse-ordered ops deleting all lines covered by `cursors`.
pub fn build_delete_lines_ops(
    buffer: &TextBuffer,
    cursors: &[Cursor],
) -> (Vec<EditOp>, Vec<Cursor>) {
    let total_lines = buffer.len_lines();
    let ranges = selected_line_ranges(buffer, cursors);
    let mut ops = Vec::with_capacity(ranges.len());
    let mut deleted_spans: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());

    for &(start_line, end_line) in ranges.iter().rev() {
        let (del_start, del_end) = if end_line + 1 < total_lines {
            (buffer.line_to_char(start_line), buffer.line_to_char(end_line + 1))
        } else if start_line > 0 {
            let prev_end =
                buffer.line_to_char(start_line - 1) + buffer.line_len_chars(start_line - 1);
            (prev_end, buffer.len_chars())
        } else {
            (0, buffer.len_chars())
        };
        if del_start < del_end {
            let old_text = buffer.slice_chars(del_start, del_end);
            ops.push(EditOp::delete(del_start, old_text));
            deleted_spans.push((del_start, del_end));
        }
    }
    deleted_spans.reverse();

    let mut new_cursors = Vec::with_capacity(deleted_spans.len().max(1));
    let mut removed_before = 0usize;
    for (s, e) in deleted_spans {
        new_cursors.push(Cursor::collapsed(s.saturating_sub(removed_before)));
        removed_before += e - s;
    }
    if new_cursors.is_empty() {
        new_cursors.push(Cursor::collapsed(0));
    }

    (ops, new_cursors)
}

/// Builds reverse-ordered ops joining selected lines (or current + next line)
/// with a single space while stripping leading indentation on continuation lines.
pub fn build_join_lines_ops(buffer: &TextBuffer, cursors: &[Cursor]) -> (Vec<EditOp>, Vec<Cursor>) {
    let total_lines = buffer.len_lines();
    let ranges = selected_line_ranges(buffer, cursors);
    let mut ops = Vec::new();
    for (start_line, end_line) in ranges.into_iter().rev() {
        let end_line =
            if start_line == end_line { (end_line + 1).min(total_lines - 1) } else { end_line };
        for l in (start_line..end_line).rev() {
            let line_end = buffer.line_to_char(l) + buffer.line_len_chars(l);
            let next_start = buffer.line_to_char(l + 1);
            let next_content = buffer.line_content(l + 1);
            let next_indent = next_content.chars().take_while(|c| *c == ' ' || *c == '\t').count();
            let old_span_end = next_start + next_indent;
            let old_text = buffer.slice_chars(line_end, old_span_end);
            let curr_content = buffer.line_content(l);
            let new_text = if curr_content.is_empty()
                || curr_content.ends_with(' ')
                || next_content.trim().is_empty()
            {
                String::new()
            } else {
                " ".to_string()
            };
            ops.push(EditOp::new(line_end, old_text, new_text));
        }
    }

    let new_cursors = cursors
        .iter()
        .map(|cursor| {
            let line = buffer.char_to_line(cursor.start());
            if ops.is_empty() || line + 1 >= total_lines {
                Cursor {
                    anchor: position_after_edits(cursor.anchor, &ops),
                    head: position_after_edits(cursor.head, &ops),
                    preferred_col: cursor.preferred_col,
                }
            } else {
                let caret = buffer.line_to_char(line) + buffer.line_len_chars(line);
                Cursor::collapsed(position_after_edits(caret, &ops))
            }
        })
        .collect();

    (ops, new_cursors)
}

/// Maps an original position through a batch of reverse-ordered, disjoint edits.
fn position_after_edits(position: usize, ops: &[EditOp]) -> usize {
    let mut offset = 0;
    for op in ops.iter().rev() {
        if position <= op.start_char {
            break;
        }
        let old_len = op.old_text.chars().count();
        let new_len = op.new_text.chars().count();
        let relative = position - op.start_char;
        if relative < old_len {
            return (op.start_char + relative.min(new_len)).saturating_add_signed(offset);
        }
        offset += new_len as isize - old_len as isize;
    }
    position.saturating_add_signed(offset)
}

/// Builds reverse-ordered ops transforming selected text (or word under caret)
/// with `transform`.
pub fn build_transform_case_ops(
    buffer: &TextBuffer,
    cursors: &[Cursor],
    transform: CaseTransform,
) -> (Vec<EditOp>, Vec<Cursor>) {
    let cursor_target = |cursor: &Cursor| {
        if cursor.is_collapsed() {
            word_range_at(buffer, cursor.head)
        } else {
            cursor.range()
        }
    };
    let mut targets: Vec<_> = cursors.iter().map(cursor_target).filter(|(s, e)| s < e).collect();
    targets.sort_unstable();

    let mut ops = Vec::new();
    for (start, end) in merge_overlapping_ranges(targets).into_iter().rev() {
        let old_text = buffer.slice_chars(start, end);
        let new_text = transform.apply(&old_text);
        if old_text != new_text {
            ops.push(EditOp::new(start, old_text, new_text));
        }
    }

    let new_cursors = cursors
        .iter()
        .map(|cursor| {
            let (start, end) = cursor_target(cursor);
            let matching_edit = ops.iter().find(|op| {
                op.start_char == start && op.start_char + op.old_text.chars().count() == end
            });
            if matching_edit.is_some() && cursor.is_collapsed() {
                return Cursor::collapsed(position_after_edits(end, &ops));
            }
            Cursor {
                anchor: position_after_edits(cursor.anchor, &ops),
                head: position_after_edits(cursor.head, &ops),
                preferred_col: cursor.preferred_col,
            }
        })
        .collect();

    (ops, new_cursors)
}

/// Merges sorted overlapping ranges while keeping adjacent ranges independent.
fn merge_overlapping_ranges(ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        if let Some(last) = merged.last_mut() {
            if start < last.1 || (start, end) == *last {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

/// Builds reverse-ordered ops toggling block comments (`/* ... */`, `<!-- ... -->`)
/// around each selection (or the current line when collapsed).
pub fn build_toggle_block_comment_ops(
    buffer: &TextBuffer,
    cursors: &[Cursor],
    open: &str,
    close: &str,
) -> (Vec<EditOp>, Vec<Cursor>) {
    let mut ops = Vec::with_capacity(cursors.len());
    let mut new_cursors = Vec::with_capacity(cursors.len());
    let mut deltas = Vec::with_capacity(cursors.len());

    let mut targets: Vec<_> = cursors
        .iter()
        .map(|cursor| {
            if cursor.is_collapsed() {
                let line = buffer.char_to_line(cursor.head);
                let start = buffer.line_to_char(line);
                (start, start + buffer.line_len_chars(line))
            } else {
                cursor.range()
            }
        })
        .collect();
    targets.sort_unstable();
    for (s, e) in merge_overlapping_ranges(targets).into_iter().rev() {
        let old_text = buffer.slice_chars(s, e);
        let trimmed = old_text.trim();
        let (new_text, sel_start, sel_end) = if trimmed.starts_with(open)
            && trimmed.ends_with(close)
            && trimmed.len() >= open.len() + close.len()
        {
            let lead_ws = old_text.len() - old_text.trim_start().len();
            let trail_ws = old_text.len() - old_text.trim_end().len();
            let inner_raw = &old_text[lead_ws..old_text.len() - trail_ws];
            let mut inner = &inner_raw[open.len()..inner_raw.len() - close.len()];
            if let Some(stripped) = inner.strip_prefix(' ') {
                inner = stripped;
            }
            if let Some(stripped) = inner.strip_suffix(' ') {
                inner = stripped;
            }
            let unwrapped = format!(
                "{}{}{}",
                &old_text[..lead_ws],
                inner,
                &old_text[old_text.len() - trail_ws..]
            );
            let u_len = unwrapped.chars().count();
            (unwrapped, s, s + u_len)
        } else {
            let wrapped = format!("{open} {old_text} {close}");
            let w_len = wrapped.chars().count();
            (wrapped, s, s + w_len)
        };

        let delta = new_text.chars().count() as isize - old_text.chars().count() as isize;
        ops.push(EditOp::new(s, old_text, new_text));
        new_cursors.push(Cursor::selection(sel_start, sel_end));
        deltas.push(delta);
    }

    deltas.reverse();
    new_cursors.reverse();
    let mut cumulative: isize = 0;
    for (idx, delta) in deltas.iter().enumerate() {
        new_cursors[idx].anchor = (new_cursors[idx].anchor as isize + cumulative).max(0) as usize;
        new_cursors[idx].head = (new_cursors[idx].head as isize + cumulative).max(0) as usize;
        cumulative += *delta;
    }

    (ops, new_cursors)
}

/// Builds ops to duplicate the selected lines immediately below.
pub fn build_duplicate_lines_down_ops(
    buffer: &TextBuffer,
    cursors: &[Cursor],
) -> (Vec<EditOp>, Vec<Cursor>) {
    let ranges = selected_line_ranges(buffer, cursors);
    let ending = buffer.line_ending().as_str();
    let mut ops = Vec::with_capacity(ranges.len());
    let mut shifts = Vec::with_capacity(ranges.len());

    for &(start_line, end_line) in ranges.iter().rev() {
        let block: String = (start_line..=end_line)
            .map(|l| buffer.line_content(l))
            .collect::<Vec<_>>()
            .join(ending);
        let insert_text = format!("{ending}{block}");
        let insert_at = buffer.line_to_char(end_line) + buffer.line_len_chars(end_line);
        let insert_len = insert_text.chars().count();
        ops.push(EditOp::insert(insert_at, insert_text));
        shifts.push((end_line, insert_len));
    }
    shifts.reverse();
    let mut total_shift = 0;
    for (_, shift) in &mut shifts {
        total_shift += *shift;
        *shift = total_shift;
    }

    // Move both endpoints by the same amount, including an endpoint at
    // column zero on the line following a full-line selection.
    let new_cursors = cursors
        .iter()
        .map(|cursor| {
            let start_line = buffer.char_to_line(cursor.start());
            let block = shifts.partition_point(|&(end_line, _)| end_line < start_line);
            let shift = shifts.get(block).map_or(0, |&(_, shift)| shift);
            Cursor {
                anchor: cursor.anchor + shift,
                head: cursor.head + shift,
                preferred_col: cursor.preferred_col,
            }
        })
        .collect();

    (ops, new_cursors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_comment_edits_merge_duplicate_and_overlapping_unsorted_targets() {
        let buffer = TextBuffer::from_text("abc\ndef");
        let cursors = [
            Cursor::collapsed(5),
            Cursor::collapsed(1),
            Cursor::selection(1, 3),
            Cursor::collapsed(2),
        ];
        let (edits, selections) = build_toggle_block_comment_ops(&buffer, &cursors, "/*", "*/");
        assert_eq!(edits.len(), 2);
        assert_eq!((edits[0].start_char, edits[0].new_text.as_str()), (4, "/* def */"));
        assert_eq!((edits[1].start_char, edits[1].new_text.as_str()), (0, "/* abc */"));
        assert_eq!(selections, [Cursor::selection(0, 9), Cursor::selection(10, 19)]);
    }
}
