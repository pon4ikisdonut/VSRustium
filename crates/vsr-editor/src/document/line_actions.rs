//! Sort or deduplicate complete rows in independent selections.

use super::{Cursor, EditGroup, EditOp, EditorDocument, Result, RowChange, TextBuffer};
use crate::error::EditorError;
use std::collections::HashSet;

/// Sort by Unicode scalar value, or keep the first occurrence of each exact line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineAction {
    SortAscending,
    SortDescending,
    RemoveDuplicates,
}

// Synchronous edits retain the before/after text in both Undo and the LSP
// journal. Limit the combined targets, not the size of the enclosing file.
const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ROWS: usize = 500_000;

impl EditorDocument {
    /// A single empty caret targets the document. Keep even a one-line
    /// selection local so repeating a command on its result stays in scope.
    pub fn transform_lines(&mut self, action: LineAction) -> Result<bool> {
        let buffer = &self.buffer;
        let mut cursors = self.cursors.clone();
        if let [cursor] = cursors.as_mut_slice() {
            if cursor.is_collapsed() {
                *cursor = selection(0, buffer.len_chars(), cursor.is_reversed());
            }
        }
        cursors.sort_by_key(|c| (c.start(), c.end()));
        let mut pending = cursors.as_slice();
        let mut ops = Vec::new();
        let mut changes = Vec::new();
        let mut after = Vec::with_capacity(cursors.len());
        let (mut bytes, mut rows, mut removed) = (0, 0, 0);

        while let Some(&cursor) = pending.first() {
            let first = buffer.char_to_line(cursor.start());
            let mut end = cursor.end();
            let mut last = last_row(buffer, cursor);
            let mut count = 1;
            // Merge only overlapping rows. In particular two adjacent
            // selections must not exchange lines or share a duplicate set.
            while let Some(&next) = pending.get(count) {
                if buffer.char_to_line(next.start()) > last {
                    break;
                }
                last = last.max(last_row(buffer, next));
                end = end.max(next.end());
                count += 1;
            }
            let (block, rest) = pending.split_at(count);
            pending = rest;
            if first < last {
                let start = buffer.line_to_char(first);
                let limit = buffer.line_to_char(last) + buffer.line_len_chars_with_ending(last);
                let size = last - first + 1;
                rows += size;
                bytes += buffer.char_to_byte(limit) - buffer.char_to_byte(start);
                if rows > MAX_ROWS || bytes > MAX_BYTES {
                    return Err(EditorError::LineAction(
                        "Select a smaller range (up to 500,000 lines and 16 MiB per command).",
                    ));
                }
                let slice = buffer.rope().slice(start..limit);
                let old = slice.to_string();
                let mut text = old.as_str();
                let lines = slice
                    .lines()
                    .take(size)
                    .map(|row| {
                        let (line, tail) = text.split_at(row.len_bytes());
                        text = tail;
                        split_ending(line)
                    })
                    .collect::<Vec<_>>();
                let (order, kept) = action.order(&lines);
                let reordered = !order.is_sorted();
                if kept < size || reordered {
                    let prefix_cr = start > 0 && buffer.char_at(start - 1) == Some('\r');
                    let new = render(&lines, &order[..kept], prefix_cr)?;
                    let length = new.chars().count();
                    // A blank last row normally needs its break to remain selected.
                    // Leave a following caret independent when it touches that break.
                    let next_caret =
                        pending.first().is_some_and(|c| c.is_collapsed() && c.head == limit);
                    let include_break = end == limit || lines[order[kept - 1]].0.is_empty();
                    let trailing = if include_break && !next_caret {
                        0
                    } else {
                        lines[size - 1].1.chars().count()
                    };
                    let left = start - removed;
                    after.push(selection(left, left + length - trailing, cursor.is_reversed()));
                    removed += limit - start - length;
                    ops.push(EditOp::new(start, old, new));
                    // Recorded backwards: first permute retained rows to the
                    // front, then delete the tail using ordinary marker Undo.
                    if kept < size {
                        changes.push(RowChange::delete(first + kept, last));
                    }
                    if reordered {
                        changes.push(RowChange::Reorder { first, sources: order.into() });
                    }
                    continue;
                }
            }
            after.extend(block.iter().map(|c| Cursor {
                anchor: c.anchor - removed,
                head: c.head - removed,
                ..*c
            }));
        }
        if ops.is_empty() {
            return Ok(false);
        }
        ops.reverse();
        changes.reverse();
        self.apply_with_rows(ops, after, EditGroup::Command, Some(changes));
        Ok(true)
    }
}

fn selection(start: usize, end: usize, reversed: bool) -> Cursor {
    if reversed {
        Cursor::selection(end, start)
    } else {
        Cursor::selection(start, end)
    }
}

fn last_row(buffer: &TextBuffer, cursor: Cursor) -> usize {
    // At column zero the preceding row owns the last selected character.
    buffer.char_to_line(cursor.end().saturating_sub(1).max(cursor.start()))
}

fn split_ending(line: &str) -> (&str, &str) {
    // Match Ropey's line breaks, including standalone CR and Unicode breaks.
    let body = line
        .strip_suffix("\r\n")
        .or_else(|| {
            line.strip_suffix(['\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'])
        })
        .unwrap_or(line);
    line.split_at(body.len())
}

impl LineAction {
    fn order(self, lines: &[(&str, &str)]) -> (Vec<usize>, usize) {
        let mut order: Vec<_> = (0..lines.len()).collect();
        match self {
            Self::SortAscending => order.sort_by_key(|&i| lines[i].0),
            Self::SortDescending => order.sort_by_key(|&i| std::cmp::Reverse(lines[i].0)),
            Self::RemoveDuplicates => {
                let mut seen = HashSet::new();
                let mut removed = Vec::new();
                order.retain(|&i| {
                    if seen.insert(lines[i].0) {
                        true
                    } else {
                        removed.push(i);
                        false
                    }
                });
                let kept = order.len();
                order.extend(removed);
                return (order, kept);
            }
        }
        (order, lines.len())
    }
}

fn render(lines: &[(&str, &str)], order: &[usize], mut previous_cr: bool) -> Result<String> {
    let mut result = String::new();
    for (row, &source) in order.iter().enumerate() {
        // Keep separators in their original slots when sorting. When deleting
        // duplicates, retain the surviving rows' separators except at the
        // outer boundary, which also preserves an unterminated final line.
        let slot = if row + 1 == order.len() {
            lines.len() - 1
        } else if order.len() == lines.len() {
            row
        } else {
            source
        };
        let body = lines[source].0;
        let ending = lines[slot].1;
        if previous_cr && body.is_empty() && ending == "\n" {
            return Err(EditorError::LineAction(
                "This change would combine separate CR and LF line breaks. Normalize line endings first.",
            ));
        }
        result.push_str(body);
        result.push_str(ending);
        previous_cr = ending == "\r";
    }
    Ok(result)
}
