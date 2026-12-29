//! UTF-16 offsets are measured in the exact snapshot sent to Node. Keep
//! every edit in those coordinates until the complete batch is checked.
use super::MAX_EDITOR_BYTES;
use anyhow::{ensure, Result};
use serde::de::{self, Deserialize, Deserializer, SeqAccess, Visitor};
use vsr_editor::{normalize_line_endings, EditGroup, EditOp, EditorDocument, TextBuffer};

mod show;
mod snippet;
pub(super) use show::Show;
pub(super) use snippet::Inserted;

pub(super) const LIMIT: usize = 512;

fn inside_crlf(buffer: &TextBuffer, at: usize) -> bool {
    at > 0 && buffer.char_at(at - 1) == Some('\r') && buffer.char_at(at) == Some('\n')
}

fn boundary(buffer: &TextBuffer, at: usize) -> Result<()> {
    ensure!(
        at <= buffer.len_chars() && !inside_crlf(buffer, at),
        "Invalid editor offset or split CRLF"
    );
    Ok(())
}

pub(super) fn selections(doc: &EditorDocument) -> Result<Vec<(usize, usize)>> {
    ensure!(
        (1..=LIMIT).contains(&doc.cursors.len()),
        "Extension commands require 1 to 512 selections"
    );
    let offset = |at| -> Result<usize> {
        boundary(&doc.buffer, at)?;
        Ok(doc.buffer.rope().char_to_utf16_cu(at))
    };
    doc.cursors.iter().map(|c| Ok((offset(c.anchor)?, offset(c.head)?))).collect()
}

fn scalar(buffer: &TextBuffer, units: usize) -> Result<usize> {
    let rope = buffer.rope();
    ensure!(units <= rope.len_utf16_cu(), "Extension edit outside the document");
    let at = rope.utf16_cu_to_char(units);
    ensure!(rope.char_to_utf16_cu(at) == units, "Extension edit splits a UTF-16 character");
    boundary(buffer, at)?;
    Ok(at)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Edit {
    // Historical activation payloads do not include the additional selections.
    Text(String),
    Changes(Vec<(usize, usize, String)>),
}

// Bound the list during deserialization, before allocating a vector for an
// entire (up to 16 MiB) IPC record.
impl<'de> Deserialize<'de> for Edit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Reader;
        impl<'de> Visitor<'de> for Reader {
            type Value = Edit;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("editor text or a bounded list of editor changes")
            }
            fn visit_str<E: de::Error>(self, text: &str) -> Result<Edit, E> {
                Ok(Edit::Text(text.to_owned()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Edit, A::Error> {
                let mut changes = Vec::new();
                while let Some(change) = seq.next_element()? {
                    if changes.len() == LIMIT {
                        return Err(de::Error::custom("Extension edit exceeds 512 changes"));
                    }
                    changes.push(change);
                }
                Ok(Edit::Changes(changes))
            }
        }
        deserializer.deserialize_any(Reader)
    }
}

impl Edit {
    pub(super) fn apply(self, doc: &mut EditorDocument, activation: bool) -> Result<()> {
        let changes = match self {
            Self::Text(text) if activation => {
                ensure!(text.len() <= MAX_EDITOR_BYTES, "Extension result exceeds 2 MiB");
                if text == doc.buffer.text() {
                    return Ok(());
                }
                ensure!(
                    normalize_line_endings(&text, doc.buffer.line_ending()).len()
                        <= MAX_EDITOR_BYTES,
                    "Extension result exceeds 2 MiB"
                );
                doc.replace_all_text(&text);
                return Ok(());
            }
            Self::Changes(changes) if !activation => changes,
            _ => anyhow::bail!("Unexpected extension edit format"),
        };
        ensure!((1..=LIMIT).contains(&changes.len()), "Invalid extension edit count");
        let buffer = &doc.buffer;
        let mut previous = 0;
        let mut raw = 0;
        let mut removed = 0;
        let mut added = 0;
        let mut ops = Vec::with_capacity(changes.len());
        for (a, b, text) in changes {
            // Count even unchanged ranges and CRLF that will shrink to LF.
            raw += text.len();
            ensure!(raw <= MAX_EDITOR_BYTES, "Extension edit exceeds 2 MiB");
            ensure!(previous <= a && a <= b, "Overlapping or unordered extension edits");
            previous = b;
            let start = scalar(buffer, a)?;
            let end = scalar(buffer, b)?;
            let old = buffer.slice_chars(start, end);
            if old == text {
                continue;
            }
            let text = normalize_line_endings(&text, buffer.line_ending());
            if old != text {
                removed += old.len();
                added += text.len();
                ensure!(added <= MAX_EDITOR_BYTES, "Extension edit exceeds 2 MiB");
                ops.push(EditOp::new(start, old, text));
            }
        }
        ensure!(
            buffer.len_bytes() - removed + added <= MAX_EDITOR_BYTES,
            "Extension result exceeds 2 MiB"
        );
        if ops.is_empty() {
            return Ok(());
        }
        // Reverse the entire stable sequence, including inserts sharing an
        // offset. Repeated inserts then appear in the callback's original order.
        ops.reverse();
        let mut cursors = doc.cursors.clone();
        for op in &ops {
            let start = op.start_char;
            let end = start + op.old_text.chars().count();
            let next = start + op.new_text.chars().count();
            let moved = |pos: usize, upper: bool| {
                if pos < start || (pos == start && (start != end || upper)) {
                    pos
                } else {
                    next + pos.saturating_sub(end)
                }
            };
            for cursor in &mut cursors {
                let (anchor, head) = (cursor.anchor, cursor.head);
                cursor.anchor = moved(anchor, anchor > head);
                cursor.head = moved(head, head > anchor);
            }
        }
        // Deleting the text between a lone CR and LF can put a remapped
        // cursor inside a new CRLF. Only edits after lone CR need a preview:
        // replacements are normalized and never end in a standalone CR.
        if ops.iter().any(|op| op.start_char > 0 && buffer.char_at(op.start_char - 1) == Some('\r'))
        {
            let mut preview = buffer.clone();
            for op in &ops {
                op.apply(&mut preview);
            }
            for cursor in &mut cursors {
                for pos in [&mut cursor.anchor, &mut cursor.head] {
                    if inside_crlf(&preview, *pos) {
                        *pos -= 1; // Match document.positionAt inside CRLF.
                    }
                }
            }
        }
        doc.apply_ops(ops, cursors, EditGroup::Command);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
