//! High-level editor document tying together buffer, undo history, cursors,
//! diagnostics, git diff markers, folding, breakpoints, and scroll state.

pub(crate) mod breakpoints;
mod line_actions;
mod multiselect;
use breakpoints::RowChange;
pub use breakpoints::{Breakpoint, Breakpoints};
pub use line_actions::LineAction;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use vsr_core::{Diagnostic, DocumentId, LanguageId, LineEnding, Position, Range, Selection};

use crate::brackets::{find_matching_bracket, BracketMatch};
use crate::buffer::{append_normalized, normalize_line_endings, TextBuffer};
use crate::cursor::{
    auto_close_pair, build_dedent_ops, build_delete_lines_ops, build_duplicate_lines_ops,
    build_indent_ops, build_join_lines_ops, build_line_comment_ops, build_move_lines_down_ops,
    build_move_lines_up_ops, build_toggle_block_comment_ops, build_transform_case_ops,
    comment_prefix_for_language, is_closing_delim, line_leading_indent, next_word_boundary,
    normalize_cursors, prev_word_boundary, selected_line_ranges, word_range_at, CaseTransform,
    Cursor, LineComment,
};
use crate::error::Result;
use crate::find::{FindEngine, FindMatch, FindOptions};
use crate::folding::{compute_folding_ranges, FoldRange};
use crate::history::{EditGroup, EditOp, JournalEntry, PendingSyntaxEdit, UndoHistory};
use crate::utf8_decoder::{decode_utf8_text, BomPolicy, UTF8_BOM};

/// Logical destinations for Home and End, with or without the document modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorBoundary {
    LineStart,
    LineEnd,
    DocumentStart,
    DocumentEnd,
}

/// Line-level Git gutter marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitDiffMarker {
    /// Newly added line (green gutter bar).
    Added,
    /// Modified line (blue gutter bar).
    Modified,
    /// Deletion occurred adjacent to this line (red triangle).
    Deleted,
}

/// File text encoding metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EncodingInfo {
    /// Standard UTF-8 without BOM.
    #[default]
    Utf8,
    /// UTF-8 with leading Byte Order Mark (`0xEF 0xBB 0xBF`).
    Utf8Bom,
}

impl EncodingInfo {
    /// Status-bar display name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 with BOM",
        }
    }
}

/// Persistent viewport scroll state for a document tab.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct ScrollState {
    /// Vertical scroll offset in logical pixels.
    pub offset_y: f32,
    /// Horizontal scroll offset in logical pixels.
    pub offset_x: f32,
    /// First visible line cached for fast layout restoration.
    pub first_visible_line: usize,
}

/// Complete state of a single open editor document.
#[derive(Debug, Clone)]
pub struct EditorDocument {
    /// Stable unique identifier.
    pub id: DocumentId,
    /// Backing filesystem path, or `None` for untitled buffers.
    pub path: Option<PathBuf>,
    /// Untitled tab label (e.g. `"Untitled-1"`).
    pub untitled_name: String,
    /// Detected or user-overridden language identifier.
    pub language: LanguageId,
    /// Rope-backed text buffer.
    pub buffer: TextBuffer,
    /// Transaction-based undo/redo history.
    pub history: UndoHistory,
    /// Active multi-cursor / selection list (always non-empty, sorted, merged).
    pub cursors: Vec<Cursor>,
    /// Saved viewport scroll position.
    pub scroll: ScrollState,
    /// Current LSP / linter diagnostics for this document.
    pub diagnostics: Vec<Diagnostic>,
    /// Line-indexed Git diff gutter indicators (0-based line -> marker).
    pub git_markers: BTreeMap<usize, GitDiffMarker>,
    /// Set of folded header line indices (0-based).
    pub folded_lines: BTreeSet<usize>,
    /// Debugger breakpoints indexed by zero-based source line.
    pub breakpoints: Breakpoints,
    /// Monotonically incremented on every content change (for LSP `didChange` & syntax cache).
    pub version: u64,
    /// Detected/configured encoding metadata.
    pub encoding: EncodingInfo,
    saved_encoding: EncodingInfo,
    /// Spaces per tab stop.
    pub tab_size: usize,
    /// Whether Tab inserts spaces instead of literal `\t`.
    pub insert_spaces: bool,
    /// Whether opening brackets/quotes auto-close when typing.
    pub auto_closing_brackets: bool,
    /// Cached count of malformed UTF-8 sequences encountered when loading the file.
    pub malformed_utf8_count: usize,
    /// Queued byte-range edits awaiting incremental syntax reparse.
    pending_syntax_edits: Vec<PendingSyntaxEdit>,
    /// Exact edit journal for LSP incremental `didChange` synchronization.
    /// Each entry captures enough information to construct LSP incremental
    /// changes with correct UTF-16 positions at the time of each sequential edit.
    journal: Vec<JournalEntry>,
}

impl EditorDocument {
    /// Creates a new empty untitled document.
    pub fn new_untitled(id: DocumentId, name: impl Into<String>) -> Self {
        Self {
            id,
            path: None,
            untitled_name: name.into(),
            language: LanguageId::PlainText,
            buffer: TextBuffer::new(),
            history: UndoHistory::default(),
            cursors: vec![Cursor::collapsed(0)],
            scroll: ScrollState::default(),
            diagnostics: Vec::new(),
            git_markers: BTreeMap::new(),
            folded_lines: BTreeSet::new(),
            breakpoints: Breakpoints::default(),
            version: 1,
            encoding: EncodingInfo::Utf8,
            saved_encoding: EncodingInfo::Utf8,
            tab_size: 4,
            insert_spaces: true,
            auto_closing_brackets: true,
            malformed_utf8_count: 0,
            pending_syntax_edits: Vec::new(),
            journal: Vec::new(),
        }
    }

    /// Creates a document initialized from UTF-8 text.
    pub fn from_text(
        id: DocumentId,
        path: Option<PathBuf>,
        language: LanguageId,
        text: &str,
    ) -> Self {
        let untitled_name = path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("Untitled-{}", id.as_u64()));

        Self {
            id,
            path,
            untitled_name,
            language,
            buffer: TextBuffer::from_text(text),
            history: UndoHistory::default(),
            cursors: vec![Cursor::collapsed(0)],
            scroll: ScrollState::default(),
            diagnostics: Vec::new(),
            git_markers: BTreeMap::new(),
            folded_lines: BTreeSet::new(),
            breakpoints: Breakpoints::default(),
            version: 1,
            encoding: EncodingInfo::Utf8,
            saved_encoding: EncodingInfo::Utf8,
            tab_size: 4,
            insert_spaces: true,
            auto_closing_brackets: true,
            malformed_utf8_count: 0,
            pending_syntax_edits: Vec::new(),
            journal: Vec::new(),
        }
    }

    /// Creates a document directly from valid UTF-8 or recovers malformed input.
    ///
    /// Detects BOM metadata and replaces any malformed byte sequences with
    /// `U+FFFD` without panicking or corrupting valid neighbors.
    pub fn from_bytes(id: DocumentId, path: Option<PathBuf>, bytes: &[u8]) -> Self {
        let language = path.as_deref().map(LanguageId::from_path).unwrap_or(LanguageId::PlainText);
        let (text, has_bom, malformed_count) = decode_utf8_text(bytes, BomPolicy::Strip);
        let mut doc = Self::from_text(id, path, language, &text);
        doc.encoding = if has_bom { EncodingInfo::Utf8Bom } else { EncodingInfo::Utf8 };
        doc.saved_encoding = doc.encoding;
        doc.malformed_utf8_count = malformed_count;
        doc
    }

    /// Serializes the document back to bytes preserving BOM and line endings.
    pub fn to_save_bytes(&self) -> Vec<u8> {
        self.serialize_buffer(&self.buffer)
    }

    fn serialize_buffer(&self, buffer: &TextBuffer) -> Vec<u8> {
        let mut out = String::with_capacity(buffer.len_bytes() + UTF8_BOM.len());
        if self.encoding == EncodingInfo::Utf8Bom {
            out.push('\u{feff}');
        }
        for chunk in buffer.rope().chunks() {
            append_normalized(&mut out, chunk, buffer.line_ending());
        }
        out.into_bytes()
    }

    /// Display filename for tabs and status bars.
    pub fn display_name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.untitled_name.clone())
    }

    /// Returns `true` if the document has unsaved edits.
    pub fn is_dirty(&self) -> bool {
        self.history.is_dirty() || self.encoding != self.saved_encoding
    }

    /// Marks the current document state as saved.
    pub fn mark_saved(&mut self) {
        self.saved_encoding = self.encoding;
        self.history.mark_saved();
    }

    /// Returns the document's line ending (`LF` or `CRLF`).
    pub fn line_ending(&self) -> LineEnding {
        self.buffer.line_ending()
    }

    /// Converts the document's line ending (`LF` or `CRLF`) as an undoable edit.
    pub fn set_line_ending(&mut self, ending: LineEnding) {
        if self.buffer.line_ending() == ending {
            return;
        }
        let old = self.buffer.text();
        let new = normalize_line_endings(&old, ending);
        if old != new {
            let op = EditOp::new(0, old, new);
            self.pending_syntax_edits.push(PendingSyntaxEdit::from_op(&self.buffer, &op));
            self.journal.push(JournalEntry::from_op(&self.buffer, &op));
            let group = EditGroup::LineEnding { from: self.line_ending(), to: ending };
            let before = self.cursors.clone();
            let selections = self.core_selections();
            self.buffer.set_line_ending(ending);
            self.cursors = selections
                .into_iter()
                .map(|s| Cursor::from_core_selection(&self.buffer, s))
                .collect();
            let after = self.cursors.clone();
            self.history.push(vec![op], before, after, group, Instant::now());
            self.version += 1;
        } else {
            self.buffer.set_line_ending(ending);
        }
    }

    /// Returns the primary cursor (first in document order).
    pub fn primary_cursor(&self) -> Cursor {
        self.cursors.first().copied().unwrap_or_default()
    }

    /// Returns the primary cursor's `(line, character)` position.
    pub fn cursor_position(&self) -> Position {
        self.primary_cursor().head_position(&self.buffer)
    }

    /// Returns all active selections converted to [`vsr_core::Selection`].
    pub fn core_selections(&self) -> Vec<Selection> {
        self.cursors.iter().map(|c| c.to_core_selection(&self.buffer)).collect()
    }

    /// Replaces the cursor list with a single collapsed cursor at `pos`.
    pub fn set_cursor_position(&mut self, pos: Position) {
        let idx = self.buffer.pos_to_char(pos);
        self.cursors = vec![Cursor::collapsed(idx)];
        self.history.break_coalesce();
    }

    /// Replaces the cursor list with a single selection.
    pub fn set_selection(&mut self, anchor: Position, head: Position) {
        let a = self.buffer.pos_to_char(anchor);
        let h = self.buffer.pos_to_char(head);
        self.cursors = vec![Cursor::selection(a, h)];
        self.history.break_coalesce();
    }

    /// Adds a secondary cursor at `char_idx`, merging overlaps.
    pub fn add_cursor_char(&mut self, char_idx: usize) {
        self.cursors.push(Cursor::collapsed(self.buffer.clamp_char(char_idx)));
        normalize_cursors(&mut self.cursors, &self.buffer);
        self.history.break_coalesce();
    }

    /// Selects the entire buffer.
    pub fn select_all(&mut self) {
        self.cursors = vec![Cursor::selection(0, self.buffer.len_chars())];
        self.history.break_coalesce();
    }

    /// Selects the word containing `char_idx`.
    pub fn select_word_at(&mut self, char_idx: usize) {
        let (s, e) = word_range_at(&self.buffer, char_idx);
        self.cursors = vec![Cursor::selection(s, e)];
        self.history.break_coalesce();
    }

    /// Selects the next occurrence of the primary selection (VS Code `Ctrl+D`).
    pub fn add_next_occurrence(&mut self) -> bool {
        let Some(last) = self.cursors.last().copied() else {
            return false;
        };
        if last.is_collapsed() {
            let (s, e) = word_range_at(&self.buffer, last.head);
            if s < e {
                let len = self.cursors.len();
                self.cursors[len - 1] = Cursor::selection(s, e);
                normalize_cursors(&mut self.cursors, &self.buffer);
                self.history.break_coalesce();
                return true;
            }
            return false;
        }
        let needle = last.selected_text(&self.buffer);
        if needle.is_empty() {
            return false;
        }
        let options = FindOptions {
            query: needle,
            case_sensitive: true,
            whole_word: false,
            use_regex: false,
        };
        let Ok(hits) = FindEngine::find_all(&self.buffer, &options) else {
            return false;
        };
        // Cursors are sorted after each addition. When wrapping, skip all
        // matches already covered at the beginning of the document.
        let split = hits.partition_point(|hit| hit.char_start < last.end());
        for hit in hits[split..].iter().chain(&hits[..split]) {
            let candidate = Cursor::selection(hit.char_start, hit.char_end);
            let i = self.cursors.partition_point(|c| c.end() < hit.char_start);
            if self.cursors[i..]
                .iter()
                .take_while(|c| c.start() <= hit.char_end)
                .any(|c| c.overlaps(&candidate))
            {
                continue;
            }
            self.cursors.push(candidate);
            normalize_cursors(&mut self.cursors, &self.buffer);
            self.history.break_coalesce();
            return true;
        }
        false
    }

    /// Returns and clears queued byte-range edits for incremental syntax reparsing.
    pub fn take_pending_syntax_edits(&mut self) -> Vec<PendingSyntaxEdit> {
        std::mem::take(&mut self.pending_syntax_edits)
    }

    /// Returns `true` if incremental syntax edits are queued since the last drain.
    pub fn has_pending_syntax_edits(&self) -> bool {
        !self.pending_syntax_edits.is_empty()
    }

    /// Returns and clears the exact edit journal for LSP incremental `didChange`.
    pub fn take_journal(&mut self) -> Vec<JournalEntry> {
        std::mem::take(&mut self.journal)
    }

    /// Returns `true` if the edit journal has entries since the last drain.
    pub fn has_journal(&self) -> bool {
        !self.journal.is_empty()
    }

    /// Applies an already-built reverse-ordered batch of [`EditOp`]s as one transaction.
    pub fn apply_ops(&mut self, ops: Vec<EditOp>, new_cursors: Vec<Cursor>, group: EditGroup) {
        self.apply_with_rows(ops, new_cursors, group, None);
    }

    fn apply_with_rows(
        &mut self,
        ops: Vec<EditOp>,
        new_cursors: Vec<Cursor>,
        group: EditGroup,
        rows: Option<Vec<RowChange>>,
    ) {
        if ops.is_empty() || ops.iter().all(EditOp::is_noop) {
            self.cursors = new_cursors;
            normalize_cursors(&mut self.cursors, &self.buffer);
            return;
        }
        let before = self.cursors.clone();
        let changes = self.apply_recorded_ops(&ops);
        let mut after = new_cursors;
        normalize_cursors(&mut after, &self.buffer);
        self.cursors = after.clone();
        self.history.push(ops, before, after, group, Instant::now());
        self.history.record_rows(&mut self.breakpoints, rows.unwrap_or(changes));
        self.version += 1;
    }

    /// Finish the current edit with linked replacements after the primary
    /// cursor, preserving its selection and undo step. Input is right-to-left
    /// in post-edit coordinates. Validate the entire batch before mutation.
    pub fn apply_linked_edits(&mut self, ops: &[EditOp]) -> bool {
        let mut boundary = self.buffer.len_chars();
        for op in ops {
            let Some(end) = op.start_char.checked_add(op.old_text.chars().count()) else {
                return false;
            };
            if end > boundary
                || op.start_char < self.primary_cursor().end()
                || self.buffer.slice_chars(op.start_char, end) != op.old_text
            {
                return false;
            }
            boundary = op.start_char;
        }
        if ops.is_empty() || !self.history.append_linked_edits(ops) {
            return false;
        }
        let changes = self.apply_recorded_ops(ops);
        self.history.record_rows(&mut self.breakpoints, changes);
        self.version += 1;
        true
    }

    fn apply_recorded_ops(&mut self, ops: &[EditOp]) -> Vec<RowChange> {
        let mut changes = Vec::new();
        for op in ops {
            if op.is_noop() {
                continue;
            }
            self.pending_syntax_edits.push(PendingSyntaxEdit::from_op(&self.buffer, op));
            let entry = JournalEntry::from_op(&self.buffer, op);
            let before = self.buffer.len_lines();
            // Markers follow editor rows even where a Unicode line separator
            // counts as one UTF-16 unit on the language server's current line.
            let (start, end, at_start) =
                if before == self.buffer.lsp_len_lines() && !entry.requires_full_sync {
                    (
                        entry.start_pos_utf16.line,
                        entry.end_pos_utf16.line,
                        entry.start_pos_utf16.character == 0,
                    )
                } else {
                    let start = self.buffer.char_to_line(op.start_char);
                    let end = self.buffer.char_to_line(op.start_char + op.old_text.chars().count());
                    (start, end, self.buffer.line_to_char(start) == op.start_char)
                };
            op.apply(&mut self.buffer);
            let after = self.buffer.len_lines();
            if before != after {
                changes.push(RowChange::edit(start, end, at_start, before, after));
            }
            self.journal.push(entry);
        }
        changes
    }

    /// Inserts `text` at every active cursor (supports multi-cursor, auto-closing
    /// brackets/quotes, wrapping selections, and skip-over closing delimiters).
    pub fn insert_text(&mut self, text: &str) {
        let mut chars = text.chars();
        let Some(first) = chars.next() else {
            return;
        };
        self.replace_selections(text, chars.next().is_none().then_some(first));
    }

    /// Pastes literally without typing-specific delimiter or undo behavior.
    pub fn paste_text(&mut self, text: &str) {
        if !text.is_empty() {
            self.replace_selections(text, None);
        }
    }

    /// Deletes selected text without backspacing at any unselected carets.
    pub fn delete_selections(&mut self) {
        self.replace_selections("", None);
    }

    fn replace_selections(&mut self, text: &str, single_char: Option<char>) {
        let normalized = if self.buffer.line_ending() == LineEnding::Crlf && text.contains('\n') {
            normalize_line_endings(text, LineEnding::Crlf)
        } else {
            text.to_string()
        };

        let mut ops = Vec::with_capacity(self.cursors.len());
        let mut new_cursors = Vec::with_capacity(self.cursors.len());
        let mut cursor_shifts: Vec<(usize, usize, isize)> = Vec::new(); // (orig_end, old_len, net_delta)

        let group = if text.is_empty() {
            EditGroup::Delete
        } else if single_char.is_some() {
            EditGroup::Typing
        } else {
            EditGroup::Paste
        };

        // Process cursors from last to first so earlier indices stay valid while building ops.
        for c in self.cursors.iter().rev() {
            let (s, e) = c.range();
            let old_text = self.buffer.slice_chars(s, e);

            // Auto-close or skip-over for single character typing.
            if let Some(ch) = single_char {
                if self.auto_closing_brackets {
                    if !c.is_collapsed() {
                        if let Some(close) = auto_close_pair(ch) {
                            let wrapped = format!("{ch}{old_text}{close}");
                            let delta = 2isize;
                            ops.push(EditOp::new(s, old_text, wrapped));
                            cursor_shifts.push((e, e - s, delta));
                            new_cursors.push(Cursor::selection(s + 1, e + 1));
                            continue;
                        }
                    } else if is_closing_delim(ch) && self.buffer.char_at(s) == Some(ch) {
                        // Skip over existing closing delimiter without duplicating it.
                        new_cursors.push(Cursor::collapsed(s + 1));
                        cursor_shifts.push((e, 0, 0));
                        continue;
                    } else if let Some(close) = auto_close_pair(ch) {
                        // Only auto-close quotes if not immediately after an alphanumeric char.
                        let is_quote = matches!(ch, '"' | '\'' | '`');
                        let prev_alnum = s
                            .checked_sub(1)
                            .and_then(|p| self.buffer.char_at(p))
                            .is_some_and(char::is_alphanumeric);
                        if !is_quote || !prev_alnum {
                            let pair = format!("{ch}{close}");
                            ops.push(EditOp::new(s, old_text, pair));
                            cursor_shifts.push((e, 0, 2));
                            new_cursors.push(Cursor::collapsed(s + 1));
                            continue;
                        }
                    }
                }
            }

            let new_len = normalized.chars().count();
            let old_len = e - s;
            let delta = new_len as isize - old_len as isize;
            ops.push(EditOp::new(s, old_text, normalized.clone()));
            cursor_shifts.push((e, old_len, delta));
            new_cursors.push(Cursor::collapsed(s + new_len));
        }

        // Adjust saved new_cursor positions for ops inserted BEFORE them.
        cursor_shifts.reverse();
        new_cursors.reverse();
        let mut cumulative_delta: isize = 0;
        for (idx, (_, _, delta)) in cursor_shifts.iter().enumerate() {
            new_cursors[idx].anchor =
                (new_cursors[idx].anchor as isize + cumulative_delta).max(0) as usize;
            new_cursors[idx].head =
                (new_cursors[idx].head as isize + cumulative_delta).max(0) as usize;
            cumulative_delta += *delta;
        }

        self.apply_ops(ops, new_cursors, group);
    }

    /// Inserts a newline preserving indentation and indenting after `{`, `[`, `(`, or `:`.
    pub fn insert_newline(&mut self) {
        let ending = self.buffer.line_ending().as_str();
        let unit =
            if self.insert_spaces { " ".repeat(self.tab_size.max(1)) } else { "\t".to_string() };

        let mut ops = Vec::with_capacity(self.cursors.len());
        let mut new_cursors = Vec::with_capacity(self.cursors.len());
        let mut deltas: Vec<isize> = Vec::with_capacity(self.cursors.len());

        for c in self.cursors.iter().rev() {
            let (s, e) = c.range();
            let old_text = self.buffer.slice_chars(s, e);
            let line = self.buffer.char_to_line(s);
            let base_indent = line_leading_indent(&self.buffer, line);
            let prev_char = s.checked_sub(1).and_then(|p| self.buffer.char_at(p));
            let next_char = self.buffer.char_at(e);

            let opens_block = matches!(prev_char, Some('{' | '[' | '('))
                || (matches!(self.language, LanguageId::Python | LanguageId::Yaml)
                    && prev_char == Some(':'));

            let between_pair = matches!(
                (prev_char, next_char),
                (Some('{'), Some('}')) | (Some('['), Some(']')) | (Some('('), Some(')'))
            );

            let (inserted, caret_offset_chars) = if between_pair {
                let first = format!("{ending}{base_indent}{unit}");
                let full = format!("{first}{ending}{base_indent}");
                let offset = first.chars().count();
                (full, offset)
            } else if opens_block {
                let full = format!("{ending}{base_indent}{unit}");
                let offset = full.chars().count();
                (full, offset)
            } else {
                let full = format!("{ending}{base_indent}");
                let offset = full.chars().count();
                (full, offset)
            };

            let delta = inserted.chars().count() as isize - (e - s) as isize;
            ops.push(EditOp::new(s, old_text, inserted));
            new_cursors.push(Cursor::collapsed(s + caret_offset_chars));
            deltas.push(delta);
        }

        deltas.reverse();
        new_cursors.reverse();
        let mut cumulative: isize = 0;
        for (idx, delta) in deltas.iter().enumerate() {
            new_cursors[idx].anchor =
                (new_cursors[idx].anchor as isize + cumulative).max(0) as usize;
            new_cursors[idx].head = (new_cursors[idx].head as isize + cumulative).max(0) as usize;
            cumulative += *delta;
        }

        self.apply_ops(ops, new_cursors, EditGroup::Command);
    }

    /// Deletes backward (Backspace) at every cursor, including empty auto-closed pairs.
    pub fn backspace(&mut self) {
        self.delete_at_cursors(true);
    }

    /// Deletes forward (Delete key) at every cursor.
    pub fn delete_forward(&mut self) {
        self.delete_at_cursors(false);
    }

    fn delete_at_cursors(&mut self, backward: bool) {
        let len = self.buffer.len_chars();
        let mut ops: Vec<EditOp> = Vec::new();
        let mut new_cursors = Vec::with_capacity(self.cursors.len());
        let mut deltas: Vec<isize> = Vec::with_capacity(self.cursors.len());

        for c in self.cursors.iter().rev() {
            let (s, e) = if !c.is_collapsed() {
                c.range()
            } else if (backward && c.head == 0) || (!backward && c.head >= len) {
                new_cursors.push(Cursor::collapsed(c.head));
                deltas.push(0);
                continue;
            } else if backward {
                // Handle CRLF pair as one backspace unit.
                let prev = self.buffer.char_at(c.head - 1);
                let next = self.buffer.char_at(c.head);
                if let (Some(p), Some(n)) = (prev, next) {
                    if self.auto_closing_brackets && auto_close_pair(p) == Some(n) {
                        (c.head - 1, c.head + 1)
                    } else if p == '\n'
                        && c.head >= 2
                        && self.buffer.char_at(c.head - 2) == Some('\r')
                    {
                        (c.head - 2, c.head)
                    } else {
                        (c.head - 1, c.head)
                    }
                } else if prev == Some('\n')
                    && c.head >= 2
                    && self.buffer.char_at(c.head - 2) == Some('\r')
                {
                    (c.head - 2, c.head)
                } else {
                    (c.head - 1, c.head)
                }
            } else if self.buffer.char_at(c.head) == Some('\r')
                && self.buffer.char_at(c.head + 1) == Some('\n')
            {
                (c.head, c.head + 2)
            } else {
                (c.head, c.head + 1)
            };
            // Deleting an auto-closed pair (or CRLF) can overlap the
            // deletion at the next caret. Only delete the shared text once.
            let e = ops.last().map_or(e, |right| e.min(right.start_char));
            if s >= e {
                continue;
            }
            let old_text = self.buffer.slice_chars(s, e);
            let removed = old_text.chars().count() as isize;
            ops.push(EditOp::delete(s, old_text));
            new_cursors.push(Cursor::collapsed(s));
            deltas.push(-removed);
        }

        deltas.reverse();
        new_cursors.reverse();
        let mut cumulative: isize = 0;
        for (idx, delta) in deltas.iter().enumerate() {
            new_cursors[idx].anchor =
                (new_cursors[idx].anchor as isize + cumulative).max(0) as usize;
            new_cursors[idx].head = (new_cursors[idx].head as isize + cumulative).max(0) as usize;
            cumulative += *delta;
        }

        self.apply_ops(ops, new_cursors, EditGroup::Delete);
    }

    /// Indents selected lines (or inserts spaces/tab at collapsed carets).
    pub fn indent(&mut self) {
        let any_selection = self.cursors.iter().any(|c| !c.is_collapsed());
        if any_selection {
            let (ops, new_cursors) =
                build_indent_ops(&self.buffer, &self.cursors, self.insert_spaces, self.tab_size);
            self.apply_ops(ops, new_cursors, EditGroup::Command);
        } else {
            let unit = if self.insert_spaces {
                let col = self.cursor_position().character;
                let size = self.tab_size.max(1);
                " ".repeat(size - (col % size))
            } else {
                "\t".to_string()
            };
            self.insert_text(&unit);
        }
    }

    /// Dedents selected lines by up to one tab stop.
    pub fn dedent(&mut self) {
        let (ops, new_cursors) = build_dedent_ops(&self.buffer, &self.cursors, self.tab_size);
        if !ops.is_empty() {
            self.apply_ops(ops, new_cursors, EditGroup::Command);
        }
    }

    /// Toggles line comments using the document's language comment prefix.
    pub fn toggle_line_comment(&mut self) -> bool {
        self.line_comment(LineComment::Toggle)
    }

    /// Add one layer to the entire selection, including commented lines.
    pub fn add_line_comment(&mut self) -> bool {
        self.line_comment(LineComment::Add)
    }

    /// Remove one layer where present. Plain lines are left untouched.
    pub fn remove_line_comment(&mut self) -> bool {
        self.line_comment(LineComment::Remove)
    }

    fn line_comment(&mut self, action: LineComment) -> bool {
        let Some(prefix) = comment_prefix_for_language(self.language) else {
            return false;
        };
        let (ops, new_cursors) =
            build_line_comment_ops(&self.buffer, &self.cursors, prefix, action);
        if ops.is_empty() {
            return false;
        }
        self.apply_ops(ops, new_cursors, EditGroup::Command);
        true
    }

    /// Moves selected lines up by one line.
    pub fn move_lines_up(&mut self) -> bool {
        if let Some((ops, new_cursors)) = build_move_lines_up_ops(&self.buffer, &self.cursors) {
            self.apply_move(ops, new_cursors, true);
            true
        } else {
            false
        }
    }

    /// Moves selected lines down by one line.
    pub fn move_lines_down(&mut self) -> bool {
        if let Some((ops, new_cursors)) = build_move_lines_down_ops(&self.buffer, &self.cursors) {
            self.apply_move(ops, new_cursors, false);
            true
        } else {
            false
        }
    }

    fn apply_move(&mut self, ops: Vec<EditOp>, cursors: Vec<Cursor>, up: bool) {
        let changes = selected_line_ranges(&self.buffer, &self.cursors)
            .into_iter()
            .rev()
            .filter_map(|(start, end)| {
                if up {
                    Some(RowChange::Rotate { first: start.checked_sub(1)?, last: end, up })
                } else {
                    (end + 1 < self.buffer.len_lines()).then_some(RowChange::Rotate {
                        first: start,
                        last: end + 1,
                        up,
                    })
                }
            })
            .collect();
        self.apply_with_rows(ops, cursors, EditGroup::Command, Some(changes));
    }

    /// Copies selected lines above the originals, keeping selections on the copies.
    pub fn duplicate_lines_up(&mut self) {
        self.duplicate_lines(true);
    }

    /// Copies selected lines below the originals, moving selections to the copies.
    pub fn duplicate_lines_down(&mut self) {
        self.duplicate_lines(false);
    }

    fn duplicate_lines(&mut self, up: bool) {
        let ranges = selected_line_ranges(&self.buffer, &self.cursors);
        let (ops, cursors) = build_duplicate_lines_ops(&self.buffer, &self.cursors, &ranges, up);
        // A copy must not inherit the original's breakpoint. On an empty
        // final row, both directions insert at exactly the same character.
        let changes = ranges
            .into_iter()
            .rev()
            .map(|(first, last)| RowChange::Shift {
                at: if up { first } else { last + 1 },
                count: last - first + 1,
                insert: true,
                hidden: Vec::new(),
            })
            .collect();
        self.apply_with_rows(ops, cursors, EditGroup::Command, Some(changes));
    }

    /// Deletes all lines covered by the active cursor(s) (`Ctrl+Shift+K`).
    pub fn delete_lines(&mut self) {
        let (ops, new_cursors) = build_delete_lines_ops(&self.buffer, &self.cursors);
        if !ops.is_empty() {
            let changes = selected_line_ranges(&self.buffer, &self.cursors)
                .into_iter()
                .rev()
                .map(|(first, last)| RowChange::delete(first, last))
                .collect();
            self.apply_with_rows(ops, new_cursors, EditGroup::Command, Some(changes));
        }
    }

    /// Selects the entire current line (including trailing newline when present).
    /// Calling again extends the selection through the next line (`Ctrl+L`).
    pub fn select_line(&mut self) {
        let total_lines = self.buffer.len_lines();
        let mut next_cursors = Vec::with_capacity(self.cursors.len());
        for c in &self.cursors {
            let start_pos = self.buffer.char_to_pos(c.start());
            let end_pos = self.buffer.char_to_pos(c.end());
            let sel_start = self.buffer.line_to_char(start_pos.line);
            let sel_end = if end_pos.line + 1 < total_lines {
                self.buffer.line_to_char(end_pos.line + 1)
            } else {
                self.buffer.len_chars()
            };
            next_cursors.push(Cursor::selection(sel_start, sel_end));
        }
        self.cursors = next_cursors;
        normalize_cursors(&mut self.cursors, &self.buffer);
        self.history.break_coalesce();
    }

    /// Inserts an indented blank line immediately below the active line(s) (`Ctrl+Enter`).
    pub fn insert_line_below(&mut self) {
        let ending = self.buffer.line_ending().as_str();
        let ranges = selected_line_ranges(&self.buffer, &self.cursors);
        let mut ops = Vec::with_capacity(ranges.len());
        let mut new_cursors = Vec::with_capacity(ranges.len());
        let mut deltas = Vec::with_capacity(ranges.len());

        for &(_, end_line) in ranges.iter().rev() {
            let indent = line_leading_indent(&self.buffer, end_line);
            let insert_at =
                self.buffer.line_to_char(end_line) + self.buffer.line_len_chars(end_line);
            let inserted = format!("{ending}{indent}");
            let len = inserted.chars().count();
            ops.push(EditOp::insert(insert_at, inserted));
            new_cursors.push(Cursor::collapsed(insert_at + len));
            deltas.push(len as isize);
        }

        deltas.reverse();
        new_cursors.reverse();
        let mut cumulative: isize = 0;
        for (idx, delta) in deltas.iter().enumerate() {
            new_cursors[idx].anchor =
                (new_cursors[idx].anchor as isize + cumulative).max(0) as usize;
            new_cursors[idx].head = (new_cursors[idx].head as isize + cumulative).max(0) as usize;
            cumulative += *delta;
        }
        self.apply_ops(ops, new_cursors, EditGroup::Command);
    }

    /// Inserts an indented blank line immediately above the active line(s) (`Ctrl+Shift+Enter`).
    pub fn insert_line_above(&mut self) {
        let ending = self.buffer.line_ending().as_str();
        let ranges = selected_line_ranges(&self.buffer, &self.cursors);
        let mut ops = Vec::with_capacity(ranges.len());
        let mut new_cursors = Vec::with_capacity(ranges.len());
        let mut deltas = Vec::with_capacity(ranges.len());

        for &(start_line, _) in ranges.iter().rev() {
            let indent = line_leading_indent(&self.buffer, start_line);
            let indent_len = indent.chars().count();
            let insert_at = self.buffer.line_to_char(start_line);
            let inserted = format!("{indent}{ending}");
            let len = inserted.chars().count();
            ops.push(EditOp::insert(insert_at, inserted));
            new_cursors.push(Cursor::collapsed(insert_at + indent_len));
            deltas.push(len as isize);
        }

        deltas.reverse();
        new_cursors.reverse();
        let mut cumulative: isize = 0;
        for (idx, delta) in deltas.iter().enumerate() {
            new_cursors[idx].anchor =
                (new_cursors[idx].anchor as isize + cumulative).max(0) as usize;
            new_cursors[idx].head = (new_cursors[idx].head as isize + cumulative).max(0) as usize;
            cumulative += *delta;
        }
        self.apply_ops(ops, new_cursors, EditGroup::Command);
    }

    /// Joins selected lines (or current and next line) with a single space (`Ctrl+J` / Join Lines).
    pub fn join_lines(&mut self) {
        let (ops, new_cursors) = build_join_lines_ops(&self.buffer, &self.cursors);
        if !ops.is_empty() {
            self.apply_ops(ops, new_cursors, EditGroup::Command);
        }
    }

    /// Transforms selected text (or word under caret) to upper, lower, or title case.
    pub fn transform_case(&mut self, transform: CaseTransform) {
        let (ops, new_cursors) = build_transform_case_ops(&self.buffer, &self.cursors, transform);
        if !ops.is_empty() {
            self.apply_ops(ops, new_cursors, EditGroup::Command);
        }
    }

    /// Toggles block comments (`/* ... */` or `<!-- ... -->`) using language delimiters (`Shift+Alt+A`).
    pub fn toggle_block_comment(&mut self) -> bool {
        let Some((open, close)) = self.language.block_comment_delimiters() else {
            return false;
        };
        let (ops, new_cursors) =
            build_toggle_block_comment_ops(&self.buffer, &self.cursors, open, close);
        if !ops.is_empty() {
            self.apply_ops(ops, new_cursors, EditGroup::Command);
        }
        true
    }

    /// Serialize a prospective save without changing the live document on failure.
    /// Copy only the rope when an edit is needed, keeping undo history, cursors
    /// and the LSP journal untouched until the writer confirms the replacement.
    pub fn write_with_save_rules<T, E>(
        &mut self,
        trim_trailing: bool,
        insert_final_newline: bool,
        write: impl FnOnce(&[u8]) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let Some((ops, cursors)) = self.save_whitespace_edit(trim_trailing, insert_final_newline)
        else {
            return write(&self.to_save_bytes());
        };
        let mut buffer = self.buffer.clone();
        for op in &ops {
            op.apply(&mut buffer);
        }
        let result = write(&self.serialize_buffer(&buffer))?;
        self.apply_ops(ops, cursors, EditGroup::Command);
        Ok(result)
    }

    /// Applies VS Code save whitespace rules (`files.trimTrailingWhitespace` and
    /// `files.insertFinalNewline`) as a single undoable edit. Returns `true` if modified.
    pub fn apply_save_whitespace_rules(
        &mut self,
        trim_trailing: bool,
        insert_final_newline: bool,
    ) -> bool {
        let Some((ops, cursors)) = self.save_whitespace_edit(trim_trailing, insert_final_newline)
        else {
            return false;
        };
        self.apply_ops(ops, cursors, EditGroup::Command);
        true
    }

    fn save_whitespace_edit(
        &self,
        trim_trailing: bool,
        insert_final_newline: bool,
    ) -> Option<(Vec<EditOp>, Vec<Cursor>)> {
        if !trim_trailing && !insert_final_newline {
            return None;
        }
        let ending = self.buffer.line_ending().as_str();
        let mut ops = Vec::new();
        let mut removed_before_line: Vec<(usize, usize, usize)> = Vec::new(); // (line, new_end_col, removed_len)

        if trim_trailing {
            let total_lines = self.buffer.len_lines();
            for line in (0..total_lines).rev() {
                let content = self.buffer.line_content(line);
                let trimmed = content.trim_end_matches([' ', '\t']);
                let trimmed_chars = trimmed.chars().count();
                let full_chars = content.chars().count();
                if trimmed_chars < full_chars {
                    let start = self.buffer.line_to_char(line) + trimmed_chars;
                    let removed =
                        self.buffer.slice_chars(start, start + (full_chars - trimmed_chars));
                    ops.push(EditOp::delete(start, removed));
                    removed_before_line.push((line, trimmed_chars, full_chars - trimmed_chars));
                }
            }
        }

        // Check whether the buffer will end with a newline after trimming.
        let total_trimmed: usize = removed_before_line.iter().map(|&(_, _, len)| len).sum();
        let adjusted_len = self.buffer.len_chars().saturating_sub(total_trimmed);
        let needs_final_newline = if insert_final_newline && adjusted_len > 0 {
            let last_line = self.buffer.len_lines().saturating_sub(1);
            let last_ending = self.buffer.line_ending_of(last_line);
            let last_content = self.buffer.line_content(last_line);
            let last_trimmed_non_empty = if trim_trailing {
                !last_content.trim_end_matches([' ', '\t']).is_empty()
            } else {
                !last_content.is_empty()
            };
            // If the last line becomes empty after trimming and there is a previous
            // line, ropey guarantees the previous line ends with a line terminator.
            last_trimmed_non_empty && last_ending.is_empty()
        } else {
            false
        };
        if needs_final_newline {
            ops.push(EditOp::insert(adjusted_len, ending));
        }

        if ops.is_empty() {
            return None;
        }

        removed_before_line.reverse();
        let new_cursors = self
            .cursors
            .iter()
            .map(|c| {
                let adjust = |idx: usize| -> usize {
                    let pos = self.buffer.char_to_pos(idx);
                    let mut delta = 0usize;
                    for &(line, new_end_col, rem) in &removed_before_line {
                        if line < pos.line {
                            delta += rem;
                        } else if line == pos.line && pos.character > new_end_col {
                            delta += (pos.character - new_end_col).min(rem);
                        }
                    }
                    idx.saturating_sub(delta)
                };
                Cursor {
                    anchor: adjust(c.anchor),
                    head: adjust(c.head),
                    preferred_col: c.preferred_col,
                }
            })
            .collect();

        Some((ops, new_cursors))
    }

    /// Moves cursors left by one char (or one word if `word` is true).
    pub fn move_left(&mut self, extend: bool, word: bool) {
        for c in &mut self.cursors {
            let next_head = if !extend && !c.is_collapsed() && !word {
                c.start()
            } else if word {
                prev_word_boundary(&self.buffer, c.head)
            } else if c.head > 0
                && self.buffer.char_at(c.head - 1) == Some('\n')
                && c.head >= 2
                && self.buffer.char_at(c.head - 2) == Some('\r')
            {
                c.head - 2
            } else {
                c.head.saturating_sub(1)
            };
            c.head = next_head;
            if !extend {
                c.anchor = next_head;
            }
            c.preferred_col = None;
        }
        normalize_cursors(&mut self.cursors, &self.buffer);
        self.history.break_coalesce();
    }

    /// Moves cursors right by one char (or one word if `word` is true).
    pub fn move_right(&mut self, extend: bool, word: bool) {
        let len = self.buffer.len_chars();
        for c in &mut self.cursors {
            let next_head = if !extend && !c.is_collapsed() && !word {
                c.end()
            } else if word {
                next_word_boundary(&self.buffer, c.head)
            } else if self.buffer.char_at(c.head) == Some('\r')
                && self.buffer.char_at(c.head + 1) == Some('\n')
            {
                (c.head + 2).min(len)
            } else {
                (c.head + 1).min(len)
            };
            c.head = next_head;
            if !extend {
                c.anchor = next_head;
            }
            c.preferred_col = None;
        }
        normalize_cursors(&mut self.cursors, &self.buffer);
        self.history.break_coalesce();
    }

    /// Move each caret to a logical boundary. Home alternates between the
    /// indentation and column zero. The newline belongs to neither endpoint.
    pub fn move_to_boundary(&mut self, boundary: CursorBoundary, extend: bool) {
        let buffer = &self.buffer;
        for cursor in &mut self.cursors {
            let target = match boundary {
                CursorBoundary::DocumentStart => 0,
                CursorBoundary::DocumentEnd => buffer.len_chars(),
                CursorBoundary::LineEnd => {
                    let line = buffer.char_to_line(cursor.head);
                    buffer.line_to_char(line) + buffer.line_len_chars(line)
                }
                CursorBoundary::LineStart => {
                    let line = buffer.char_to_line(cursor.head);
                    let start = buffer.line_to_char(line);
                    let indent = buffer.line_slice(line).map_or(0, |slice| {
                        slice.chars().take_while(|ch| matches!(ch, ' ' | '\t')).count()
                    });
                    if cursor.head == start + indent || indent == buffer.line_len_chars(line) {
                        start
                    } else {
                        start + indent
                    }
                }
            };
            if !extend {
                cursor.anchor = target;
            }
            cursor.head = target;
            cursor.preferred_col = None;
        }
        normalize_cursors(&mut self.cursors, buffer);
        self.history.break_coalesce();
    }

    /// Moves cursors vertically by `line_delta` lines while preserving preferred column.
    pub fn move_vertical(&mut self, line_delta: isize, extend: bool) {
        let last_line = self.buffer.len_lines().saturating_sub(1);
        for c in &mut self.cursors {
            let pos = self.buffer.char_to_pos(c.head);
            let pref = c.preferred_col.unwrap_or(pos.character);
            let target_line =
                (pos.line as isize + line_delta).clamp(0, last_line as isize) as usize;
            let target_col = pref.min(self.buffer.line_len_chars(target_line));
            let next_head = self.buffer.pos_to_char(Position::new(target_line, target_col));
            c.head = next_head;
            if !extend {
                c.anchor = next_head;
            }
            c.preferred_col = Some(pref);
        }
        normalize_cursors(&mut self.cursors, &self.buffer);
        self.history.break_coalesce();
    }

    /// Undoes the last transaction. Returns `true` if state changed.
    pub fn undo(&mut self) -> bool {
        if let Some((restore, edits, journal)) = self.history.undo_with_edits(&mut self.buffer) {
            self.history.replay_rows(&mut self.breakpoints, true);
            self.breakpoints.truncate(self.buffer.len_lines());
            self.pending_syntax_edits.extend(edits);
            self.journal.extend(journal);
            self.cursors = restore;
            normalize_cursors(&mut self.cursors, &self.buffer);
            self.version += 1;
            true
        } else {
            false
        }
    }

    /// Redoes the last undone transaction. Returns `true` if state changed.
    pub fn redo(&mut self) -> bool {
        if let Some((restore, edits, journal)) = self.history.redo_with_edits(&mut self.buffer) {
            self.history.replay_rows(&mut self.breakpoints, false);
            self.breakpoints.truncate(self.buffer.len_lines());
            self.pending_syntax_edits.extend(edits);
            self.journal.extend(journal);
            self.cursors = restore;
            normalize_cursors(&mut self.cursors, &self.buffer);
            self.version += 1;
            true
        } else {
            false
        }
    }

    /// Finds all matches for `options`.
    pub fn find_matches(&self, options: &FindOptions) -> Result<Vec<FindMatch>> {
        FindEngine::find_all(&self.buffer, options)
    }

    /// Replaces one match as an undoable transaction.
    pub fn replace_one(
        &mut self,
        options: &FindOptions,
        found_match: &FindMatch,
        replacement: &str,
    ) -> Result<bool> {
        if let Some(op) =
            FindEngine::build_replace_one_op(&self.buffer, options, found_match, replacement)?
        {
            let new_end = op.start_char + op.new_text.chars().count();
            self.apply_ops(vec![op], vec![Cursor::collapsed(new_end)], EditGroup::Replace);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Replaces all matches as a single undoable transaction. Returns replacement count.
    pub fn replace_all(&mut self, options: &FindOptions, replacement: &str) -> Result<usize> {
        let (ops, count) = FindEngine::build_replace_all_ops(&self.buffer, options, replacement)?;
        if !ops.is_empty() {
            let caret = self.primary_cursor().head;
            self.apply_ops(ops, vec![Cursor::collapsed(caret)], EditGroup::Replace);
        }
        Ok(count)
    }

    /// Replaces the entire buffer content as a single undoable edit (e.g., after LSP format).
    pub fn replace_all_text(&mut self, new_text: &str) {
        let old = self.buffer.text();
        if old == new_text {
            return;
        }
        let target = normalize_line_endings(new_text, self.buffer.line_ending());
        if old == target {
            return;
        }
        let caret = self.primary_cursor().head;
        self.apply_ops(
            vec![EditOp::new(0, old, target)],
            vec![Cursor::collapsed(caret)],
            EditGroup::Command,
        );
    }

    /// Finds the matching bracket pair at or immediately before the primary cursor.
    pub fn matching_bracket(&self) -> Option<BracketMatch> {
        find_matching_bracket(&self.buffer, self.primary_cursor().head)
    }

    /// Computes foldable line ranges for the document.
    pub fn folding_ranges(&self) -> Vec<FoldRange> {
        compute_folding_ranges(&self.buffer, self.language)
    }

    /// Toggles folding state of `header_line`.
    pub fn toggle_fold(&mut self, header_line: usize) {
        if !self.folded_lines.remove(&header_line) {
            self.folded_lines.insert(header_line);
        }
    }

    /// Toggles a breakpoint marker on `line`.
    pub fn toggle_breakpoint(&mut self, line: usize) {
        if !self.breakpoints.remove(&line) {
            self.breakpoints.insert(line);
        }
    }

    /// Remove even markers temporarily hidden by a deleted line.
    pub fn clear_breakpoints(&mut self) {
        self.breakpoints.clear();
        self.history.clear_hidden_breakpoints();
    }

    /// Replaces the document's active diagnostics list.
    pub fn set_diagnostics(&mut self, diagnostics: Vec<Diagnostic>) {
        self.diagnostics = diagnostics;
    }

    /// Replaces the document's active Git diff line markers.
    pub fn set_git_markers(&mut self, markers: BTreeMap<usize, GitDiffMarker>) {
        self.git_markers = markers;
    }

    /// Counts errors and warnings attached to this document.
    pub fn diagnostic_counts(&self) -> (usize, usize) {
        use vsr_core::DiagnosticSeverity;
        let mut errors = 0usize;
        let mut warnings = 0usize;
        for d in &self.diagnostics {
            match d.severity {
                DiagnosticSeverity::Error => errors += 1,
                DiagnosticSeverity::Warning => warnings += 1,
                _ => {}
            }
        }
        (errors, warnings)
    }

    /// Returns the character range matching the full buffer.
    pub fn full_range(&self) -> Range {
        self.buffer.char_range_to_range(0, self.buffer.len_chars())
    }
}

#[cfg(test)]
mod journal_tests {
    use super::*;
    use crate::cursor::Cursor;

    #[test]
    fn journal_captures_single_edit() {
        let mut doc = EditorDocument::from_text(
            DocumentId::new(1),
            None,
            LanguageId::PlainText,
            "hello world",
        );
        doc.set_cursor_position(Position::new(0, 5));
        doc.insert_text("!");

        let journal = doc.take_journal();
        assert_eq!(journal.len(), 1);
        let entry = &journal[0];
        assert_eq!(entry.start_char, 5);
        assert_eq!(entry.old_text, "");
        assert_eq!(entry.new_text, "!");
        assert_eq!(entry.start_pos_utf16.line, 0);
        assert_eq!(entry.start_pos_utf16.character, 5);
        assert_eq!(entry.end_pos_utf16.line, 0);
        assert_eq!(entry.end_pos_utf16.character, 5);
        assert!(!doc.has_journal());
    }

    #[test]
    fn journal_captures_multi_edit_batch() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "abc\ndef");
        // Two cursors for multi-cursor edit
        doc.cursors = vec![Cursor::collapsed(1), Cursor::collapsed(5)];
        doc.insert_text("X");

        let journal = doc.take_journal();
        assert_eq!(journal.len(), 2);
        // First op (applied first, at higher char index due to reverse order)
        assert_eq!(journal[0].start_char, 5);
        assert_eq!(journal[0].new_text, "X");
        // Second op
        assert_eq!(journal[1].start_char, 1);
        assert_eq!(journal[1].new_text, "X");
    }

    #[test]
    fn journal_captures_multibyte_utf16() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "aé😀b");
        // 'a' = 1 UTF-16 unit, 'é' = 1 UTF-16 unit, '😀' = 2 UTF-16 units
        // Insert after 'é' (char index 2, UTF-16 col 2)
        doc.set_cursor_position(Position::new(0, 2));
        doc.insert_text("X");

        let journal = doc.take_journal();
        assert_eq!(journal.len(), 1);
        let entry = &journal[0];
        assert_eq!(entry.start_char, 2);
        // UTF-16 column: 'a' (1) + 'é' (1) = 2
        assert_eq!(entry.start_pos_utf16.character, 2);
        assert_eq!(entry.end_pos_utf16.character, 2);
    }

    #[test]
    fn journal_captures_surrogate_pair_replacement() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "a😀b");
        // Replace '😀' (char indices 1..2, UTF-16 cols 1..3)
        doc.cursors = vec![Cursor::selection(1, 2)];
        doc.insert_text("X");

        let journal = doc.take_journal();
        assert_eq!(journal.len(), 1);
        let entry = &journal[0];
        assert_eq!(entry.start_char, 1);
        assert_eq!(entry.old_text, "😀");
        assert_eq!(entry.new_text, "X");
        // Start: 'a' = 1 UTF-16 unit
        assert_eq!(entry.start_pos_utf16.character, 1);
        // End: 'a' (1) + '😀' (2) = 3 UTF-16 units
        assert_eq!(entry.end_pos_utf16.character, 3);
    }

    #[test]
    fn journal_captures_undo() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "hello");
        doc.set_cursor_position(Position::new(0, 5));
        doc.insert_text("!");
        doc.take_journal(); // drain the insert

        doc.undo();
        let journal = doc.take_journal();
        assert_eq!(journal.len(), 1);
        let entry = &journal[0];
        // Undo removes '!' (inverse of insert)
        assert_eq!(entry.start_char, 5);
        assert_eq!(entry.old_text, "!");
        assert_eq!(entry.new_text, "");
    }

    #[test]
    fn journal_captures_redo() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "hello");
        doc.set_cursor_position(Position::new(0, 5));
        doc.insert_text("!");
        doc.take_journal(); // drain the insert
        doc.undo();
        doc.take_journal(); // drain the undo

        doc.redo();
        let journal = doc.take_journal();
        assert_eq!(journal.len(), 1);
        let entry = &journal[0];
        // Redo re-applies the insert
        assert_eq!(entry.start_char, 5);
        assert_eq!(entry.old_text, "");
        assert_eq!(entry.new_text, "!");
    }

    #[test]
    fn journal_drain_is_empty_after_take() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "test");
        assert!(!doc.has_journal());
        doc.set_cursor_position(Position::new(0, 4));
        doc.insert_text("!");
        assert!(doc.has_journal());
        let journal = doc.take_journal();
        assert_eq!(journal.len(), 1);
        assert!(!doc.has_journal());
        assert!(doc.take_journal().is_empty());
    }

    #[test]
    fn journal_entries_produce_correct_sequential_utf16_ranges() {
        // Simulate a multi-line edit with multibyte characters
        let mut doc = EditorDocument::from_text(
            DocumentId::new(1),
            None,
            LanguageId::PlainText,
            "héllo\nwor😀d",
        );
        // Line 0: "héllo" -> h(1) é(1) l(1) l(1) o(1) = 5 UTF-16 units
        // Line 1: "wor😀d" -> w(1) o(1) r(1) 😀(2) d(1) = 6 UTF-16 units

        // Replace "é" on line 0 (char index 1, UTF-16 col 1..2)
        doc.cursors = vec![Cursor::selection(1, 2)];
        doc.insert_text("e");

        let journal = doc.take_journal();
        assert_eq!(journal.len(), 1);
        let entry = &journal[0];
        assert_eq!(entry.start_pos_utf16.line, 0);
        assert_eq!(entry.start_pos_utf16.character, 1);
        assert_eq!(entry.end_pos_utf16.line, 0);
        assert_eq!(entry.end_pos_utf16.character, 2);
        assert_eq!(entry.old_text, "é");
        assert_eq!(entry.new_text, "e");
    }

    #[test]
    fn journal_captures_newline_insertion_with_correct_utf16() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "abc");
        // Insert newline at position 1 (after 'a')
        doc.set_cursor_position(Position::new(0, 1));
        doc.insert_text("\n");

        let journal = doc.take_journal();
        assert_eq!(journal.len(), 1);
        let entry = &journal[0];
        assert_eq!(entry.start_char, 1);
        assert_eq!(entry.old_text, "");
        assert_eq!(entry.new_text, "\n");
        assert_eq!(entry.start_pos_utf16.line, 0);
        assert_eq!(entry.start_pos_utf16.character, 1);
        assert_eq!(entry.end_pos_utf16.line, 0);
        assert_eq!(entry.end_pos_utf16.character, 1);
    }
}
