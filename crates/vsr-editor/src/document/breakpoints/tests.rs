use super::*;
use crate::EditorDocument;
use vsr_core::{DocumentId, LanguageId, Position};

fn fixture() -> EditorDocument {
    let mut doc =
        EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Python, "α\r\nβ\r\nγ\r\nδ");
    doc.breakpoints.insert(0);
    doc.breakpoints.set(1, Breakpoint::Condition("x == 2".into()));
    doc.breakpoints.set(2, Breakpoint::Log("value {x}".into()));
    doc.breakpoints.set(3, Breakpoint::HitCount(NonZeroU32::new(5).expect("positive")));
    doc
}

#[test]
fn moving_lines_and_undo_preserve_each_kind_including_the_displaced_neighbor() {
    let mut doc = fixture();
    let original = doc.breakpoints.clone();
    doc.set_selection(Position::new(1, 0), Position::new(2, 1));
    assert!(doc.move_lines_up());
    assert_eq!(doc.buffer.line_content(0), "β");
    for (to, from) in [(0, 1), (1, 2), (2, 0), (3, 3)] {
        assert_eq!(doc.breakpoints.get(to), original.get(from));
    }
    let moved = doc.breakpoints.clone();
    assert!(doc.undo());
    assert_eq!(doc.breakpoints, original);
    assert!(doc.redo());
    assert_eq!(doc.breakpoints, moved);
    assert!(doc.move_lines_down());
    assert_eq!(doc.breakpoints, original);
    doc.set_cursor_position(Position::new(1, 0));
    doc.insert_line_above();
    assert_eq!(doc.breakpoints.get(2), original.get(1));
    assert!(doc.undo());
    assert_eq!(doc.breakpoints, original);
}

#[test]
fn deleted_lines_restore_their_markers_without_reviving_explicit_removals() {
    let mut doc = fixture();
    let original = doc.breakpoints.clone();
    doc.set_cursor_position(Position::new(1, 0));
    doc.delete_lines();
    assert_eq!(doc.breakpoints.get(1), original.get(2));
    assert_eq!(doc.breakpoints.get(2), original.get(3));
    assert!(doc.undo());
    assert_eq!(doc.breakpoints, original);
    // A marker changed after undo is the one that must be restored next time.
    doc.breakpoints.set(1, Breakpoint::Log("changed".into()));
    assert!(doc.redo());
    doc.toggle_breakpoint(1);
    assert!(doc.undo());
    assert_eq!(doc.breakpoints.get(1), Some(&Breakpoint::Log("changed".into())));
    assert!(!doc.breakpoints.contains(&2));
    doc.set_cursor_position(Position::new(3, 0));
    doc.delete_lines();
    assert_eq!(doc.breakpoints.len(), 2);
    doc.clear_breakpoints();
    assert!(doc.undo());
    assert!(doc.breakpoints.is_empty());
}

#[test]
fn generic_edits_are_reversible_and_f9_has_no_leftover_condition() {
    let mut doc = fixture();
    doc.toggle_breakpoint(1);
    doc.toggle_breakpoint(1);
    assert_eq!(doc.breakpoints.get(1), Some(&Breakpoint::Line));
    let original = doc.breakpoints.clone();
    doc.set_cursor_position(Position::new(1, 0));
    doc.paste_text("one\ntwo\n");
    assert_eq!(doc.breakpoints.get(4), original.get(2));
    doc.breakpoints.set(2, Breakpoint::Condition("new".into()));
    assert!(doc.undo());
    assert_eq!(doc.breakpoints, original);
    assert!(doc.redo());
    assert_eq!(doc.breakpoints.get(2), Some(&Breakpoint::Condition("new".into())));
}

#[test]
fn saved_projection_handles_delete_undo_redo_and_abandoned_branches_without_mutation() {
    let mut doc = fixture();
    let original = doc.breakpoints.clone();
    doc.set_cursor_position(Position::new(1, 0));
    doc.delete_lines();
    let deleted = doc.breakpoints.clone();
    let saved = doc.history.breakpoints_at_save(&doc.breakpoints, true).expect("saved revision");
    assert_eq!(saved.points, original);
    assert_eq!(saved.links, [(0, 0), (1, 2), (2, 3)]);
    assert_eq!(doc.breakpoints, deleted);
    doc.mark_saved();
    assert!(doc.undo());
    let saved = doc.history.breakpoints_at_save(&doc.breakpoints, true).expect("saved revision");
    assert_eq!(saved.points, deleted);
    assert_eq!(saved.links, [(0, 0), (2, 1), (3, 2)]);
    assert_eq!(doc.breakpoints, original);
    assert!(doc.redo());
    assert_eq!(doc.breakpoints, deleted);
    assert!(doc.undo());
    doc.insert_line_above();
    assert!(doc.history.breakpoints_at_save(&doc.breakpoints, true).is_none());
}

#[test]
fn restored_code_never_becomes_enabled_by_a_move_undo_or_redo() {
    let mut doc = fixture();
    doc.set_cursor_position(Position::new(1, 0));
    doc.delete_lines();
    doc.history.review_hidden_breakpoints();
    doc.breakpoints.require_review();
    assert!(doc.undo());
    assert_eq!(doc.breakpoints.get(1), Some(&Breakpoint::PendingCondition("x == 2".into())));
    assert_eq!(doc.breakpoints.get(2), Some(&Breakpoint::PendingLog("value {x}".into())));
    doc.insert_line_above();
    assert!(doc.breakpoints.get(2).is_some_and(Breakpoint::needs_review));
    assert!(doc.undo());
    assert!(doc.redo());
    assert!(doc.breakpoints.get(2).is_some_and(Breakpoint::needs_review));
    doc.clear_breakpoints();
    assert!(doc.undo());
    assert!(doc.breakpoints.is_empty());
}
