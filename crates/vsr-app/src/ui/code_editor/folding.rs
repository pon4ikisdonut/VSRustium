//! Collapse cached ranges without hiding a selection or changing buffer text.

use std::sync::Arc;

use egui::{Id, Ui};
use vsr_core::Position;
use vsr_editor::{EditorDocument, FoldRange};

use super::{cached_scan, commands::Action};

// Bound both the command and the number of collapsed headers the viewport
// has to consider when it scrolls past a large number of disjoint ranges.
const MAX_RANGES: usize = 16_384;

pub(super) fn ranges(
    ui: &Ui,
    runtime: &tokio::runtime::Runtime,
    pane: Id,
    doc: &EditorDocument,
) -> Option<Arc<Vec<FoldRange>>> {
    let lang = doc.language;
    let version = Id::new((doc.id, doc.version, lang));
    cached_scan(ui, runtime, pane.with("folds"), version, &doc.buffer, move |buffer| {
        vsr_editor::compute_folding_ranges(buffer, lang)
    })
}

// A gutter click can also fold a block that contains the active caret.
pub(super) fn collapse(
    doc: &mut EditorDocument,
    header: usize,
    end: usize,
) -> Result<(), &'static str> {
    let hides_cursor = doc.cursors.iter().any(|cursor| {
        doc.buffer.char_to_line(cursor.end()) > header
            && doc.buffer.char_to_line(cursor.start()) <= end
    });
    if hides_cursor {
        if doc.cursors.len() != 1 || !doc.primary_cursor().is_collapsed() {
            return Err(
                "Fold would hide a selection or cursor. Place one cursor on the block header.",
            );
        }
        doc.set_cursor_position(Position::new(header, 0));
        doc.scroll.offset_x = 0.;
    }
    doc.folded_lines.insert(header);
    Ok(())
}

pub(super) fn change(
    doc: &mut EditorDocument,
    action: Action,
    ranges: &[FoldRange],
) -> Result<(), &'static str> {
    let cursor = doc.primary_cursor();
    let line = doc.buffer.char_to_line(cursor.head);
    let anchor = doc.buffer.char_to_line(cursor.anchor);
    let hides_selection = |r: &FoldRange| {
        !cursor.is_collapsed() && line.max(anchor) > r.start_line && line.min(anchor) <= r.end_line
    };
    let mut move_to = None;
    if action == Action::FoldAll {
        if ranges.len() > MAX_RANGES {
            return Err("Fold All supports up to 16,384 ranges. Fold one block instead.");
        }
        let mut ends = Vec::new();
        doc.folded_lines.clear();
        for r in ranges {
            if hides_selection(r) {
                continue;
            }
            // Region markers can cross brace ranges. Never let a hidden
            // header extend the body of an earlier fold.
            while ends.last().is_some_and(|&end| end < r.start_line) {
                ends.pop();
            }
            if ends.last().is_some_and(|&end| end < r.end_line) {
                continue;
            }
            ends.push(r.end_line);
            doc.folded_lines.insert(r.start_line);
            if r.start_line < line && line <= r.end_line {
                move_to.get_or_insert(r.start_line);
            }
        }
    } else {
        let n = ranges.partition_point(|r| r.start_line <= line);
        let Some(range) = ranges[..n].iter().rev().take(MAX_RANGES).find(|r| {
            line <= r.end_line
                && (action == Action::Fold || doc.folded_lines.contains(&r.start_line))
        }) else {
            if n > MAX_RANGES {
                return Err("No nearby matching block. Place the cursor on its header.");
            }
            return Ok(());
        };
        if action == Action::Unfold {
            doc.folded_lines.remove(&range.start_line);
        } else {
            collapse(doc, range.start_line, range.end_line)?;
        }
    }
    if let Some(header) = move_to {
        doc.set_cursor_position(Position::new(header, 0));
    }
    Ok(())
}

#[test]
fn folding_limits_and_selection_fail_without_changing_existing_folds() {
    use vsr_core::{DocumentId, LanguageId};
    let mut doc = EditorDocument::from_text(
        DocumentId(1),
        None,
        LanguageId::Python,
        "if x:\n    value\nif y:\n    next",
    );
    let folds = doc.folding_ranges();
    doc.set_selection(Position::new(1, 5), Position::new(1, 1));
    let before = doc.primary_cursor();
    doc.folded_lines.insert(2);
    assert!(change(&mut doc, Action::Fold, &folds).is_err());
    assert!(change(&mut doc, Action::FoldAll, &vec![folds[0]; MAX_RANGES + 1]).is_err());
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [2]);
    assert_eq!(doc.primary_cursor(), before);
}
