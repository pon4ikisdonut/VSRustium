use vsr_core::{DocumentId, LanguageId, Position};
use vsr_editor::document::{Breakpoint, LineAction::*};
use vsr_editor::{Cursor, EditorDocument};

fn document(text: &str) -> EditorDocument {
    EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, text)
}

#[test]
fn line_actions_repeated_dedup_never_expands_a_single_result_to_the_document(
) -> vsr_editor::Result<()> {
    for sep in ["\n", "\r\n"] {
        for at_end in [true, false] {
            let text = ["x", "x", "b", "b"].join(sep);
            for reverse in [true, false] {
                let mut doc = document(&text);
                let from = if at_end { doc.buffer.line_to_char(2) } else { 0 };
                let to = from + 2 + sep.chars().count();
                doc.cursors = vec![if reverse {
                    Cursor::selection(to, from)
                } else {
                    Cursor::selection(from, to)
                }];
                let before = doc.cursors.clone();
                assert!(doc.transform_lines(RemoveDuplicates)?);
                let expected = if at_end { ["x", "x", "b"] } else { ["x", "b", "b"] };
                assert_eq!(doc.buffer.text(), expected.join(sep));
                assert_eq!(doc.primary_cursor().is_reversed(), reverse);
                assert!(!doc.transform_lines(RemoveDuplicates)?);
                assert!(!doc.transform_lines(SortAscending)?);
                assert_eq!(doc.history.undo_len(), 1);
                assert!(doc.undo());
                assert_eq!(doc.buffer.text(), text);
                assert_eq!(doc.cursors, before);
            }
        }
    }
    Ok(())
}

#[test]
fn line_actions_blank_sorted_last_does_not_absorb_the_next_caret() -> vsr_editor::Result<()> {
    for sep in ["\n", "\r\n"] {
        for reverse in [true, false] {
            let text = ["", "b", "z"].join(sep);
            let mut doc = document(&text);
            let end = doc.buffer.line_to_char(1) + 1;
            let trailing = Cursor::collapsed(doc.buffer.line_to_char(2));
            doc.cursors = vec![
                if reverse { Cursor::selection(end, 0) } else { Cursor::selection(0, end) },
                trailing,
            ];
            let before = doc.cursors.clone();
            assert!(doc.transform_lines(SortDescending)?);
            assert_eq!(doc.buffer.text(), ["b", "", "z"].join(sep));
            assert_eq!(doc.cursors.len(), 2);
            assert_eq!(doc.cursors[1], trailing);
            assert_eq!(doc.cursors[0].is_reversed(), reverse);
            let after = doc.cursors.clone();
            assert!(doc.undo());
            assert_eq!(doc.cursors, before);
            assert!(doc.redo());
            assert_eq!(doc.cursors, after);
        }
    }
    Ok(())
}

#[test]
fn line_actions_single_caret_or_explicit_select_all_target_entire_document(
) -> vsr_editor::Result<()> {
    for ending in ["", "\r\n"] {
        let original = format!("🦀\r\nβ\r\nα\r\nβ{ending}");
        for caret in [Cursor::collapsed(1), Cursor::selection(original.chars().count(), 0)] {
            let mut doc = document(&original);
            doc.cursors = vec![caret];
            assert!(doc.transform_lines(SortAscending)?);
            assert_eq!(doc.buffer.text(), format!("α\r\nβ\r\nβ\r\n🦀{ending}"));
            assert_eq!(doc.primary_cursor().is_reversed(), caret.is_reversed());
            assert_eq!(doc.primary_cursor().selected_text(&doc.buffer), doc.buffer.text());
            assert!(doc.transform_lines(RemoveDuplicates)?);
            assert_eq!(doc.buffer.text(), format!("α\r\nβ\r\n🦀{ending}"));
            assert!(doc.transform_lines(SortDescending)?);
            assert_eq!(doc.buffer.text(), format!("🦀\r\nβ\r\nα{ending}"));
            assert_eq!(doc.history.undo_len(), 3);
            for _ in 0..3 {
                assert!(doc.undo());
            }
            assert_eq!(doc.to_save_bytes(), original.as_bytes());
            assert_eq!(doc.cursors, [caret]);
            assert!(!doc.is_dirty());
        }
    }
    Ok(())
}

#[test]
fn line_actions_partial_reversed_and_adjacent_selections_stay_independent() -> vsr_editor::Result<()>
{
    let original = "before\r\n🦀z\r\nß\nb\r\na\noutside";
    let mut doc = document(original);
    let at = |line, col| doc.buffer.pos_to_char(Position::new(line, col));
    doc.cursors = vec![
        Cursor::selection(at(3, 0), at(1, 1)),
        Cursor::selection(at(3, 0), at(4, 1)),
        Cursor::collapsed(at(5, 2)),
    ];
    let before = doc.cursors.clone();
    assert!(doc.transform_lines(SortAscending)?);
    assert_eq!(doc.buffer.text(), "before\r\nß\r\n🦀z\na\r\nb\noutside");
    let after = doc.cursors.clone();
    assert_eq!(after.len(), 3);
    assert!(after[0].is_reversed());
    assert_eq!(after[0].selected_text(&doc.buffer), "ß\r\n🦀z\n");
    assert_eq!(after[1].selected_text(&doc.buffer), "a\r\nb");
    assert_eq!(after[2], before[2]);
    let journal = doc.take_journal();
    assert_eq!(journal.len(), 2);
    assert_eq!(journal[0].start_pos_utf16, Position::new(3, 0));
    assert_eq!(journal[1].end_pos_utf16, Position::new(3, 0));
    assert_eq!(doc.take_pending_syntax_edits().len(), 2);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), original);
    assert_eq!(doc.cursors, before);
    assert!(doc.redo());
    assert_eq!(doc.cursors, after);
    Ok(())
}

#[test]
fn line_actions_keep_first_exact_match_per_block_and_adjust_later_carets() -> vsr_editor::Result<()>
{
    let original = "雪\n雪\n\n \n\nA\nA\n雪\n雪\nA\noutside";
    let mut doc = document(original);
    let at = |line| doc.buffer.line_to_char(line);
    doc.cursors = vec![
        Cursor::selection(0, at(6)),
        Cursor::selection(at(10), at(6)),
        Cursor::collapsed(at(10) + 1),
    ];
    let before = doc.cursors.clone();
    assert!(doc.transform_lines(RemoveDuplicates)?);
    assert_eq!(doc.buffer.text(), "雪\n\n \nA\nA\n雪\noutside");
    assert_eq!(doc.cursors[0].selected_text(&doc.buffer), "雪\n\n \nA\n");
    assert_eq!(doc.cursors[1].selected_text(&doc.buffer), "A\n雪\n");
    assert!(doc.cursors[1].is_reversed());
    assert_eq!(doc.cursors[2].head_position(&doc.buffer), Position::new(6, 1));
    assert!(!doc.transform_lines(RemoveDuplicates)?);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), original);
    assert_eq!(doc.cursors, before);
    Ok(())
}

#[test]
fn line_actions_keep_blank_rows_separate_from_the_final_terminator() -> vsr_editor::Result<()> {
    let mut doc = document("b\r\n\r\na\r\n\r\n");
    assert!(doc.transform_lines(SortAscending)?);
    assert_eq!(doc.buffer.text(), "\r\n\r\na\r\nb\r\n");
    assert!(doc.transform_lines(SortDescending)?);
    assert_eq!(doc.buffer.text(), "b\r\na\r\n\r\n\r\n");
    assert!(doc.transform_lines(RemoveDuplicates)?);
    assert_eq!(doc.buffer.text(), "b\r\na\r\n\r\n");
    let mut doc = document("x\u{2028}X\u{2029}x\nx ");
    assert!(doc.transform_lines(RemoveDuplicates)?);
    assert_eq!(doc.buffer.text(), "x\u{2028}X\u{2029}x ");
    Ok(())
}

#[test]
fn line_actions_noop_preserves_version_selections_journal_and_redo() -> vsr_editor::Result<()> {
    let mut doc = document("a\nb\nc");
    doc.set_cursor_position(Position::new(1, 1));
    assert!(doc.transform_lines(SortDescending)?);
    assert!(doc.undo());
    doc.take_journal();
    doc.take_pending_syntax_edits();
    let version = doc.version;
    assert!(!doc.transform_lines(SortAscending)?);
    assert!(!doc.transform_lines(RemoveDuplicates)?);
    assert_eq!(doc.cursor_position(), Position::new(1, 1));
    doc.cursors = vec![Cursor::selection(3, 2)];
    assert!(!doc.transform_lines(SortDescending)?);
    assert_eq!(doc.cursors, [Cursor::selection(3, 2)]);
    doc.set_selection(Position::new(1, 0), Position::new(0, 0));
    assert!(!doc.transform_lines(SortDescending)?);
    doc.cursors = vec![Cursor::collapsed(0), Cursor::collapsed(2), Cursor::collapsed(4)];
    assert!(!doc.transform_lines(SortDescending)?);
    assert_eq!(doc.version, version);
    assert!(!doc.is_dirty());
    assert!(!doc.has_journal());
    assert!(!doc.has_pending_syntax_edits());
    assert_eq!(doc.history.undo_len(), 0);
    assert!(doc.redo());
    assert_eq!(doc.buffer.text(), "c\nb\na");
    Ok(())
}

#[test]
fn line_actions_markers_follow_stable_equal_rows_and_deleted_duplicates() -> vsr_editor::Result<()>
{
    let mut doc = document("z\r\nα\r\nz\r\nb\r\nα\r\n");
    for row in 0..6 {
        doc.breakpoints.set(row, Breakpoint::Log(format!("row {row}")));
    }
    let original = doc.breakpoints.clone();
    assert!(doc.transform_lines(SortAscending)?);
    let sorted = doc.breakpoints.clone();
    for (to, from) in [3, 0, 2, 1, 4, 5].into_iter().enumerate() {
        assert_eq!(sorted.get(to), original.get(from));
    }
    assert!(doc.transform_lines(RemoveDuplicates)?);
    assert_eq!(doc.buffer.text(), "b\r\nz\r\nα\r\n");
    let saved = doc.history.breakpoints_at_save(&doc.breakpoints, true).expect("projection");
    assert_eq!(saved.points, original);
    assert_eq!(saved.links, [(0, 3), (1, 0), (2, 1), (3, 5)]);
    let unique = doc.breakpoints.clone();
    doc.mark_saved();
    assert!(doc.undo());
    assert_eq!(doc.breakpoints, sorted);
    assert!(doc.undo());
    assert_eq!(doc.breakpoints, original);
    let saved =
        doc.history.breakpoints_at_save(&doc.breakpoints, true).expect("forward projection");
    assert_eq!(saved.points, unique);
    assert_eq!(saved.links, [(0, 1), (1, 2), (3, 0), (5, 3)]);
    assert!(doc.redo());
    assert!(doc.redo());
    assert_eq!(doc.breakpoints, unique);
    doc.history.review_hidden_breakpoints();
    doc.toggle_breakpoint(2);
    assert!(doc.undo());
    assert!(doc.breakpoints.get(2).is_some_and(Breakpoint::needs_review));
    assert!(!doc.breakpoints.contains(&3));
    doc.clear_breakpoints();
    assert!(doc.undo());
    assert!(doc.breakpoints.is_empty());
    Ok(())
}

#[test]
fn line_actions_merge_overlapping_rows_once_and_keep_a_moved_blank_row() -> vsr_editor::Result<()> {
    let mut doc = document("head\n\nbeta\nalpha\ntail");
    doc.cursors = vec![Cursor::selection(5, 7), Cursor::selection(9, 12)];
    let before = doc.cursors.clone();
    assert!(doc.transform_lines(SortDescending)?);
    assert_eq!(doc.buffer.text(), "head\nbeta\nalpha\n\ntail");
    assert_eq!(doc.cursors.len(), 1);
    assert_eq!(doc.primary_cursor().selected_text(&doc.buffer), "beta\nalpha\n\n");
    assert_eq!(doc.take_journal().len(), 1);
    assert!(doc.transform_lines(SortAscending)?);
    assert_eq!(doc.buffer.text(), "head\n\nalpha\nbeta\ntail");
    assert!(doc.undo());
    assert!(doc.undo());
    assert_eq!(doc.cursors, before);
    Ok(())
}

#[test]
fn line_actions_never_turn_two_separate_breaks_into_one_crlf() {
    let mut doc = document("b\ra\n\n\n");
    assert!(doc.transform_lines(SortAscending).is_err());
    assert_eq!(doc.buffer.text(), "b\ra\n\n\n");
    assert!(!doc.is_dirty());
}

#[test]
fn line_actions_reject_an_oversized_later_block_atomically() -> vsr_editor::Result<()> {
    let original = format!("b\na\n{}", "x\n".repeat(500_000));
    let mut doc = document(&original);
    doc.cursors = vec![Cursor::selection(0, 4), Cursor::selection(4, doc.buffer.len_chars())];
    assert!(doc.transform_lines(SortAscending).is_err());
    assert_eq!(doc.buffer.text(), original);
    assert!(!doc.is_dirty());
    assert!(!doc.has_journal());
    doc.set_selection(Position::new(0, 0), Position::new(2, 0));
    assert!(doc.transform_lines(SortAscending)?);
    assert_eq!(doc.buffer.slice_chars(0, 4), "a\nb\n");
    Ok(())
}
