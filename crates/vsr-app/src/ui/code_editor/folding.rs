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

// The cache is sorted and has one (widest) range per header. Count expanded
// ancestors and equal-end indent blocks too, without recursive stack growth.
fn new_headers<'a>(
    doc: &EditorDocument,
    ranges: impl Iterator<Item = &'a FoldRange>,
    mut wanted: impl FnMut(&FoldRange, usize) -> bool,
) -> Result<Vec<usize>, &'static str> {
    let mut headers = Vec::new();
    let mut ends: Vec<(usize, bool)> = Vec::new();
    for r in ranges {
        // A shared line ("} else {") starts a sibling, not a child. If the
        // previous fold hides that header, still count it for its children.
        let mut hidden_header = false;
        while let Some(&(end, folded)) = ends.last() {
            if end > r.start_line {
                break;
            }
            hidden_header |= folded && end == r.start_line;
            ends.pop();
        }
        // Ignore crossing region markers that would extend a parent fold.
        if ends.last().is_some_and(|&(end, _)| end < r.end_line) {
            continue;
        }
        let folded = doc.folded_lines.contains(&r.start_line);
        let add = !folded && !hidden_header && wanted(r, ends.len() + 1);
        if add {
            // Many disjoint recursive requests must not grow the visible
            // projection's workload without bound. Commit only a full plan.
            if headers.len() + doc.folded_lines.len() >= MAX_RANGES {
                return Err("Too many folded blocks. Unfold some blocks first.");
            }
            headers.push(r.start_line);
        }
        ends.push((r.end_line, folded || add));
    }
    Ok(headers)
}

fn recursive(
    doc: &mut EditorDocument,
    ranges: &[FoldRange],
    unfold: bool,
) -> Result<(), &'static str> {
    let root = &ranges[0];
    let count = ranges.partition_point(|r| r.start_line < root.end_line);
    if count > MAX_RANGES {
        return Err("Recursive folding supports up to 16,384 ranges. Choose a smaller block.");
    }
    let subtree = &ranges[..count];
    if unfold {
        // Also remove contained folds set individually, but leave neighbors
        // crossing the end of this block alone.
        for r in subtree {
            if r.end_line <= root.end_line {
                doc.folded_lines.remove(&r.start_line);
            }
        }
    } else {
        let headers = new_headers(doc, subtree.iter(), |_, _| true)?;
        // Validate the entire selection before adding any child headers.
        collapse(doc, root.start_line, root.end_line)?;
        doc.folded_lines.extend(headers);
    }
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
    if let Action::FoldLevel(level) = action {
        if ranges.len() > MAX_RANGES {
            return Err("Fold Level supports up to 16,384 ranges. Fold one block instead.");
        }
        // Like VS Code, keep the current region open even on its header.
        // Preserve the entire selection as well as folds at other levels.
        let headers = new_headers(doc, ranges.iter(), |r, depth| {
            depth == level && (r.end_line < line.min(anchor) || r.start_line > line.max(anchor))
        })?;
        doc.folded_lines.extend(headers);
    } else if action == Action::FoldAll {
        if ranges.len() > MAX_RANGES {
            return Err("Fold All supports up to 16,384 ranges. Fold one block instead.");
        }
        doc.folded_lines.clear();
        let headers = new_headers(doc, ranges.iter().filter(|r| !hides_selection(r)), |r, _| {
            if r.start_line < line && line <= r.end_line {
                move_to.get_or_insert(r.start_line);
            }
            true
        })?;
        doc.folded_lines.extend(headers);
    } else {
        let n = ranges.partition_point(|r| r.start_line <= line);
        let Some(index) = (n.saturating_sub(MAX_RANGES)..n).rev().find(|&index| {
            let r = &ranges[index];
            line <= r.end_line
                && (action != Action::Unfold || doc.folded_lines.contains(&r.start_line))
        }) else {
            if n > MAX_RANGES {
                return Err("No nearby matching block. Place the cursor on its header.");
            }
            return Ok(());
        };
        let range = &ranges[index];
        if matches!(action, Action::FoldRecursively | Action::UnfoldRecursively) {
            return recursive(doc, &ranges[index..], action == Action::UnfoldRecursively);
        } else if action == Action::Unfold {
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
    assert!(change(&mut doc, Action::FoldRecursively, &folds).is_err());
    assert!(change(&mut doc, Action::FoldAll, &vec![folds[0]; MAX_RANGES + 1]).is_err());
    assert!(change(&mut doc, Action::FoldLevel(1), &vec![folds[0]; MAX_RANGES + 1]).is_err());
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [2]);
    assert_eq!(doc.primary_cursor(), before);
}

#[test]
fn recursive_folding_limits_subtree_work_without_partial_changes() {
    use vsr_core::{DocumentId, LanguageId};
    use vsr_editor::FoldKind;
    let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, "a\nb");
    let mut ranges: Vec<_> = (0..=MAX_RANGES)
        .map(|start_line| FoldRange { start_line, end_line: MAX_RANGES + 1, kind: FoldKind::Block })
        .collect();
    doc.folded_lines.insert(1);
    for action in [Action::FoldRecursively, Action::UnfoldRecursively] {
        assert!(change(&mut doc, action, &ranges).is_err());
        assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [1]);
    }
    // The total file can be large if the chosen subtree is small.
    ranges[0].end_line = 2;
    ranges[1].end_line = 2;
    change(&mut doc, Action::FoldRecursively, &ranges).unwrap();
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [0, 1]);
    change(&mut doc, Action::UnfoldRecursively, &ranges).unwrap();
    assert!(doc.folded_lines.is_empty());
    doc.folded_lines.extend(2..=MAX_RANGES);
    doc.set_cursor_position(Position::new(0, 1));
    assert!(change(&mut doc, Action::FoldRecursively, &ranges).is_err());
    assert_eq!(doc.cursor_position(), Position::new(0, 1));
    assert_eq!(doc.folded_lines.len(), MAX_RANGES - 1);
    assert!(!doc.folded_lines.contains(&0));
}

#[test]
fn folding_levels_count_equal_ends_and_protect_a_reversed_selection() {
    use vsr_core::{DocumentId, LanguageId};
    let text = "if a:\r\n  if b:\r\n    c()\r\nif d:\r\n  if e:\r\n    f()\r\nend";
    let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Python, text);
    let ranges = doc.folding_ranges();
    doc.set_selection(Position::new(2, 6), Position::new(0, 1));
    let original = doc.primary_cursor();
    change(&mut doc, Action::FoldLevel(2), &ranges).unwrap();
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [4]);
    change(&mut doc, Action::FoldLevel(1), &ranges).unwrap();
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [3, 4]);
    assert!(change(&mut doc, Action::FoldRecursively, &ranges).is_err());
    assert_eq!(doc.primary_cursor(), original);
    assert_eq!(doc.buffer.text(), text);
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [3, 4]);
}

#[test]
fn recursive_folding_skips_crossing_regions_and_preserves_a_neighbor() {
    use vsr_core::{DocumentId, LanguageId};
    let text = "fn f() {\n  if a {\n    b();\n  }\n  // #region\n}\n// #endregion\nfn g() {\n}";
    let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, text);
    let ranges = doc.folding_ranges();
    assert_eq!(ranges.len(), 4);
    doc.set_cursor_position(Position::new(0, 4));
    doc.folded_lines.insert(7);
    change(&mut doc, Action::FoldRecursively, &ranges).unwrap();
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [0, 1, 7]);
    assert_eq!(doc.cursor_position(), Position::new(0, 4));
    doc.folded_lines.insert(4);
    change(&mut doc, Action::UnfoldRecursively, &ranges).unwrap();
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [4, 7]);
}

#[test]
fn fold_levels_distinguish_siblings_with_a_shared_closing_line() {
    use vsr_core::{DocumentId, LanguageId};
    let text = "if a {\n  a();\n} else {\n  if b {\n    b();\n  }\n}\nend";
    let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, text);
    let ranges = doc.folding_ranges();
    doc.set_cursor_position(Position::new(1, 0));
    change(&mut doc, Action::FoldLevel(1), &ranges).unwrap();
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [2]);
    change(&mut doc, Action::UnfoldRecursively, &ranges).unwrap();
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [2]);
    doc.folded_lines.clear();
    doc.set_cursor_position(Position::new(7, 0));
    change(&mut doc, Action::FoldLevel(1), &ranges).unwrap();
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [0]);
    change(&mut doc, Action::FoldLevel(2), &ranges).unwrap();
    assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [0, 3]);
}
