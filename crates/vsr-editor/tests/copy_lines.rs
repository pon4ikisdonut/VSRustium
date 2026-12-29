use vsr_core::{DocumentId, LanguageId};
use vsr_editor::document::Breakpoint;
use vsr_editor::{Cursor, EditorDocument};

fn document(text: &str) -> EditorDocument {
    EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, text)
}

fn copy(doc: &mut EditorDocument, up: bool) {
    if up {
        doc.duplicate_lines_up();
    } else {
        doc.duplicate_lines_down();
    }
}

#[test]
fn copy_lines_disjoint_blocks_keep_unicode_direction_and_original_breakpoints() {
    let text = "α\r\n😀x\nM\nz\r\nω";
    let doubled = "α\r\n😀x\nα\r\n😀x\nM\nz\r\nω\nω";
    for up in [true, false] {
        let mut doc = document(text);
        doc.cursors = vec![Cursor::selection(6, 1), Cursor::selection(11, 12)];
        doc.cursors[1].preferred_col = Some(8);
        let before = doc.cursors.clone();
        for line in 0..5 {
            doc.breakpoints.set(line, Breakpoint::Log(format!("original {line}")));
        }
        let points = doc.breakpoints.clone();
        copy(&mut doc, up);
        assert_eq!(doc.buffer.text(), doubled);
        let mut after = if up {
            vec![Cursor::selection(6, 1), Cursor::selection(17, 18)]
        } else {
            vec![Cursor::selection(12, 7), Cursor::selection(19, 20)]
        };
        after[1].preferred_col = Some(8);
        assert_eq!(doc.cursors, after);
        assert_eq!(doc.cursors[0].selected_text(&doc.buffer), "\r\n😀x\n");
        assert_eq!(doc.cursors[1].selected_text(&doc.buffer), "ω");
        let targets = if up { [2, 3, 4, 5, 7] } else { [0, 1, 4, 5, 6] };
        assert_eq!(doc.breakpoints.iter().copied().collect::<Vec<_>>(), targets);
        for (original, row) in targets.into_iter().enumerate() {
            assert_eq!(doc.breakpoints.get(row), points.get(original));
        }
        assert_eq!(doc.history.undo_len(), 1);
        let journal = doc.take_journal();
        assert_eq!(journal.len(), 2);
        assert_eq!(journal[1].new_text, "α\r\n😀x\n");
        doc.toggle_breakpoint(if up { 0 } else { 2 });
        let copied = doc.breakpoints.clone();
        let saved = doc.history.breakpoints_at_save(&copied, true).expect("projection");
        assert_eq!(saved.points, points);
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), text);
        assert_eq!(doc.cursors, before);
        assert_eq!(doc.breakpoints, points);
        assert!(!doc.is_dirty());
        assert!(doc.redo());
        assert_eq!(doc.buffer.text(), doubled);
        assert_eq!(doc.cursors, after);
        assert_eq!(doc.breakpoints, copied);
    }
}

#[test]
fn copy_lines_blank_eof_distinguishes_the_original_and_copy() {
    for (text, ending) in [("", "\n"), ("x\n", "\n"), ("ф\r\n", "\r\n"), ("x\r", "\r\n")] {
        for up in [true, false] {
            let mut doc = document(text);
            let eof = doc.buffer.len_chars();
            let row = doc.buffer.len_lines() - 1;
            doc.cursors = vec![Cursor::collapsed(eof)];
            doc.toggle_breakpoint(row);
            copy(&mut doc, up);
            assert_eq!(doc.buffer.text(), format!("{text}{ending}"));
            assert_eq!(doc.buffer.len_lines(), row + 2);
            assert_eq!(doc.primary_cursor().head, if up { eof } else { eof + ending.len() });
            assert!(doc.breakpoints.contains(&(row + usize::from(up))));
            assert!(doc.undo());
            assert_eq!(doc.buffer.text(), text);
            assert_eq!(doc.primary_cursor().head, eof);
            assert!(doc.breakpoints.contains(&row));
            assert!(doc.redo());
            assert!(doc.breakpoints.contains(&(row + usize::from(up))));
        }
    }
}

#[test]
fn copy_lines_adjacent_and_same_row_cursors_copy_one_block() {
    for up in [true, false] {
        let mut doc = document("ab\ncd\r\nef");
        doc.cursors = vec![Cursor::collapsed(0), Cursor::collapsed(2), Cursor::collapsed(4)];
        copy(&mut doc, up);
        assert_eq!(doc.buffer.text(), "ab\ncd\r\nab\ncd\r\nef");
        let offset = if up { 0 } else { 7 };
        assert_eq!(doc.cursors, [0, 2, 4].map(|i| Cursor::collapsed(i + offset)));
        assert_eq!(doc.take_journal().len(), 1);
    }
}

#[test]
fn copy_lines_preserve_non_default_separators_and_selection_at_column_zero() {
    for (text, start, end, expected, above, below) in [
        ("a\r\nb\nc\r\nd", 3, 5, "a\r\nb\nb\nc\r\nd", (3, 5), (5, 7)),
        ("a\r\nb\nc\r\nd", 3, 9, "a\r\nb\nc\r\nd\r\nb\nc\r\nd", (3, 9), (11, 17)),
        ("雪\u{2028}a", 0, 2, "雪\u{2028}雪\u{2028}a", (0, 2), (2, 4)),
        ("\nA\rB", 0, 3, "\nA\r\n\nA\rB", (0, 4), (4, 7)),
    ] {
        for up in [true, false] {
            let mut doc = document(text);
            doc.cursors = vec![Cursor::selection(end, start)];
            copy(&mut doc, up);
            let (a, b) = if up { above } else { below };
            assert_eq!(doc.cursors, [Cursor::selection(b, a)]);
            assert_eq!(doc.buffer.text(), expected);
            assert!(doc.undo());
            assert_eq!(doc.buffer.text(), text);
            assert_eq!(doc.cursors, [Cursor::selection(end, start)]);
        }
    }
}
