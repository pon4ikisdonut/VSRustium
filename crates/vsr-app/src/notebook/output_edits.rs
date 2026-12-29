//! Disjoint output and execution-count edits shared by Clear and Run All.
//! Map byte ranges to editor scalar offsets in one forward pass.
use super::{member_range, MAX_FILE};
use anyhow::{ensure, Result};
use serde_json::Value;
use std::ops::Range;
use vsr_editor::{EditGroup, EditOp, EditorDocument};

pub(super) fn for_reply(object: &str, reply: &Value) -> Option<Vec<(Range<usize>, String)>> {
    let mut changes = Vec::new();
    let mut missing = String::new();
    for field in ["execution_count", "outputs"] {
        let value = reply.get(field)?;
        if let Some(range) = member_range(object, field).ok()? {
            changes.push((range, value.to_string()));
        } else {
            missing.push_str(&format!(",\"{field}\":{value}"));
        }
    }
    if !missing.is_empty() {
        let end = object.len() - 1;
        changes.push((end..end, missing));
    }
    Some(changes)
}

#[derive(Clone)]
pub(super) struct Edits<T> {
    size: usize,
    changes: Vec<Replacement<T>>,
}

#[derive(Clone)]
struct Replacement<T> {
    bytes: Range<usize>,
    value: T,
    before: Range<usize>,
    after: Range<usize>,
}

impl<T: AsRef<str>> Edits<T> {
    pub(super) fn new(text: &str) -> Self {
        Self { size: text.len(), changes: Vec::new() }
    }

    pub(super) fn fits(&self) -> bool {
        self.size <= MAX_FILE
    }

    // Cells arrive in document order. Sort only the direct fields of this cell.
    pub(super) fn append(&mut self, text: &str, start: usize, mut fields: Vec<(Range<usize>, T)>) {
        fields.sort_unstable_by_key(|(range, _)| range.start);
        for (range, value) in fields {
            let bytes = start + range.start..start + range.end;
            let old = &text[bytes.clone()];
            let new = value.as_ref();
            if old == new {
                continue;
            }
            let (from, before, after) = self.changes.last().map_or((0, 0, 0), |previous| {
                (previous.bytes.end, previous.before.end, previous.after.end)
            });
            let gap = text[from..bytes.start].chars().count();
            let before = before + gap;
            let after = after + gap;
            self.size = self.size - old.len() + new.len();
            self.changes.push(Replacement {
                bytes,
                before: before..before + old.chars().count(),
                after: after..after + new.chars().count(),
                value,
            });
        }
    }

    fn position(&self, original: usize, selection_start: bool) -> usize {
        // Move a selected closing brace past an insertion at its left edge.
        // Leave the end of a selection immediately before that brace alone.
        let i = self.changes.partition_point(|change| {
            change.before.start < original
                || (selection_start && change.before.is_empty() && change.before.start == original)
        });
        if i == 0 {
            return original;
        }
        let change = &self.changes[i - 1];
        if original >= change.before.end {
            return change.after.end + (original - change.before.end);
        }
        // Keep relative positions inside a replaced value, clamped to its end.
        change.after.start + (original - change.before.start).min(change.after.len())
    }

    pub(super) fn apply(&self, text: &str, doc: &mut EditorDocument) -> Result<()> {
        ensure!(text == doc.buffer.text(), "Notebook changed. Cannot apply output edits.");
        ensure!(self.fits(), "Notebook too large");
        if self.changes.is_empty() {
            return Ok(());
        }
        let mut cursors = doc.cursors.clone();
        for cursor in &mut cursors {
            let (anchor, head) = (cursor.anchor, cursor.head);
            cursor.anchor = self.position(anchor, anchor < head);
            cursor.head = self.position(head, head < anchor);
        }
        let ops = self
            .changes
            .iter()
            .rev()
            .map(|change| {
                EditOp::new(change.before.start, &text[change.bytes.clone()], change.value.as_ref())
            })
            .collect();
        doc.apply_ops(ops, cursors, EditGroup::Command);
        Ok(())
    }
}

impl Edits<String> {
    pub(super) fn keep_reply(&mut self, text: &str, cell: Range<usize>, reply: &Value) -> bool {
        let Some(fields) = for_reply(&text[cell.clone()], reply) else { return false };
        let count = self.changes.len();
        let size = self.size;
        self.append(text, cell.start, fields);
        if !self.fits() {
            // Earlier replies can still be applied after an oversized result.
            self.changes.truncate(count);
            self.size = size;
            return false;
        }
        true
    }
}
