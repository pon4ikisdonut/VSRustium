//! Rope-backed text buffer with O(log N) edits and LF/CRLF preservation.

use ropey::{Rope, RopeSlice};
pub use vsr_core::LineEnding;
use vsr_core::{Position, Range};

#[cfg(test)]
mod lsp_tests;

/// Detects the predominant line ending in `text`.
///
/// Counts `\r\n` vs standalone `\n`; returns [`LineEnding::Lf`] when equal or
/// when no line endings exist.
pub fn detect_line_ending(text: &str) -> LineEnding {
    if !text.contains('\r') {
        return LineEnding::Lf;
    }
    let bytes = text.as_bytes();
    let mut crlf = 0usize;
    let mut newlines = usize::from(bytes.first() == Some(&b'\n'));
    for pair in bytes.windows(2) {
        crlf += usize::from(pair == b"\r\n");
        newlines += usize::from(pair[1] == b'\n');
    }
    if crlf > newlines / 2 {
        LineEnding::Crlf
    } else {
        LineEnding::Lf
    }
}

/// Normalizes all line endings in `text` to the requested [`LineEnding`].
pub fn normalize_line_endings(text: &str, ending: LineEnding) -> String {
    let mut out = String::with_capacity(text.len());
    append_normalized(&mut out, text, ending);
    out
}

/// Copy runs of UTF-8 without decoding the characters between line breaks.
/// The caller passes a whole string or a Ropey chunk, which never splits CRLF.
pub(crate) fn append_normalized(out: &mut String, text: &str, ending: LineEnding) {
    let bytes = text.as_bytes();
    let mut start = 0;
    if ending == LineEnding::Lf {
        // Plain LF chunks pass through in one copy, even for many short lines.
        for (i, _) in text.match_indices('\r') {
            out.push_str(&text[start..i]);
            if bytes.get(i + 1) != Some(&b'\n') {
                out.push('\n');
            }
            start = i + 1;
        }
    } else {
        // Leave existing pairs intact and expand only lone CR or LF bytes.
        for (i, byte) in text.bytes().enumerate() {
            let standalone = match byte {
                b'\r' => bytes.get(i + 1) != Some(&b'\n'),
                b'\n' => i == 0 || bytes[i - 1] != b'\r',
                _ => false,
            };
            if standalone {
                out.push_str(&text[start..i]);
                out.push_str("\r\n");
                start = i + 1;
            }
        }
    }
    out.push_str(&text[start..]);
}

/// High-performance rope-backed text buffer.
///
/// Internally stores lines with their exact line-ending characters so both
/// `LF` and `CRLF` documents round-trip accurately without spurious diffs.
#[derive(Debug, Clone)]
pub struct TextBuffer {
    rope: Rope,
    line_ending: LineEnding,
    // One byte per Ropey break, with LF denoting a break in the target
    // coordinate system. No maps for ordinary LF/CRLF text. Without lone
    // CR, both projections can share the same rope.
    syntax_rows: Option<Rope>,
    lsp_rows: Option<Rope>,
}

impl Default for TextBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl TextBuffer {
    /// Creates an empty buffer with LF line endings.
    pub fn new() -> Self {
        Self { rope: Rope::new(), line_ending: LineEnding::Lf, syntax_rows: None, lsp_rows: None }
    }

    /// Creates a buffer from `text`, automatically detecting its line ending.
    pub fn from_text(text: &str) -> Self {
        Self::raw(text, detect_line_ending(text))
    }

    /// Creates a buffer from `text` with an explicit line-ending setting.
    ///
    /// Existing line endings in `text` are normalized to `line_ending`.
    pub fn from_text_with_ending(text: &str, line_ending: LineEnding) -> Self {
        let normalized = normalize_line_endings(text, line_ending);
        Self::raw(&normalized, line_ending)
    }

    fn raw(text: &str, line_ending: LineEnding) -> Self {
        let rope = Rope::from_str(text);
        let breaks = rope.len_lines() - 1;
        let mut buffer = Self { rope, line_ending, syntax_rows: None, lsp_rows: None };
        if breaks != text.matches('\n').count() {
            buffer.splice_row_maps(0, 0, breaks);
        }
        buffer
    }

    pub(crate) fn syntax_point(&self, byte: usize) -> Position {
        let row = self.rope.byte_to_line(byte);
        let (line, start) = match &self.syntax_rows {
            None => (row, row),
            Some(rows) => {
                let line = rows.char_to_line(row);
                (line, rows.line_to_char(line))
            }
        };
        Position::new(line, byte - self.rope.line_to_byte(start))
    }

    fn update_row_maps(&mut self, start: usize, before: usize, removed: &str, added: &str) {
        let after = self.rope.len_lines();
        let old_lfs = removed.matches('\n').count();
        let new_lfs = added.matches('\n').count();
        if self.syntax_rows.is_none() && before + new_lfs == after + old_lfs {
            return;
        }
        // A replacement may exchange CR and a Unicode separator without
        // changing either count. Only skip a pure insertion or deletion.
        if before == after
            && old_lfs == 0
            && new_lfs == 0
            && (removed.is_empty() || added.is_empty())
        {
            return;
        }
        // Include the preceding character: an edit can turn a lone CR into
        // CRLF or split a pair. A following LF remains a parser break.
        let first = self.rope.char_to_line(start.saturating_sub(1));
        let end = self.rope.char_to_line(start + added.chars().count());
        let old_end = before + end - after;
        self.splice_row_maps(first, old_end, end);
    }

    fn splice_row_maps(&mut self, first: usize, old_end: usize, end: usize) {
        let kinds = break_kinds(&self.rope, first, end);
        // Only lone CR distinguishes the two maps. If their line counts
        // already agree, no lone CR can occur outside the replaced rows.
        let shared = self.syntax_rows.as_ref().map(Rope::len_lines)
            == self.lsp_rows.as_ref().map(Rope::len_lines)
            && !kinds.contains('r');
        if shared {
            self.lsp_rows = None;
        }
        let old_breaks = self.rope.len_lines() - 1 - end + old_end;
        splice_map(&mut self.syntax_rows, old_breaks, first, old_end, &kinds);
        if shared {
            self.lsp_rows = self.syntax_rows.clone();
        } else if self.lsp_rows.is_some() || kinds.contains(' ') {
            let lsp = kinds.replace('r', "\n");
            splice_map(&mut self.lsp_rows, old_breaks, first, old_end, &lsp);
        }
    }

    /// Number of LSP lines, counting CR, LF and CRLF as line endings.
    pub fn lsp_len_lines(&self) -> usize {
        self.lsp_rows.as_ref().unwrap_or(&self.rope).len_lines()
    }

    // The returned slice includes any line ending. A single protocol line
    // may span many editor rows and many rope chunks.
    fn lsp_line(&self, line: usize) -> Option<(usize, RopeSlice<'_>)> {
        if line >= self.lsp_len_lines() {
            return None;
        }
        let Some(rows) = &self.lsp_rows else {
            return Some((self.rope.line_to_char(line), self.rope.line(line)));
        };
        let start = self.rope.line_to_char(rows.line_to_char(line));
        let end = if line + 1 == rows.len_lines() {
            self.len_chars()
        } else {
            self.rope.line_to_char(rows.line_to_char(line + 1))
        };
        Some((start, self.rope.slice(start..end)))
    }

    /// Converts an absolute Unicode scalar offset to a zero-based LSP UTF-16
    /// position. An offset between CR and LF has no protocol representation.
    pub fn char_to_lsp(&self, index: usize) -> Option<Position> {
        if index > self.len_chars() {
            return None;
        }
        let row = self.rope.char_to_line(index);
        let line = self.lsp_rows.as_ref().map_or(row, |rows| rows.char_to_line(row));
        let (start, slice) = self.lsp_line(line)?;
        let offset = index - start;
        if offset > strip_line_ending_len(slice) {
            return None;
        }
        Some(Position::new(line, slice.char_to_utf16_cu(offset)))
    }

    /// Converts a zero-based LSP UTF-16 position to an exact scalar offset.
    /// Rejects out-of-range columns, line endings and split surrogate pairs.
    pub fn lsp_to_char(&self, pos: Position) -> Option<usize> {
        let (start, slice) = self.lsp_line(pos.line)?;
        if pos.character > slice.len_utf16_cu() {
            return None;
        }
        let offset = slice.utf16_cu_to_char(pos.character);
        if offset > strip_line_ending_len(slice) || slice.char_to_utf16_cu(offset) != pos.character
        {
            return None;
        }
        Some(start + offset)
    }

    /// Returns a read-only reference to the underlying [`Rope`].
    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    /// Returns the buffer's line-ending mode.
    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// Changes the buffer's line-ending mode and converts existing line breaks.
    pub fn set_line_ending(&mut self, ending: LineEnding) {
        if self.line_ending == ending {
            return;
        }
        let converted = normalize_line_endings(&self.rope.to_string(), ending);
        *self = Self::raw(&converted, ending);
    }

    /// The history operation already restored the exact bytes, including mixed EOLs.
    pub(crate) fn restore_line_ending(&mut self, ending: LineEnding) {
        self.line_ending = ending;
    }

    /// Total length in UTF-8 bytes.
    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    /// Total length in Unicode scalar values (`char`s).
    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    /// Total number of lines (always at least 1 for ropey).
    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    /// Returns `true` if the buffer contains no characters.
    pub fn is_empty(&self) -> bool {
        self.rope.len_chars() == 0
    }

    /// Materializes the entire buffer into a `String`.
    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// Clamps a character index to `0..=self.len_chars()`.
    pub fn clamp_char(&self, char_idx: usize) -> usize {
        char_idx.min(self.rope.len_chars())
    }

    /// Clamps a byte index to `0..=self.len_bytes()`, snapping backward to a
    /// valid UTF-8 char boundary.
    pub fn clamp_byte_boundary(&self, byte_idx: usize) -> usize {
        let clamped = byte_idx.min(self.rope.len_bytes());
        let char_idx = self.rope.byte_to_char(clamped);
        let back = self.rope.char_to_byte(char_idx);
        if back <= clamped {
            back
        } else {
            self.rope.char_to_byte(char_idx.saturating_sub(1))
        }
    }

    /// Returns the length of `line_idx` in characters, excluding trailing `\r`/`\n`.
    pub fn line_len_chars(&self, line_idx: usize) -> usize {
        if line_idx >= self.rope.len_lines() {
            return 0;
        }
        strip_line_ending_len(self.rope.line(line_idx))
    }

    /// Returns the length of `line_idx` in characters, including trailing line ending.
    pub fn line_len_chars_with_ending(&self, line_idx: usize) -> usize {
        if line_idx >= self.rope.len_lines() {
            return 0;
        }
        self.rope.line(line_idx).len_chars()
    }

    /// Returns a [`RopeSlice`] for `line_idx` including its trailing line ending.
    pub fn line_slice(&self, line_idx: usize) -> Option<RopeSlice<'_>> {
        if line_idx >= self.rope.len_lines() {
            None
        } else {
            Some(self.rope.line(line_idx))
        }
    }

    /// Returns the text of `line_idx` without trailing `\r\n` or `\n`.
    pub fn line_content(&self, line_idx: usize) -> String {
        if line_idx >= self.rope.len_lines() {
            return String::new();
        }
        let slice = self.rope.line(line_idx);
        let len = strip_line_ending_len(slice);
        slice.slice(..len).to_string()
    }

    /// Returns the starting character index of `line_idx`.
    pub fn line_to_char(&self, line_idx: usize) -> usize {
        let clamped = line_idx.min(self.rope.len_lines().saturating_sub(1));
        self.rope.line_to_char(clamped)
    }

    /// Returns the starting byte index of `line_idx`.
    pub fn line_to_byte(&self, line_idx: usize) -> usize {
        let clamped = line_idx.min(self.rope.len_lines().saturating_sub(1));
        self.rope.line_to_byte(clamped)
    }

    /// Returns the line index containing `char_idx`.
    pub fn char_to_line(&self, char_idx: usize) -> usize {
        self.rope.char_to_line(self.clamp_char(char_idx))
    }

    /// Converts a character index to a UTF-8 byte index.
    pub fn char_to_byte(&self, char_idx: usize) -> usize {
        self.rope.char_to_byte(self.clamp_char(char_idx))
    }

    /// Converts a UTF-8 byte index to a character index.
    pub fn byte_to_char(&self, byte_idx: usize) -> usize {
        self.rope.byte_to_char(byte_idx.min(self.rope.len_bytes()))
    }

    /// Converts a character index to a `(line, char_col)` [`Position`].
    pub fn char_to_pos(&self, char_idx: usize) -> Position {
        let c = self.clamp_char(char_idx);
        let line = self.rope.char_to_line(c);
        let line_start = self.rope.line_to_char(line);
        let max_col = self.line_len_chars(line);
        let col = (c - line_start).min(max_col);
        Position { line, character: col }
    }

    /// Converts a [`Position`] to a clamped character index.
    pub fn pos_to_char(&self, pos: Position) -> usize {
        if self.rope.len_lines() == 0 {
            return 0;
        }
        let line = pos.line.min(self.rope.len_lines().saturating_sub(1));
        let line_start = self.rope.line_to_char(line);
        let col = pos.character.min(self.line_len_chars(line));
        (line_start + col).min(self.rope.len_chars())
    }

    /// Converts a UTF-8 byte index to a [`Position`].
    pub fn byte_to_pos(&self, byte_idx: usize) -> Position {
        self.char_to_pos(self.byte_to_char(byte_idx))
    }

    /// Converts a [`Position`] to a UTF-8 byte index.
    pub fn pos_to_byte(&self, pos: Position) -> usize {
        self.char_to_byte(self.pos_to_char(pos))
    }

    /// Clamps a [`Position`] to valid buffer bounds.
    pub fn clamp_position(&self, pos: Position) -> Position {
        let line = pos.line.min(self.rope.len_lines().saturating_sub(1));
        let character = pos.character.min(self.line_len_chars(line));
        Position { line, character }
    }

    /// Converts a char column on `line_idx` into a UTF-16 code unit column (for LSP).
    pub fn char_col_to_utf16_col(&self, line_idx: usize, char_col: usize) -> usize {
        if line_idx >= self.rope.len_lines() {
            return 0;
        }
        let slice = self.rope.line(line_idx);
        let max_len = strip_line_ending_len(slice);
        slice.char_to_utf16_cu(char_col.min(max_len))
    }

    /// Converts a UTF-16 code unit column on `line_idx` into a char column (for LSP).
    pub fn utf16_col_to_char_col(&self, line_idx: usize, utf16_col: usize) -> usize {
        if line_idx >= self.rope.len_lines() {
            return 0;
        }
        let slice = self.rope.line(line_idx);
        let max_len = strip_line_ending_len(slice);
        let units = utf16_col.min(slice.len_utf16_cu());
        if units == 0 {
            return 0;
        }
        // Preserve the existing rule at a split surrogate pair. The previous
        // code unit belongs to the character immediately before the caret.
        (slice.utf16_cu_to_char(units - 1) + 1).min(max_len)
    }

    /// Extracts text for a character range `start..end`.
    pub fn slice_chars(&self, start: usize, end: usize) -> String {
        let s = self.clamp_char(start);
        let e = self.clamp_char(end).max(s);
        self.rope.slice(s..e).to_string()
    }

    /// Extracts text for a UTF-8 byte range `start..end` (snapped to char boundaries).
    pub fn slice_bytes(&self, start: usize, end: usize) -> String {
        let s = self.clamp_byte_boundary(start);
        let e = self.clamp_byte_boundary(end).max(s);
        self.rope.byte_slice(s..e).to_string()
    }

    /// Returns the character at `char_idx`, if in range.
    pub fn char_at(&self, char_idx: usize) -> Option<char> {
        if char_idx < self.rope.len_chars() {
            Some(self.rope.char(char_idx))
        } else {
            None
        }
    }

    /// Inserts `text` at `char_idx` in O(log N) time.
    ///
    /// Note: bare `\n` characters are converted to match the buffer's
    /// [`LineEnding`] when the buffer is in `CRLF` mode.
    pub fn insert_char(&mut self, char_idx: usize, text: &str) {
        let idx = self.clamp_char(char_idx);
        if text.is_empty() {
            return;
        }
        if self.line_ending == LineEnding::Crlf && text.contains('\n') {
            let normalized = normalize_line_endings(text, LineEnding::Crlf);
            self.insert_char_raw(idx, &normalized);
        } else {
            self.insert_char_raw(idx, text);
        }
    }

    /// Inserts raw `text` at `char_idx` without line-ending normalization.
    ///
    /// Used internally by undo/redo replay so exact prior bytes are restored.
    pub fn insert_char_raw(&mut self, char_idx: usize, text: &str) {
        let idx = self.clamp_char(char_idx);
        if !text.is_empty() {
            let before = self.len_lines();
            self.rope.insert(idx, text);
            self.update_row_maps(idx, before, "", text);
        }
    }

    /// Deletes characters in `start..end` in O(log N) time, returning deleted text.
    pub fn delete_chars(&mut self, start: usize, end: usize) -> String {
        let s = self.clamp_char(start);
        let e = self.clamp_char(end).max(s);
        if s == e {
            return String::new();
        }
        let deleted = self.rope.slice(s..e).to_string();
        let before = self.len_lines();
        self.rope.remove(s..e);
        self.update_row_maps(s, before, &deleted, "");
        deleted
    }

    /// Replaces characters in `start..end` with `text`, returning the previous text.
    pub fn replace_chars(&mut self, start: usize, end: usize, text: &str) -> String {
        let s = self.clamp_char(start);
        let e = self.clamp_char(end).max(s);
        let deleted = self.delete_chars(s, e);
        if !text.is_empty() {
            self.insert_char(s, text);
        }
        deleted
    }

    /// Replaces a [`Range`] with `text`, returning the previous text.
    pub fn replace_range(&mut self, range: Range, text: &str) -> String {
        let s = self.pos_to_char(range.start);
        let e = self.pos_to_char(range.end);
        let (lo, hi) = if s <= e { (s, e) } else { (e, s) };
        self.replace_chars(lo, hi, text)
    }

    /// Inserts `text` at [`Position`].
    pub fn insert_pos(&mut self, pos: Position, text: &str) {
        let idx = self.pos_to_char(pos);
        self.insert_char(idx, text);
    }

    /// Returns a [`Range`] spanning `start_char..end_char`.
    pub fn char_range_to_range(&self, start_char: usize, end_char: usize) -> Range {
        Range { start: self.char_to_pos(start_char), end: self.char_to_pos(end_char) }
    }

    /// Returns the raw line-ending string for `line_idx` (`"\r\n"`, `"\n"`, or `""`).
    pub fn line_ending_of(&self, line_idx: usize) -> &'static str {
        if line_idx >= self.rope.len_lines() {
            return "";
        }
        let slice = self.rope.line(line_idx);
        let len = slice.len_chars();
        if len >= 2 && slice.char(len - 2) == '\r' && slice.char(len - 1) == '\n' {
            "\r\n"
        } else if len >= 1 && slice.char(len - 1) == '\n' {
            "\n"
        } else if len >= 1 && slice.char(len - 1) == '\r' {
            "\r"
        } else {
            ""
        }
    }
}

fn break_kinds(rope: &Rope, first: usize, end: usize) -> String {
    let mut kinds = String::with_capacity(end - first);
    for line in rope.lines_at(first).take(end - first) {
        kinds.push(match line.char(line.len_chars() - 1) {
            '\n' => '\n', // LF or CRLF: both Tree-sitter and LSP.
            '\r' => 'r',  // Lone CR: LSP only.
            _ => ' ',     // VT, FF, NEL, LS and PS: editor only.
        });
    }
    kinds
}

fn splice_map(
    map: &mut Option<Rope>,
    old_breaks: usize,
    first: usize,
    old_end: usize,
    kinds: &str,
) {
    if first == 0 && old_end == old_breaks {
        *map = Some(Rope::from_str(kinds));
    } else {
        let rows = map.get_or_insert_with(|| Rope::from_str(&"\n".repeat(old_breaks)));
        if old_end > first {
            rows.remove(first..old_end);
        }
        if !kinds.is_empty() {
            rows.insert(first, kinds);
        }
    }
    if map.as_ref().is_some_and(|rows| rows.len_lines() == rows.len_chars() + 1) {
        *map = None;
    }
}

fn strip_line_ending_len(slice: RopeSlice<'_>) -> usize {
    let mut len = slice.len_chars();
    if len > 0 && slice.char(len - 1) == '\n' {
        len -= 1;
        if len > 0 && slice.char(len - 1) == '\r' {
            len -= 1;
        }
    } else if len > 0 && slice.char(len - 1) == '\r' {
        len -= 1;
    }
    len
}
