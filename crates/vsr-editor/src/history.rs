//! Transaction-based undo/redo history with typing-burst coalescing and dirty tracking.

use std::time::{Duration, Instant};

use crate::buffer::{LineEnding, TextBuffer};
use crate::cursor::Cursor;
use crate::document::{breakpoints::RowChange, Breakpoints};

/// Marker positions as of the last save. Optional links pair a draft marker
/// with its exact zero-based disk row for the next hot-exit recovery.
#[derive(Default)]
pub struct SavedBreakpoints {
    pub points: Breakpoints,
    pub links: Vec<(usize, usize)>,
}

impl SavedBreakpoints {
    fn apply(&mut self, change: &RowChange, reverse: bool) {
        if !self.links.is_empty() {
            change.project(&mut self.links, reverse);
        }
        change.clone().apply(&mut self.points, reverse);
    }
}

/// Maximum number of undo transactions retained by default.
pub const DEFAULT_MAX_HISTORY: usize = 1000;

/// Default window for coalescing consecutive single-character typing edits.
pub const DEFAULT_COALESCE_WINDOW: Duration = Duration::from_millis(500);

/// Classification used to decide whether adjacent transactions coalesce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditGroup {
    /// Single-character insertions from typing.
    Typing,
    /// Single-character deletions (Backspace / Delete).
    Delete,
    /// Clipboard paste operation (never coalesced).
    Paste,
    /// Multi-character or structural editor command (never coalesced).
    Command,
    /// Find/replace operation (never coalesced).
    Replace,
    /// Explicit atomic multi-edit batch (never coalesced).
    Atomic,
    /// Preserve the original storage convention when reverting a conversion.
    LineEnding { from: LineEnding, to: LineEnding },
}

/// One primitive text replacement anchored at a character offset in the buffer
/// *at the moment the op is applied*.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditOp {
    /// Start character index in the buffer.
    pub start_char: usize,
    /// Exact text removed by this operation.
    pub old_text: String,
    /// Exact text inserted by this operation.
    pub new_text: String,
}

impl EditOp {
    /// Creates an edit operation replacing `old_text` at `start_char` with `new_text`.
    pub fn new(
        start_char: usize,
        old_text: impl Into<String>,
        new_text: impl Into<String>,
    ) -> Self {
        Self { start_char, old_text: old_text.into(), new_text: new_text.into() }
    }

    /// Creates an insertion op at `start_char`.
    pub fn insert(start_char: usize, new_text: impl Into<String>) -> Self {
        Self::new(start_char, String::new(), new_text)
    }

    /// Creates a deletion op removing `old_text` starting at `start_char`.
    pub fn delete(start_char: usize, old_text: impl Into<String>) -> Self {
        Self::new(start_char, old_text, String::new())
    }

    /// Returns the inverse operation that undoes this op.
    pub fn inverse(&self) -> Self {
        Self {
            start_char: self.start_char,
            old_text: self.new_text.clone(),
            new_text: self.old_text.clone(),
        }
    }

    /// Applies this operation directly to `buffer` (without line-ending rewriting).
    pub fn apply(&self, buffer: &mut TextBuffer) {
        let old_len = self.old_text.chars().count();
        if old_len > 0 {
            buffer.delete_chars(self.start_char, self.start_char + old_len);
        }
        if !self.new_text.is_empty() {
            buffer.insert_char_raw(self.start_char, &self.new_text);
        }
    }

    /// Applies the inverse of this operation to `buffer`.
    pub fn revert(&self, buffer: &mut TextBuffer) {
        self.inverse().apply(buffer);
    }

    /// Returns true if this op makes no change.
    pub fn is_noop(&self) -> bool {
        self.old_text == self.new_text
    }
}

/// An atomic undoable edit batch storing exact forward ops and cursor snapshots.
#[derive(Debug, Clone)]
pub struct Transaction {
    /// Forward edit operations applied sequentially.
    pub ops: Vec<EditOp>,
    /// Selections immediately before the transaction ran.
    pub selections_before: Vec<Cursor>,
    /// Selections immediately after the transaction ran.
    pub selections_after: Vec<Cursor>,
    /// Coalescing category.
    pub group: EditGroup,
    /// Monotonic revision id produced by this transaction.
    pub revision_before: u64,
    /// Monotonic revision id after this transaction.
    pub revision_after: u64,
    /// Wall-clock monotonic instant when recorded.
    pub timestamp: Instant,
    row_changes: Vec<RowChange>,
}

impl Transaction {
    /// Applies all ops in forward order.
    pub fn apply(&self, buffer: &mut TextBuffer) {
        for op in &self.ops {
            op.apply(buffer);
        }
        if let EditGroup::LineEnding { to, .. } = self.group {
            buffer.restore_line_ending(to);
        }
    }

    /// Reverts all ops in reverse order.
    pub fn revert(&self, buffer: &mut TextBuffer) {
        for op in self.ops.iter().rev() {
            op.revert(buffer);
        }
        if let EditGroup::LineEnding { from, .. } = self.group {
            buffer.restore_line_ending(from);
        }
    }
}

/// Undo/redo stack with dirty state tracked against a saved revision id.
#[derive(Debug, Clone)]
pub struct UndoHistory {
    undo_stack: Vec<Transaction>,
    redo_stack: Vec<Transaction>,
    current_revision: u64,
    saved_revision: u64,
    next_revision_id: u64,
    max_history: usize,
    coalesce_window: Duration,
    coalesce_broken: bool,
}

impl Default for UndoHistory {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_HISTORY, DEFAULT_COALESCE_WINDOW)
    }
}

impl UndoHistory {
    /// Creates an empty undo history with configurable cap and coalescing window.
    pub fn new(max_history: usize, coalesce_window: Duration) -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            current_revision: 0,
            saved_revision: 0,
            next_revision_id: 1,
            max_history: max_history.max(1),
            coalesce_window,
            coalesce_broken: false,
        }
    }

    /// Returns the current buffer revision identifier.
    pub fn current_revision(&self) -> u64 {
        self.current_revision
    }

    /// Returns the revision identifier recorded on the last save.
    pub fn saved_revision(&self) -> u64 {
        self.saved_revision
    }

    /// Returns `true` if the current revision differs from the last saved revision.
    pub fn is_dirty(&self) -> bool {
        self.current_revision != self.saved_revision
    }

    /// Marks the current revision as saved and breaks any active typing burst.
    pub fn mark_saved(&mut self) {
        self.saved_revision = self.current_revision;
        self.coalesce_broken = true;
    }

    /// Breaks coalescing so the next edit always starts a fresh undo step.
    pub fn break_coalesce(&mut self) {
        self.coalesce_broken = true;
    }

    /// Returns `true` if there is at least one transaction to undo.
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Returns `true` if there is at least one transaction to redo.
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Number of transactions currently on the undo stack.
    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    /// Last single replacement after one document edit, including when that
    /// edit joined a typing burst. Undo and multi-operation commands are excluded.
    pub fn last_single_edit(&self, previous_revision: u64) -> Option<&EditOp> {
        let tx = self.undo_stack.last()?;
        if self.coalesce_broken
            || self.current_revision <= previous_revision
            || self.can_redo()
            || (tx.revision_before == previous_revision && tx.ops.len() != 1)
        {
            return None;
        }
        // A typing burst may contain one operation per caret. Snippet mirrors
        // must never treat one of those edits as the whole keystroke.
        if tx.selections_before.len() > 1 || tx.selections_after.len() > 1 {
            return None;
        }
        tx.ops.last()
    }

    /// Join synchronous linked edits to a fresh unsaved transaction.
    pub(crate) fn append_linked_edits(&mut self, ops: &[EditOp]) -> bool {
        if self.can_redo() || !self.is_dirty() || self.coalesce_broken {
            return false;
        }
        let Some(tx) = self.undo_stack.last_mut() else { return false };
        if tx.ops.len() != 1 {
            return false;
        }
        tx.ops.extend_from_slice(ops);
        self.coalesce_broken = true;
        true
    }

    /// Number of transactions currently on the redo stack.
    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Clears all undo/redo entries and marks the current state as clean.
    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.current_revision = 0;
        self.saved_revision = 0;
        self.next_revision_id = 1;
        self.coalesce_broken = false;
    }

    /// Records an already-applied transaction onto the undo stack, clearing redo.
    pub fn push(
        &mut self,
        ops: Vec<EditOp>,
        selections_before: Vec<Cursor>,
        selections_after: Vec<Cursor>,
        group: EditGroup,
        now: Instant,
    ) {
        if ops.is_empty() || ops.iter().all(EditOp::is_noop) {
            return;
        }

        self.redo_stack.clear();
        let revision_before = self.current_revision;
        let revision_after = self.next_revision_id;
        self.next_revision_id += 1;
        self.current_revision = revision_after;

        let can_coalesce = !self.coalesce_broken
            && self.undo_stack.last().is_some_and(|prev| {
                if group == EditGroup::Typing && prev.selections_after != selections_before {
                    return false;
                }
                can_merge_transactions(
                    prev,
                    self.saved_revision,
                    &ops,
                    group,
                    now,
                    self.coalesce_window,
                )
            });

        self.coalesce_broken = false;

        if can_coalesce {
            if let Some(prev) = self.undo_stack.last_mut() {
                prev.ops.extend(ops);
                prev.selections_after = selections_after;
                prev.revision_after = revision_after;
                prev.timestamp = now;
                return;
            }
        }

        if self.undo_stack.len() >= self.max_history {
            self.undo_stack.remove(0);
        }

        self.undo_stack.push(Transaction {
            ops,
            selections_before,
            selections_after,
            group,
            revision_before,
            revision_after,
            timestamp: now,
            row_changes: Vec::new(),
        });
    }

    pub(crate) fn record_rows(&mut self, points: &mut Breakpoints, mut rows: Vec<RowChange>) {
        if rows.is_empty() {
            return;
        }
        if let Some(tx) = self.undo_stack.last_mut() {
            for change in &mut rows {
                change.apply(points, false);
            }
            tx.row_changes.append(&mut rows);
        }
    }

    pub(crate) fn replay_rows(&mut self, points: &mut Breakpoints, reverse: bool) {
        if reverse {
            if let Some(tx) = self.redo_stack.last_mut() {
                for change in tx.row_changes.iter_mut().rev() {
                    change.apply(points, true);
                }
            }
        } else if let Some(tx) = self.undo_stack.last_mut() {
            for change in &mut tx.row_changes {
                change.apply(points, false);
            }
        }
    }

    pub(crate) fn clear_hidden_breakpoints(&mut self) {
        for tx in self.undo_stack.iter_mut().chain(&mut self.redo_stack) {
            for change in &mut tx.row_changes {
                match change {
                    RowChange::Shift { hidden, .. } => hidden.clear(),
                    RowChange::Recovery { points, .. } => points.clear(),
                    RowChange::Rotate { .. } | RowChange::Reorder { .. } => {}
                }
            }
        }
    }

    /// A workspace switch also invalidates expressions hidden by a deletion.
    pub fn review_hidden_breakpoints(&mut self) {
        for tx in self.undo_stack.iter_mut().chain(&mut self.redo_stack) {
            for change in &mut tx.row_changes {
                match change {
                    RowChange::Shift { hidden, .. } => {
                        for (_, point) in hidden {
                            point.require_review();
                        }
                    }
                    RowChange::Recovery { points, .. } => points.require_review(),
                    RowChange::Rotate { .. } | RowChange::Reorder { .. } => {}
                }
            }
        }
    }

    /// Recovering a draft replaces the entire document. The line count delta
    /// alone cannot describe where edits happened before the restart.
    pub fn set_recovery_breakpoints(&mut self, saved: Breakpoints, links: Vec<(usize, usize)>) {
        if let Some(tx) = self.undo_stack.last_mut() {
            tx.row_changes = vec![RowChange::Recovery { points: saved, links: links.into() }];
        }
    }

    /// Replay just the row transforms on shared marker snapshots, never the
    /// text or live history. A new undo branch may no longer reach the save.
    pub fn breakpoints_at_save(
        &self,
        current: &Breakpoints,
        link_draft: bool,
    ) -> Option<SavedBreakpoints> {
        let mut saved = SavedBreakpoints {
            points: current.clone(),
            links: if link_draft {
                current.iter().map(|&line| (line, line)).collect()
            } else {
                Vec::new()
            },
        };
        if !self.is_dirty() {
            return Some(saved);
        }
        if self.current_revision > self.saved_revision {
            for tx in self.undo_stack.iter().rev() {
                for row in tx.row_changes.iter().rev() {
                    saved.apply(row, true);
                }
                if tx.revision_before == self.saved_revision {
                    return Some(saved);
                }
            }
        } else {
            for tx in self.redo_stack.iter().rev() {
                for row in &tx.row_changes {
                    saved.apply(row, false);
                }
                if tx.revision_after == self.saved_revision {
                    return Some(saved);
                }
            }
        }
        None
    }

    /// Undoes the most recent transaction, restoring buffer text and returning the
    /// cursor selections prior to that transaction.
    pub fn undo(&mut self, buffer: &mut TextBuffer) -> Option<Vec<Cursor>> {
        self.undo_with_edits(buffer).map(|(cursors, _, _)| cursors)
    }

    /// Undoes the most recent transaction, invoking `on_op` with the buffer state
    /// right before each reverted op so callers can record exact byte-range deltas.
    ///
    /// Returns `(cursors, pending_syntax_edits, journal_entries)` where
    /// `journal_entries` capture exact edits for LSP incremental `didChange`.
    pub fn undo_with_edits(
        &mut self,
        buffer: &mut TextBuffer,
    ) -> Option<(Vec<Cursor>, Vec<PendingSyntaxEdit>, Vec<JournalEntry>)> {
        let tx = self.undo_stack.pop()?;
        let mut edits = Vec::with_capacity(tx.ops.len());
        let mut journal = Vec::with_capacity(tx.ops.len());
        for op in tx.ops.iter().rev() {
            let inv = op.inverse();
            edits.push(PendingSyntaxEdit::from_op(buffer, &inv));
            journal.push(JournalEntry::from_op(buffer, &inv));
            inv.apply(buffer);
        }
        if let EditGroup::LineEnding { from, .. } = tx.group {
            buffer.restore_line_ending(from);
        }
        self.current_revision = tx.revision_before;
        self.coalesce_broken = true;
        let restore = tx.selections_before.clone();
        self.redo_stack.push(tx);
        Some((restore, edits, journal))
    }

    /// Redoes the most recently undone transaction, re-applying its ops and
    /// returning the cursor selections after that transaction.
    pub fn redo(&mut self, buffer: &mut TextBuffer) -> Option<Vec<Cursor>> {
        self.redo_with_edits(buffer).map(|(cursors, _, _)| cursors)
    }

    /// Redoes the most recently undone transaction while capturing exact
    /// byte-range [`PendingSyntaxEdit`] deltas for incremental tree-sitter reparsing
    /// and [`JournalEntry`] deltas for LSP incremental `didChange`.
    pub fn redo_with_edits(
        &mut self,
        buffer: &mut TextBuffer,
    ) -> Option<(Vec<Cursor>, Vec<PendingSyntaxEdit>, Vec<JournalEntry>)> {
        let tx = self.redo_stack.pop()?;
        let mut edits = Vec::with_capacity(tx.ops.len());
        let mut journal = Vec::with_capacity(tx.ops.len());
        for op in &tx.ops {
            edits.push(PendingSyntaxEdit::from_op(buffer, op));
            journal.push(JournalEntry::from_op(buffer, op));
            op.apply(buffer);
        }
        if let EditGroup::LineEnding { to, .. } = tx.group {
            buffer.restore_line_ending(to);
        }
        self.current_revision = tx.revision_after;
        self.coalesce_broken = true;
        let restore = tx.selections_after.clone();
        self.undo_stack.push(tx);
        Some((restore, edits, journal))
    }
}

/// An exact document edit captured for LSP incremental `didChange` synchronization.
///
/// Captured immediately before the edit is applied to the buffer, so all
/// positions are relative to the document state at that sequential point.
/// This allows constructing LSP incremental changes with correct UTF-16
/// positions without approximating or recomputing edits later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalEntry {
    /// Start character index in the buffer at the time of this edit.
    pub start_char: usize,
    /// Exact text removed by this edit.
    pub old_text: String,
    /// Exact text inserted by this edit.
    pub new_text: String,
    /// A protocol position cannot address the interior of CRLF. If either
    /// endpoint is inexact, send one snapshot for the entire batch.
    pub requires_full_sync: bool,
    /// UTF-16 `(line, character)` start position. Only valid for incremental sync.
    pub start_pos_utf16: vsr_core::Position,
    /// UTF-16 `(line, character)` end position at the time of this edit
    /// (start advanced by `old_text`).
    pub end_pos_utf16: vsr_core::Position,
}

impl JournalEntry {
    /// Captures a journal entry from an `EditOp` against the buffer state
    /// immediately before the op is applied.
    pub fn from_op(buffer: &TextBuffer, op: &EditOp) -> Self {
        let start_char = op.start_char;
        let old_len_chars = op.old_text.chars().count();
        let end_char = start_char + old_len_chars;

        let start = buffer.char_to_lsp(start_char);
        let end = if end_char == start_char { start } else { buffer.char_to_lsp(end_char) };

        Self {
            start_char,
            old_text: op.old_text.clone(),
            new_text: op.new_text.clone(),
            requires_full_sync: start.is_none() || end.is_none(),
            start_pos_utf16: start.unwrap_or_default(),
            end_pos_utf16: end.unwrap_or_default(),
        }
    }
}

/// Byte-accurate edit delta suitable for incremental `tree_sitter::InputEdit`.
///
/// Note: `start_pos`, `old_end_pos`, and `new_end_pos` store zero-based line in
/// `.line` and **UTF-8 byte offset within the line** in `.character` (matching
/// Tree-sitter's `Point { row, column }` contract even on multibyte lines).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingSyntaxEdit {
    /// Start UTF-8 byte offset in the buffer.
    pub start_byte: usize,
    /// Previous exclusive end UTF-8 byte offset before the edit.
    pub old_end_byte: usize,
    /// New exclusive end UTF-8 byte offset after the edit.
    pub new_end_byte: usize,
    /// `(line, byte_col)` start position.
    pub start_pos: vsr_core::Position,
    /// `(line, byte_col)` end position before the edit.
    pub old_end_pos: vsr_core::Position,
    /// `(line, byte_col)` end position after the edit.
    pub new_end_pos: vsr_core::Position,
}

impl PendingSyntaxEdit {
    /// Computes an exact [`PendingSyntaxEdit`] from `op` against the buffer state
    /// **immediately before** `op` is applied.
    pub fn from_op(buffer: &TextBuffer, op: &EditOp) -> Self {
        let start_byte = buffer.char_to_byte(op.start_char);
        let start_pos = buffer.syntax_point(start_byte);
        let old_end_byte = start_byte + op.old_text.len();
        let new_end_byte = start_byte + op.new_text.len();
        let old_end_pos = buffer.syntax_point(old_end_byte);
        let new_end_pos = advance_byte_point(start_pos, &op.new_text);
        Self { start_byte, old_end_byte, new_end_byte, start_pos, old_end_pos, new_end_pos }
    }
}

fn advance_byte_point(start: vsr_core::Position, text: &str) -> vsr_core::Position {
    // Parser points count LF bytes even where the editor sees other breaks.
    let rows = text.matches('\n').count();
    let column =
        text.rfind('\n').map_or(start.character + text.len(), |last| text.len() - last - 1);
    vsr_core::Position::new(start.line + rows, column)
}

fn can_merge_transactions(
    prev: &Transaction,
    saved_revision: u64,
    next_ops: &[EditOp],
    next_group: EditGroup,
    now: Instant,
    window: Duration,
) -> bool {
    if prev.group != next_group {
        return false;
    }
    if prev.revision_after == saved_revision {
        return false;
    }
    if now.saturating_duration_since(prev.timestamp) > window {
        return false;
    }
    if prev.ops.is_empty() || next_ops.is_empty() {
        return false;
    }

    match next_group {
        EditGroup::Typing => {
            // A keystroke may replace several selections with the same
            // character. Check only the boundary between the last two
            // batches. After an edit, later columns have shifted, so compare
            // the new operations with the actual post-edit caret positions.
            let count = next_ops.len();
            if prev.selections_before.len() != count
                || prev.selections_after.len() != count
                || !prev.ops.len().is_multiple_of(count)
            {
                return false;
            }
            let last = &prev.ops[prev.ops.len() - count..];
            // The leftmost operation is last in a right-to-left batch and
            // cannot be shifted by any of the other edits.
            last[count - 1].start_char.checked_add(1) == Some(next_ops[count - 1].start_char)
                && is_typing_key(&last[0].new_text)
                && is_typing_key(&next_ops[0].new_text)
                && last.iter().all(|op| op.new_text == last[0].new_text)
                && next_ops.iter().zip(prev.selections_after.iter().rev()).all(|(op, caret)| {
                    caret.is_collapsed()
                        && op.start_char == caret.head
                        && op.old_text.is_empty()
                        && op.new_text == next_ops[0].new_text
                })
        }
        EditGroup::Delete => {
            if next_ops.len() != 1 {
                return false;
            }
            let Some(last) = prev.ops.last() else {
                return false;
            };
            let next = &next_ops[0];
            if !next.new_text.is_empty() || next.old_text.chars().count() != 1 {
                return false;
            }
            // Backspace deletes backward (start == prev.start - 1) or forward delete (same start).
            next.start_char == last.start_char || next.start_char + 1 == last.start_char
        }
        EditGroup::Paste
        | EditGroup::Command
        | EditGroup::Replace
        | EditGroup::Atomic
        | EditGroup::LineEnding { .. } => false,
    }
}

fn is_typing_key(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some(c), None)
            if !matches!(c, '\r' | '\n' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}')
    )
}
