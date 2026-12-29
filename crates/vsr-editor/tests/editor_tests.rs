use std::time::{Duration, Instant};

use vsr_core::{
    Diagnostic, DiagnosticSeverity, DocumentId, LanguageId, LineEnding, Position, Range,
};
use vsr_editor::{
    colorize_brackets_in_lines, decode_utf8_lossy, decode_utf8_strict, detect_line_ending,
    find_matching_bracket, normalize_cursors, BomPolicy, BracketKind, Cursor, EditGroup, EditOp,
    EditorDocument, FindEngine, FindOptions, FoldKind, IncrementalUtf8Decoder, MalformedPolicy,
    TextBuffer, UndoHistory, UTF8_BOM,
};

#[test]
fn mixed_breaks_keep_lf_byte_points_when_splitting_and_joining_crlf() {
    use vsr_editor::PendingSyntaxEdit;

    fn check(buffer: &TextBuffer) {
        let text = buffer.text();
        let mut point = Position::new(0, 0);
        for (i, ch) in text.chars().chain(std::iter::once('\0')).enumerate() {
            let edit = PendingSyntaxEdit::from_op(buffer, &EditOp::insert(i, ""));
            assert_eq!(edit.start_pos, point, "at {i} in {text:?}");
            if ch == '\n' {
                point = Position::new(point.line + 1, 0);
            } else {
                point.character += ch.len_utf8();
            }
        }
    }
    for text in ["a\r\nβ\n🌍", "\r\r\nx\r\ny\r", "雪\u{b}\u{c}\u{85}\u{2028}\u{2029}b\nc"] {
        let initial = TextBuffer::from_text(text);
        check(&initial);
        for start in 0..=initial.len_chars() {
            for end in start..=initial.len_chars() {
                let old = initial.slice_chars(start, end);
                for new in ["", "δ", "\r", "\n", "\r\n", "a\u{2028}\r"] {
                    let mut buffer = initial.clone();
                    let op = EditOp::new(start, &old, new);
                    let edit = PendingSyntaxEdit::from_op(&buffer, &op);
                    op.apply(&mut buffer);
                    check(&buffer);
                    let inverse = op.inverse();
                    let undo = PendingSyntaxEdit::from_op(&buffer, &inverse);
                    assert_eq!(edit.new_end_pos, undo.old_end_pos);
                    assert_eq!(edit.old_end_pos, undo.new_end_pos);
                    inverse.apply(&mut buffer);
                    check(&buffer);
                }
            }
        }
    }
}

#[test]
fn mixed_breaks_move_breakpoints_by_actual_editor_rows_on_edit_undo_and_redo() {
    let check = |prefix: &str, old: &str, new: &str, suffix: &str| {
        let text = format!("{prefix}{old}{suffix}");
        let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, &text);
        let last = doc.buffer.len_lines() - 1;
        doc.breakpoints.insert(last);
        let before = doc.breakpoints.clone();
        let op = EditOp::new(prefix.chars().count(), old, new);
        doc.apply_ops(vec![op], vec![Cursor::collapsed(0)], EditGroup::Command);
        let expected = TextBuffer::from_text(&format!("{prefix}{new}{suffix}")).len_lines() - 1;
        assert_eq!(doc.breakpoints.iter().copied().collect::<Vec<_>>(), [expected], "{text:?}");
        let after = doc.breakpoints.clone();
        assert!(doc.undo());
        assert_eq!(doc.breakpoints, before);
        assert!(doc.redo());
        assert_eq!(doc.breakpoints, after);
    };
    for sep in ["\r", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}"] {
        check("", &format!("a{sep}b"), "δ", "\nc");
        check("α", "", sep, "b\ntarget");
    }
    check("a\r", "x", "", "\ntarget");
    check("a\r", "", "x", "\ntarget");
    check("a\r", "\n", "", "target");
    check("a", "\r", "", "\ntarget");
    check("a\r", "", "\n", "target");
}

#[test]
fn line_boundaries_preserve_carets_indentation_and_crlf() {
    use vsr_editor::CursorBoundary::*;
    let mut doc = EditorDocument::from_text(
        DocumentId::new(1),
        None,
        LanguageId::PlainText,
        "\t  雪🌍\r\n  ab\r\n \t\r\n",
    );
    let second = doc.buffer.line_to_char(1);
    let blank = doc.buffer.line_to_char(2);
    doc.cursors =
        vec![Cursor::collapsed(4), Cursor::collapsed(second + 3), Cursor::collapsed(blank + 1)];
    doc.move_to_boundary(LineStart, false);
    assert_eq!(
        doc.cursors,
        [Cursor::collapsed(3), Cursor::collapsed(second + 2), Cursor::collapsed(blank)]
    );
    doc.move_to_boundary(LineStart, true);
    assert_eq!(
        doc.cursors,
        [Cursor::selection(3, 0), Cursor::selection(second + 2, second), Cursor::collapsed(blank)]
    );
    doc.move_to_boundary(LineEnd, true);
    assert_eq!(
        doc.cursors,
        [
            Cursor::selection(3, 5),
            Cursor::selection(second + 2, second + 4),
            Cursor::selection(blank, blank + 2)
        ]
    );
    assert_eq!(doc.cursors[0].selected_text(&doc.buffer), "雪🌍");
    doc.move_to_boundary(DocumentEnd, false);
    assert_eq!(doc.cursors, [Cursor::collapsed(doc.buffer.len_chars())]);
    assert_eq!(doc.cursor_position(), Position::new(3, 0));
    doc.move_to_boundary(DocumentStart, true);
    assert_eq!(doc.cursors, [Cursor::selection(doc.buffer.len_chars(), 0)]);
    assert!(!doc.is_dirty());
}

#[test]
fn document_boundaries_break_undo_groups_and_clear_preferred_column() {
    use vsr_editor::CursorBoundary::*;
    let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "");
    doc.move_to_boundary(DocumentEnd, true);
    assert_eq!(doc.cursors, [Cursor::collapsed(0)]);
    doc.insert_text("a");
    doc.move_to_boundary(DocumentEnd, false);
    doc.insert_text("b");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "a");
    doc.move_vertical(-1, false);
    assert!(doc.primary_cursor().preferred_col.is_some());
    doc.move_to_boundary(DocumentStart, false);
    assert_eq!(doc.primary_cursor(), Cursor::collapsed(0));
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "");
}

#[test]
fn utf8_decoder_preserves_multibyte_across_every_chunk_size() {
    let sample = "Hello 🌍 café Привет 日本語 🚀\nLine 2: αβγδ";
    let bytes = sample.as_bytes();

    for chunk_size in 1..=7 {
        let mut decoder = IncrementalUtf8Decoder::strict(BomPolicy::Strip);
        let mut reconstructed = String::new();
        for chunk in bytes.chunks(chunk_size) {
            let res = decoder.decode_chunk(chunk).expect("valid utf-8 chunk");
            reconstructed.push_str(&res.text);
        }
        let end = decoder.finish().expect("clean EOF");
        assert!(!end.had_incomplete_eof);
        reconstructed.push_str(&end.text);
        assert_eq!(reconstructed, sample, "mismatch at chunk_size={chunk_size}");
    }
}

#[test]
fn utf8_decoder_handles_bom_strip_and_preserve_across_splits() {
    let mut bytes = Vec::from(UTF8_BOM);
    bytes.extend_from_slice("ok ✅".as_bytes());

    // Feed 1 byte at a time with Strip.
    let mut strip = IncrementalUtf8Decoder::strict(BomPolicy::Strip);
    let mut out = String::new();
    for b in bytes.chunks(1) {
        out.push_str(&strip.decode_chunk(b).expect("valid").text);
    }
    let fin = strip.finish().expect("eof");
    out.push_str(&fin.text);
    assert!(fin.bom_detected);
    assert_eq!(out, "ok ✅");

    // Preserve policy keeps U+FEFF.
    let (preserved, detected) = decode_utf8_strict(&bytes, BomPolicy::Preserve).expect("valid");
    assert!(detected);
    assert_eq!(preserved, "\u{FEFF}ok ✅");
}

#[test]
fn utf8_decoder_replaces_malformed_bytes_without_corrupting_neighbors() {
    let mut data = Vec::new();
    data.extend_from_slice(b"abc");
    data.push(0xFF); // invalid standalone byte
    data.extend_from_slice("é".as_bytes()); // valid 2-byte char immediately after
    data.extend_from_slice(&[0xE2, 0x82]); // truncated 3-byte euro sign before ASCII
    data.extend_from_slice(b"Z");

    let (decoded, bom, malformed) = decode_utf8_lossy(&data, BomPolicy::Strip);
    assert!(!bom);
    assert_eq!(malformed, 2);
    assert_eq!(decoded, "abc\u{FFFD}é\u{FFFD}Z");

    // Strict mode reports error at offset 3.
    let err = decode_utf8_strict(&data, BomPolicy::Strip).expect_err("must reject invalid utf-8");
    assert!(err.to_string().contains("offset 3"));
}

#[test]
fn utf8_decoder_detects_unfinished_sequence_at_eof() {
    // Valid prefix followed by 2 bytes of a 4-byte emoji.
    let mut data = Vec::from("hi ".as_bytes());
    data.extend_from_slice(&"🌍".as_bytes()[..2]);

    // Strict fails on finish.
    let mut strict = IncrementalUtf8Decoder::strict(BomPolicy::Strip);
    let first = strict.decode_chunk(&data).expect("chunk itself is not invalid");
    assert_eq!(first.text, "hi ");
    assert!(first.has_pending);
    assert!(strict.finish().is_err());

    // Lossy emits U+FFFD at EOF.
    let mut lossy = IncrementalUtf8Decoder::new(BomPolicy::Strip, MalformedPolicy::Replace);
    let c = lossy.decode_chunk(&data).expect("ok");
    let f = lossy.finish().expect("ok");
    assert!(f.had_incomplete_eof);
    assert_eq!(format!("{}{}", c.text, f.text), "hi \u{FFFD}");
}

#[test]
fn utf8_decoder_handles_partial_bom_file_at_eof() {
    let mut strict = IncrementalUtf8Decoder::strict(BomPolicy::Strip);
    let c = strict.decode_chunk(&[0xEF, 0xBB]).expect("pending bom");
    assert!(c.has_pending);
    assert!(strict.finish().is_err());

    let (text, bom, malformed) = decode_utf8_lossy(&[0xEF, 0xBB], BomPolicy::Strip);
    assert!(!bom);
    assert_eq!(malformed, 1);
    assert_eq!(text, "\u{FFFD}");
}

#[test]
fn utf16_columns_across_rope_chunks_clamp_at_crlf_and_round_up_surrogates() {
    let line = "🌍e\u{301}Ж雪".repeat(512);
    let buffer = TextBuffer::from_text(&format!("前🌍\r\n{line}\r\n\r\n"));
    let mut units = 0;
    for (column, ch) in line.chars().enumerate() {
        assert_eq!(buffer.char_col_to_utf16_col(1, column), units);
        assert_eq!(buffer.utf16_col_to_char_col(1, units), column);
        if ch.len_utf16() == 2 {
            assert_eq!(buffer.utf16_col_to_char_col(1, units + 1), column + 1);
        }
        units += ch.len_utf16();
    }
    let chars = line.chars().count();
    for extra in [0, 1, 2, usize::MAX] {
        assert_eq!(buffer.char_col_to_utf16_col(1, chars.saturating_add(extra)), units);
        assert_eq!(buffer.utf16_col_to_char_col(1, units.saturating_add(extra)), chars);
    }
    for empty in [2, 3, 4, usize::MAX] {
        assert_eq!(buffer.char_col_to_utf16_col(empty, usize::MAX), 0);
        assert_eq!(buffer.utf16_col_to_char_col(empty, usize::MAX), 0);
    }
}

#[test]
fn long_unicode_edit_tracks_bytes_utf16_and_reversed_selection_after_undo() {
    let prefix = "e\u{301}🌍Ж".repeat(4096);
    let start = prefix.chars().count();
    let units = prefix.encode_utf16().count();
    let first = "前🌍\r\n";
    let text = format!("\u{feff}{first}{prefix}🌍e\u{301}end\r\n");
    let mut doc = EditorDocument::from_bytes(DocumentId::new(6), None, text.as_bytes());
    doc.set_selection(Position::new(1, start + 3), Position::new(1, start));
    let selection = doc.primary_cursor();

    doc.insert_text("雪");
    assert_eq!(doc.cursor_position(), Position::new(1, start + 1));
    let journal = doc.take_journal();
    assert_eq!(journal.len(), 1);
    assert_eq!(journal[0].start_pos_utf16, Position::new(1, units));
    assert_eq!(journal[0].end_pos_utf16, Position::new(1, units + 4));
    assert_eq!(journal[0].old_text, "🌍e\u{301}");
    let syntax = doc.take_pending_syntax_edits();
    assert_eq!(syntax.len(), 1);
    assert_eq!(syntax[0].start_byte, first.len() + prefix.len());
    assert_eq!(syntax[0].start_pos, Position::new(1, prefix.len()));
    assert_eq!(syntax[0].old_end_pos, Position::new(1, prefix.len() + "🌍e\u{301}".len()));
    assert_eq!(syntax[0].new_end_pos, Position::new(1, prefix.len() + "雪".len()));

    assert!(doc.undo());
    assert_eq!(doc.primary_cursor(), selection);
    assert_eq!(doc.to_save_bytes(), text.as_bytes());
    assert!(!doc.is_dirty());
    let undo = doc.take_journal();
    assert_eq!(undo[0].end_pos_utf16, Position::new(1, units + 1));
    assert!(doc.redo());
    assert_eq!(doc.cursor_position(), Position::new(1, start + 1));
    assert_eq!(doc.to_save_bytes(), text.replace("🌍e\u{301}end", "雪end").as_bytes());
    doc.take_journal();
    doc.insert_text("🚀");
    let insertion = doc.take_journal();
    assert_eq!(insertion[0].start_pos_utf16, Position::new(1, units + 1));
    assert_eq!(insertion[0].end_pos_utf16, insertion[0].start_pos_utf16);
}

#[test]
fn mixed_line_endings_serialize_across_chunks_without_losing_bom_or_text() {
    for (trailer, expected) in
        [("\r\n\r\n\r\n", LineEnding::Crlf), ("\n\n\n", LineEnding::Lf), ("", LineEnding::Lf)]
    {
        let prefix = "я🌍".repeat(171);
        let body = format!("{prefix}\r\n雪\r\r\nx\ny\nz\r").repeat(45) + trailer;
        let input = format!("\u{feff}\u{feff}{body}");
        let doc = EditorDocument::from_bytes(DocumentId::new(1), None, input.as_bytes());
        assert_eq!(doc.buffer.text(), format!("\u{feff}{body}"));
        assert_eq!(doc.line_ending(), expected);
        assert!(doc.buffer.rope().chunks().count() > 1);
        let reference = input.replace("\r\n", "\n").replace('\r', "\n");
        let normalized =
            if expected == LineEnding::Crlf { reference.replace('\n', "\r\n") } else { reference };
        assert_eq!(doc.to_save_bytes(), normalized.as_bytes());
    }
}

#[test]
fn complete_document_preserves_valid_replacement_characters_and_counts_malformed_bytes() {
    for input in [
        &b""[..],
        &UTF8_BOM,
        b"\xef\xbb",
        b"\xef\xbb\xbf\xff\xef\xbf\xbd\xf0\x9f",
        "before\u{feff}after\u{fffd}".as_bytes(),
    ] {
        let mut decoder = IncrementalUtf8Decoder::lossy(BomPolicy::Strip);
        let mut text = String::new();
        for part in input.chunks(2) {
            text.push_str(&decoder.decode_chunk(part).expect("lossy chunk").text);
        }
        let eof = decoder.finish().expect("lossy EOF");
        text.push_str(&eof.text);
        let doc = EditorDocument::from_bytes(DocumentId::new(1), None, input);
        assert_eq!(doc.buffer.text(), text);
        assert_eq!(doc.malformed_utf8_count, eof.total_malformed);
        assert_eq!(doc.to_save_bytes().starts_with(&UTF8_BOM), eof.bom_detected);
        assert_eq!(doc.to_save_bytes(), String::from_utf8_lossy(input).as_bytes());
    }
}

#[test]
fn buffer_preserves_crlf_and_lf() {
    let crlf_text = "alpha\r\nbeta\r\ngamma\r\n";
    assert_eq!(detect_line_ending(crlf_text), LineEnding::Crlf);
    let mut buf = TextBuffer::from_text(crlf_text);
    assert_eq!(buf.line_ending(), LineEnding::Crlf);
    assert_eq!(buf.line_content(0), "alpha");
    assert_eq!(buf.line_content(1), "beta");
    buf.insert_char(buf.len_chars(), "delta\n");
    assert_eq!(buf.text(), "alpha\r\nbeta\r\ngamma\r\ndelta\r\n");

    let lf_buf = TextBuffer::from_text("one\ntwo\nthree");
    assert_eq!(lf_buf.line_ending(), LineEnding::Lf);
    assert_eq!(lf_buf.line_content(2), "three");
}

#[test]
fn buffer_100k_lines_smoke_test() {
    let mut big = String::with_capacity(100_000 * 24);
    for i in 0..100_000 {
        big.push_str("fn line_");
        big.push_str(&i.to_string());
        big.push_str("() {}\n");
    }

    let start = Instant::now();
    let mut buf = TextBuffer::from_text(&big);
    assert!(buf.len_lines() >= 100_000);

    // Random middle edits should remain sub-millisecond / instant via ropey.
    let mid_char = buf.line_to_char(50_000);
    buf.insert_char(mid_char, "// inserted\n");
    assert!(buf.line_content(50_000).starts_with("// inserted"));
    buf.delete_chars(mid_char, mid_char + 12);
    assert!(buf.line_content(50_000).starts_with("fn line_50000"));

    // Byte <-> char <-> position conversions stay exact.
    let pos = Position::new(75_000, 3);
    let c = buf.pos_to_char(pos);
    let b = buf.char_to_byte(c);
    assert_eq!(buf.byte_to_pos(b), pos);

    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn buffer_utf16_lsp_conversion() {
    let buf = TextBuffer::from_text("a🌍b\n");
    // 'a' = 1 UTF-16 unit, '🌍' = 2 UTF-16 units, 'b' = 1 UTF-16 unit.
    assert_eq!(buf.char_col_to_utf16_col(0, 0), 0);
    assert_eq!(buf.char_col_to_utf16_col(0, 1), 1);
    assert_eq!(buf.char_col_to_utf16_col(0, 2), 3);
    assert_eq!(buf.char_col_to_utf16_col(0, 3), 4);
    assert_eq!(buf.utf16_col_to_char_col(0, 3), 2);
}

#[test]
fn history_typing_over_a_selection_undoes_the_complete_word_and_restores_rows() {
    let text = "π{\r\n  test(42)\r\n}\r\nend";
    let end = text.chars().count() - "\r\nend".chars().count();
    for selection in [Cursor::selection(1, end), Cursor::selection(end, 1)] {
        let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, text);
        doc.cursors = vec![selection];
        doc.breakpoints.insert(1);
        doc.breakpoints.insert(3);
        let points = doc.breakpoints.clone();
        for ch in "зона😀".chars() {
            doc.insert_text(&ch.to_string());
        }
        assert_eq!(doc.buffer.text(), "πзона😀\r\nend");
        let changed_points = doc.breakpoints.clone();
        assert_eq!(doc.history.undo_len(), 1);
        doc.history.mark_saved();
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), text);
        assert_eq!(doc.cursors, [selection]);
        assert_eq!(doc.breakpoints, points);
        assert!(doc.history.is_dirty());
        assert!(doc.redo());
        assert_eq!(doc.buffer.text(), "πзона😀\r\nend");
        assert_eq!(doc.cursors, [Cursor::collapsed(6)]);
        assert_eq!(doc.breakpoints, changed_points);
        assert!(!doc.history.is_dirty());
    }
}

#[test]
fn history_multi_cursor_typing_restores_column_ranges_rows_and_save_point() {
    let text = "aαb\r\ncd\r\nR😀st\r\nend";
    let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, text);
    doc.cursors = vec![Cursor::selection(1, 5), Cursor::selection(11, 9), Cursor::collapsed(16)];
    doc.breakpoints.insert(2);
    doc.breakpoints.insert(3);
    let points = doc.breakpoints.clone();
    let cursors = doc.cursors.clone();
    let mut previous = doc.history.current_revision();
    for ch in ["9", "9", "Ж", "😀"] {
        doc.insert_text(ch);
        assert!(doc.history.last_single_edit(previous).is_none());
        previous = doc.history.current_revision();
    }
    let result = doc.buffer.text();
    assert_eq!(result, "a99Ж😀cd\r\n99Ж😀st\r\ne99Ж😀nd");
    let edited_points = doc.breakpoints.clone();
    let after = doc.cursors.clone();
    assert_eq!(doc.history.undo_len(), 1);
    doc.history.mark_saved();
    doc.insert_text("x");
    assert!(doc.undo());
    assert!(!doc.is_dirty());
    assert_eq!(doc.buffer.text(), result);
    assert!(doc.undo());
    assert!(doc.is_dirty());
    assert_eq!(doc.buffer.text(), text);
    assert_eq!(doc.breakpoints, points);
    assert_eq!(doc.cursors, cursors);
    assert!(doc.redo());
    assert_eq!(doc.breakpoints, edited_points);
    assert_eq!(doc.cursors, after);
    assert_eq!(doc.buffer.text(), result);
    assert!(!doc.is_dirty());
}

#[test]
fn history_multi_cursor_stops_at_pairs_paste_or_an_unrelated_movement() {
    let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, "aa\nbb");
    doc.cursors = vec![Cursor::collapsed(0), Cursor::collapsed(3)];
    doc.insert_text("(");
    doc.insert_text("x");
    doc.insert_text("y");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "()aa\n()bb");
    assert!(doc.redo());
    doc.paste_text("Q");
    let pasted = doc.buffer.text();
    doc.insert_text("h");
    let typed = doc.buffer.text();
    doc.cursors[1] = Cursor::collapsed(doc.buffer.len_chars());
    doc.insert_text("i");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), typed);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), pasted);
}

#[test]
fn history_keeps_a_new_line_or_caret_set_outside_the_typing_burst() {
    let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "abc");
    doc.cursors = vec![Cursor::collapsed(0), Cursor::collapsed(3)];
    doc.insert_text("u");
    doc.cursors = vec![Cursor::collapsed(1)];
    doc.insert_text("v");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "uabcu");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "abc");
    doc.cursors = vec![Cursor::collapsed(0)];
    doc.insert_text("\n");
    doc.insert_text("k");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "\nabc");
}

#[test]
fn history_coalesces_typing_and_tracks_dirty_across_save() {
    let mut buf = TextBuffer::new();
    let mut history = UndoHistory::new(100, Duration::from_millis(500));
    let t0 = Instant::now();

    assert!(!history.is_dirty());
    for (i, ch) in ['h', 'e', 'l', 'l', 'o'].iter().enumerate() {
        let s = ch.to_string();
        let op = EditOp::insert(i, s);
        op.apply(&mut buf);
        history.push(
            vec![op],
            vec![Cursor::collapsed(i)],
            vec![Cursor::collapsed(i + 1)],
            EditGroup::Typing,
            t0 + Duration::from_millis((i as u64) * 50),
        );
    }
    assert_eq!(buf.text(), "hello");
    assert_eq!(history.undo_len(), 1, "typing burst should coalesce");
    assert!(history.is_dirty());

    history.mark_saved();
    assert!(!history.is_dirty());

    // New typing after save must NOT coalesce into saved transaction.
    let op = EditOp::insert(5, "!");
    op.apply(&mut buf);
    history.push(
        vec![op],
        vec![Cursor::collapsed(5)],
        vec![Cursor::collapsed(6)],
        EditGroup::Typing,
        t0 + Duration::from_millis(300),
    );
    assert_eq!(history.undo_len(), 2);
    assert!(history.is_dirty());

    // Undoing returns exactly to saved clean state.
    history.undo(&mut buf);
    assert_eq!(buf.text(), "hello");
    assert!(!history.is_dirty());

    history.redo(&mut buf);
    assert_eq!(buf.text(), "hello!");
    assert!(history.is_dirty());
}

#[test]
fn multi_cursor_edit_and_merge_overlapping() {
    let buf = TextBuffer::from_text("foo\nfoo\nfoo");
    let mut cursors = vec![
        Cursor::selection(0, 3),
        Cursor::selection(2, 5), // overlaps first
        Cursor::collapsed(8),
        Cursor::collapsed(8), // duplicate
    ];
    normalize_cursors(&mut cursors, &buf);
    assert_eq!(cursors.len(), 2);
    assert_eq!(cursors[0].range(), (0, 5));
    assert_eq!(cursors[1].range(), (8, 8));

    let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, "a\na\na");
    doc.auto_closing_brackets = false;
    doc.cursors = vec![Cursor::collapsed(1), Cursor::collapsed(3), Cursor::collapsed(5)];
    doc.insert_text("X");
    assert_eq!(doc.buffer.text(), "aX\naX\naX");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "a\na\na");
}

#[test]
fn auto_close_wrap_skip_and_smart_newline() {
    let mut doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, "");
    doc.insert_text("{");
    assert_eq!(doc.buffer.text(), "{}");
    assert_eq!(doc.primary_cursor().head, 1);

    doc.insert_newline();
    assert_eq!(doc.buffer.text(), "{\n    \n}");
    assert_eq!(doc.cursor_position(), Position::new(1, 4));

    // Skip-over closing paren.
    let mut doc2 = EditorDocument::from_text(DocumentId::new(2), None, LanguageId::Rust, "()");
    doc2.set_cursor_position(Position::new(0, 1));
    doc2.insert_text(")");
    assert_eq!(doc2.buffer.text(), "()");
    assert_eq!(doc2.primary_cursor().head, 2);

    // Wrap selection with quotes.
    let mut doc3 = EditorDocument::from_text(DocumentId::new(3), None, LanguageId::Rust, "word");
    doc3.set_selection(Position::new(0, 0), Position::new(0, 4));
    doc3.insert_text("\"");
    assert_eq!(doc3.buffer.text(), "\"word\"");
    assert_eq!(doc3.primary_cursor().range(), (1, 5));
}

#[test]
fn indent_dedent_move_duplicate_and_comment_toggle() {
    let mut doc = EditorDocument::from_text(
        DocumentId::new(1),
        None,
        LanguageId::Rust,
        "let a = 1;\nlet b = 2;\nlet c = 3;",
    );
    doc.set_selection(Position::new(0, 0), Position::new(1, 5));
    doc.indent();
    assert_eq!(doc.buffer.text(), "    let a = 1;\n    let b = 2;\nlet c = 3;");

    doc.dedent();
    assert_eq!(doc.buffer.text(), "let a = 1;\nlet b = 2;\nlet c = 3;");

    assert!(doc.toggle_line_comment());
    assert_eq!(doc.buffer.text(), "// let a = 1;\n// let b = 2;\nlet c = 3;");
    assert!(doc.toggle_line_comment());
    assert_eq!(doc.buffer.text(), "let a = 1;\nlet b = 2;\nlet c = 3;");

    // Move line 0 down.
    doc.set_cursor_position(Position::new(0, 2));
    assert!(doc.move_lines_down());
    assert_eq!(doc.buffer.text(), "let b = 2;\nlet a = 1;\nlet c = 3;");
    assert!(doc.move_lines_up());
    assert_eq!(doc.buffer.text(), "let a = 1;\nlet b = 2;\nlet c = 3;");

    // Duplicate line 0 down.
    doc.duplicate_lines_down();
    assert_eq!(doc.buffer.text(), "let a = 1;\nlet a = 1;\nlet b = 2;\nlet c = 3;");
}

#[test]
fn bracket_matching_nested_and_ignores_strings_comments() {
    let code = "fn f() { let s = \"}\"; /* ) */ let x = [(1 + 2)]; }";
    let buf = TextBuffer::from_text(code);

    // Outer '{' matches final '}'.
    let open_brace = code.find('{').expect("open brace");
    let close_brace = code.rfind('}').expect("close brace");
    let m = find_matching_bracket(&buf, open_brace).expect("match brace");
    assert_eq!(m.kind, BracketKind::Curly);
    assert_eq!(m.open_char, open_brace);
    assert_eq!(m.close_char, close_brace);
    assert_eq!(m.depth, 0);

    // Inner '(' has depth 2 (inside '{' -> '[' -> '(').
    let open_inner = code.find("(1").expect("inner paren");
    let m2 = find_matching_bracket(&buf, open_inner).expect("match inner paren");
    assert_eq!(m2.kind, BracketKind::Paren);
    assert_eq!(m2.depth, 2);

    let rainbow = colorize_brackets_in_lines(&buf, 0, 1);
    assert!(rainbow.iter().any(|b| b.depth == 2 && b.kind == BracketKind::Paren));
    assert!(rainbow.iter().all(|b| !b.unmatched));
}

#[test]
fn find_and_replace_all_single_undo() {
    let mut doc = EditorDocument::from_text(
        DocumentId::new(1),
        None,
        LanguageId::Rust,
        "foo foobar Foo foo_bar",
    );

    // Case-insensitive whole-word matches only "foo" and "Foo".
    let opts = FindOptions {
        query: "foo".to_string(),
        case_sensitive: false,
        whole_word: true,
        use_regex: false,
    };
    let matches = doc.find_matches(&opts).expect("find matches");
    assert_eq!(matches.len(), 2);

    // Regex capture group replacement as single undoable transaction.
    let regex_opts = FindOptions {
        query: r"(\w+)_bar".to_string(),
        case_sensitive: true,
        whole_word: false,
        use_regex: true,
    };
    let count = doc.replace_all(&regex_opts, "${1}_baz").expect("replace all");
    assert_eq!(count, 1);
    assert_eq!(doc.buffer.text(), "foo foobar Foo foo_baz");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "foo foobar Foo foo_bar");

    // Invalid regex yields clean error instead of panicking.
    let bad =
        FindOptions { query: "[unclosed".to_string(), use_regex: true, ..FindOptions::default() };
    assert!(FindEngine::find_all(&doc.buffer, &bad).is_err());
}

#[test]
fn folding_brace_indent_and_region() {
    let rust = "fn main() {\n    // #region helper\n    let x = {\n        1\n    };\n    // #endregion\n}\n";
    let rust_doc = EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, rust);
    let folds = rust_doc.folding_ranges();
    assert!(folds
        .iter()
        .any(|f| f.start_line == 0 && f.end_line == 6 && f.kind == FoldKind::Block));
    assert!(folds
        .iter()
        .any(|f| f.start_line == 1 && f.end_line == 5 && f.kind == FoldKind::Region));

    let py = "def greet(name):\n    if name:\n        print(name)\n    return True\n";
    let py_doc = EditorDocument::from_text(DocumentId::new(2), None, LanguageId::Python, py);
    let py_folds = py_doc.folding_ranges();
    assert!(py_folds
        .iter()
        .any(|f| f.start_line == 0 && f.end_line == 3 && f.kind == FoldKind::Indent));
    assert!(py_folds
        .iter()
        .any(|f| f.start_line == 1 && f.end_line == 2 && f.kind == FoldKind::Indent));
}

#[test]
fn document_bytes_bom_crlf_and_diagnostics() {
    let mut raw = Vec::from(UTF8_BOM);
    raw.extend_from_slice(b"fn main() {\r\n    let x = 1;\r\n}\r\n");

    let mut doc = EditorDocument::from_bytes(DocumentId::new(7), Some("src/main.rs".into()), &raw);
    assert_eq!(doc.language, LanguageId::Rust);
    assert_eq!(doc.line_ending(), LineEnding::Crlf);
    assert_eq!(doc.encoding.label(), "UTF-8 with BOM");
    assert_eq!(doc.to_save_bytes(), raw);

    doc.toggle_breakpoint(1);
    assert!(doc.breakpoints.contains(&1));
    doc.toggle_fold(0);
    assert!(doc.folded_lines.contains(&0));

    doc.set_diagnostics(vec![
        Diagnostic {
            range: Range::empty_at(Position::new(1, 4)),
            severity: DiagnosticSeverity::Error,
            code: Some("E0001".to_string()),
            source: Some("rustc".to_string()),
            message: "boom".to_string(),
        },
        Diagnostic {
            range: Range::empty_at(Position::new(1, 8)),
            severity: DiagnosticSeverity::Warning,
            code: None,
            source: None,
            message: "unused".to_string(),
        },
    ]);
    assert_eq!(doc.diagnostic_counts(), (1, 1));
}

#[test]
fn moving_whole_lines_keeps_selection_direction_and_mixed_endings() {
    let original = "a\r\nβb\ncc\r\nz";
    for reversed in [false, true] {
        for up in [false, true] {
            let mut doc =
                EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, original);
            doc.set_cursor_position(Position::new(1, 0));
            doc.select_line();
            if reversed {
                let c = doc.primary_cursor();
                doc.cursors = vec![Cursor::selection(c.head, c.anchor)];
            }
            if up {
                assert!(doc.move_lines_up());
                assert_eq!(doc.buffer.text(), "βb\na\r\ncc\r\nz");
            } else {
                assert!(doc.move_lines_down());
                assert_eq!(doc.buffer.text(), "a\r\ncc\r\nβb\nz");
            }
            assert_eq!(doc.primary_cursor().selected_text(&doc.buffer), "βb\n");
            assert_eq!(doc.primary_cursor().is_reversed(), reversed);
            assert!(doc.undo());
            assert_eq!(doc.buffer.text(), original);
        }
    }
}

#[test]
fn moving_whole_line_to_unterminated_eof_keeps_separator_and_valid_selection() {
    let mut doc =
        EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, "α\nβ\r\nz");
    doc.set_cursor_position(Position::new(1, 0));
    doc.select_line();
    assert!(doc.move_lines_down());
    assert_eq!(doc.buffer.text(), "α\nz\r\nβ");
    assert_eq!(doc.primary_cursor().selected_text(&doc.buffer), "β");
    assert_eq!(doc.primary_cursor().end(), doc.buffer.len_chars());
}

#[test]
fn phase2_line_actions_and_disjoint_multi_cursor_move() {
    use vsr_editor::CaseTransform;

    let mut doc = EditorDocument::from_text(
        DocumentId::new(10),
        None,
        LanguageId::Rust,
        "alpha\nbeta\ngamma\ndelta\nepsilon",
    );

    // Disjoint multi-cursor move up: lines 1 ("beta") and 3 ("delta").
    doc.cursors = vec![
        Cursor::collapsed(doc.buffer.line_to_char(1)),
        Cursor::collapsed(doc.buffer.line_to_char(3)),
    ];
    assert!(doc.move_lines_up());
    assert_eq!(doc.buffer.text(), "beta\nalpha\ndelta\ngamma\nepsilon");
    assert!(doc.move_lines_down());
    assert_eq!(doc.buffer.text(), "alpha\nbeta\ngamma\ndelta\nepsilon");

    // Delete lines with single cursor.
    doc.set_cursor_position(Position::new(1, 2));
    doc.delete_lines();
    assert_eq!(doc.buffer.text(), "alpha\ngamma\ndelta\nepsilon");

    // Insert line above & below.
    doc.set_cursor_position(Position::new(1, 0));
    doc.insert_line_above();
    doc.insert_text("// top");
    assert_eq!(doc.buffer.line_content(1), "// top");
    doc.insert_line_below();
    doc.insert_text("// bottom");
    assert_eq!(doc.buffer.line_content(2), "// bottom");

    // Select line & join lines.
    doc.set_cursor_position(Position::new(0, 0));
    doc.select_line();
    assert_eq!(doc.primary_cursor().selected_text(&doc.buffer), "alpha\n");

    let mut join_doc = EditorDocument::from_text(
        DocumentId::new(11),
        None,
        LanguageId::Rust,
        "let x =\n    42;\n    // ok",
    );
    join_doc.set_selection(Position::new(0, 0), Position::new(1, 5));
    join_doc.join_lines();
    assert_eq!(join_doc.buffer.text(), "let x = 42;\n    // ok");

    // Case transforms.
    let mut case_doc =
        EditorDocument::from_text(DocumentId::new(12), None, LanguageId::PlainText, "hello world");
    case_doc.set_selection(Position::new(0, 0), Position::new(0, 11));
    case_doc.transform_case(CaseTransform::Upper);
    assert_eq!(case_doc.buffer.text(), "HELLO WORLD");
    case_doc.transform_case(CaseTransform::Title);
    assert_eq!(case_doc.buffer.text(), "Hello World");
    case_doc.transform_case(CaseTransform::Lower);
    assert_eq!(case_doc.buffer.text(), "hello world");

    // Block comment toggle (Rust `/* */`).
    let mut blk =
        EditorDocument::from_text(DocumentId::new(13), None, LanguageId::Rust, "let a = 1;");
    blk.set_selection(Position::new(0, 0), Position::new(0, 10));
    assert!(blk.toggle_block_comment());
    assert_eq!(blk.buffer.text(), "/* let a = 1; */");
    assert!(blk.toggle_block_comment());
    assert_eq!(blk.buffer.text(), "let a = 1;");
}

#[test]
fn phase2_pending_syntax_edits_and_multibyte_byte_columns() {
    let mut doc =
        EditorDocument::from_text(DocumentId::new(20), None, LanguageId::Rust, "let s = \"🌍\";\n");
    doc.auto_closing_brackets = false;
    // Place cursor after the closing quote (char col 11, byte col 14 because 🌍 is 4 bytes).
    doc.set_cursor_position(Position::new(0, 11));
    doc.insert_text(";");
    let edits = doc.take_pending_syntax_edits();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].start_byte, 14);
    assert_eq!(edits[0].start_pos, Position::new(0, 14));
    assert_eq!(edits[0].old_end_byte, 14);
    assert_eq!(edits[0].new_end_byte, 15);
    assert!(!doc.has_pending_syntax_edits());

    assert!(doc.undo());
    let undo_edits = doc.take_pending_syntax_edits();
    assert_eq!(undo_edits.len(), 1);
    assert_eq!(undo_edits[0].old_end_byte, 15);
    assert_eq!(undo_edits[0].new_end_byte, 14);

    assert!(doc.redo());
    let redo_edits = doc.take_pending_syntax_edits();
    assert_eq!(redo_edits.len(), 1);
    assert_eq!(redo_edits[0].new_end_byte, 15);
}

#[test]
fn phase2_save_whitespace_rules_edge_cases() {
    let mut doc =
        EditorDocument::from_text(DocumentId::new(30), None, LanguageId::Rust, "a   \nb\t ");
    assert!(doc.apply_save_whitespace_rules(true, true));
    assert_eq!(doc.buffer.text(), "a\nb\n");
    // Running again is a no-op.
    assert!(!doc.apply_save_whitespace_rules(true, true));

    // Trailing blank line with spaces only: must NOT double-append newline.
    let mut doc2 =
        EditorDocument::from_text(DocumentId::new(31), None, LanguageId::Rust, "hello\n   ");
    assert!(doc2.apply_save_whitespace_rules(true, true));
    assert_eq!(doc2.buffer.text(), "hello\n");
}

#[test]
fn phase2_rope_streaming_brackets_on_large_buffer() {
    let mut big = String::with_capacity(50_000 * 16);
    for i in 0..50_000 {
        big.push_str("fn f");
        big.push_str(&i.to_string());
        big.push_str("() { (1) }\n");
    }
    let buf = TextBuffer::from_text(&big);
    let spans = colorize_brackets_in_lines(&buf, 49_990, 50_000);
    assert!(!spans.is_empty());
    assert!(spans.iter().all(|s| !s.unmatched));
}

#[test]
fn status_bar_encoding_and_eol_changes_round_trip() {
    use vsr_editor::EncodingInfo;
    let original = "a\n🌍\nline";
    let mut doc = EditorDocument::from_bytes(DocumentId(1), None, original.as_bytes());
    doc.set_selection(Position::new(1, 1), Position::new(2, 3));
    let before = doc.core_selections();
    doc.set_line_ending(LineEnding::Crlf);
    assert_eq!(doc.core_selections(), before);
    assert_eq!(doc.to_save_bytes(), "a\r\n🌍\r\nline".as_bytes());
    assert!(doc.is_dirty());
    assert!(doc.undo());
    assert_eq!(doc.line_ending(), LineEnding::Lf);
    assert_eq!(doc.to_save_bytes(), original.as_bytes());
    assert!(!doc.is_dirty());
    assert!(doc.redo());
    assert_eq!(doc.line_ending(), LineEnding::Crlf);
    assert_eq!(doc.core_selections(), before);
    doc.mark_saved();
    doc.encoding = EncodingInfo::Utf8Bom;
    assert!(doc.is_dirty());
    assert!(doc.to_save_bytes().starts_with(&UTF8_BOM));
    doc.mark_saved();
    assert!(!doc.is_dirty());
}

#[test]
fn replace_one_matches_regex_in_document_context_and_rejects_stale_hits() {
    // At a slice boundary /^/ would win the alternation and change the capture.
    let mut doc =
        EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "я🐾x!");
    let opts = FindOptions { query: "^x|(x)".into(), use_regex: true, ..Default::default() };
    let hit = doc.find_matches(&opts).unwrap().remove(0);
    assert!(doc.replace_one(&opts, &hit, "<$1>").unwrap());
    assert_eq!(doc.buffer.text(), "я🐾<x>!");
    assert!(!doc.replace_one(&opts, &hit, "?").unwrap());
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "я🐾x!");
    assert!(doc.redo());
    assert_eq!(doc.buffer.text(), "я🐾<x>!");
}

#[test]
fn overlapping_backspaces_do_not_delete_neighbor_or_corrupt_undo() {
    let mut doc =
        EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "я()🔑!");
    doc.cursors = vec![Cursor::collapsed(2), Cursor::collapsed(3)];
    doc.backspace();
    assert_eq!(doc.buffer.text(), "я🔑!");
    assert_eq!(doc.cursors, [Cursor::collapsed(1)]);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "я()🔑!");
    assert!(doc.redo());
    assert_eq!(doc.buffer.text(), "я🔑!");
}

#[test]
fn next_occurrence_wraps_past_selected_matches_and_keeps_adjacent_hits() {
    let mut doc =
        EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "яя я я");
    doc.cursors = vec![Cursor::selection(5, 6)];
    for n in 2..=4 {
        assert!(doc.add_next_occurrence());
        assert_eq!(doc.cursors.len(), n);
    }
    assert!(!doc.add_next_occurrence());
    doc.insert_text("🌍");
    assert_eq!(doc.buffer.text(), "🌍🌍 🌍 🌍");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "яя я я");
}

#[test]
fn forward_delete_at_both_halves_of_crlf_preserves_next_line() {
    let mut doc =
        EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "я\r\n🔑!");
    doc.cursors = vec![Cursor::collapsed(1), Cursor::collapsed(2)];
    doc.delete_forward();
    assert_eq!(doc.buffer.text(), "я🔑!");
    assert_eq!(doc.cursors, [Cursor::collapsed(1)]);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "я\r\n🔑!");
}

#[test]
fn duplicate_full_lines_moves_both_selection_endpoints() {
    let mut doc = EditorDocument::from_text(
        DocumentId::new(1),
        None,
        LanguageId::PlainText,
        "aaa\r\nbbb\r\nccc",
    );
    doc.cursors = vec![Cursor::selection(5, 0), Cursor::collapsed(13)];
    doc.duplicate_lines_down();
    assert_eq!(doc.buffer.text(), "aaa\r\naaa\r\nbbb\r\nccc\r\nccc");
    assert_eq!(doc.cursors, [Cursor::selection(10, 5), Cursor::collapsed(23)]);
}

#[test]
fn joining_and_changing_case_preserve_unedited_cursors() {
    use vsr_editor::CaseTransform;
    let mut doc = EditorDocument::from_text(
        DocumentId::new(1),
        None,
        LanguageId::PlainText,
        "ß + ABC\n  b\nlast",
    );
    doc.cursors = vec![Cursor::selection(0, 1), Cursor::selection(4, 7), Cursor::collapsed(14)];
    doc.transform_case(CaseTransform::Upper);
    assert_eq!(doc.buffer.text(), "SS + ABC\n  b\nLAST");
    assert_eq!(
        doc.cursors,
        [Cursor::selection(0, 2), Cursor::selection(5, 8), Cursor::collapsed(17)]
    );

    doc.cursors = vec![Cursor::collapsed(0), Cursor::collapsed(15)];
    doc.join_lines();
    assert_eq!(doc.buffer.text(), "SS + ABC b\nLAST");
    assert_eq!(doc.cursors, [Cursor::collapsed(8), Cursor::collapsed(13)]);
}

#[test]
fn line_comment_add_round_trips_mixed_reversed_selection_bom_and_markers() {
    use vsr_editor::document::Breakpoint;
    let original = "\u{feff}\t// старое 😀\r\n    let n = 1;\r\n\r\n// outside\r\n";
    let mut doc =
        EditorDocument::from_bytes(DocumentId::new(1), Some("main.rs".into()), original.as_bytes());
    doc.set_selection(Position::new(3, 0), Position::new(0, 0));
    doc.breakpoints.set(0, Breakpoint::PendingCondition("n > 0".into()));
    doc.breakpoints.set(1, Breakpoint::Log("line {n}".into()));
    let points = doc.breakpoints.clone();
    let before = doc.cursors.clone();
    assert!(doc.add_line_comment());
    let layered = "\u{feff}\t// // старое 😀\r\n //    let n = 1;\r\n\r\n// outside\r\n";
    assert_eq!(doc.to_save_bytes(), layered.as_bytes());
    assert!(doc.primary_cursor().is_reversed());
    assert_eq!(doc.primary_cursor().anchor, doc.buffer.line_to_char(3));
    assert_eq!(doc.breakpoints, points);
    assert!(doc.remove_line_comment());
    assert_eq!(doc.to_save_bytes(), original.as_bytes());
    assert_eq!(doc.cursors, before);
    assert!(doc.undo());
    assert_eq!(doc.to_save_bytes(), layered.as_bytes());
    assert!(doc.undo());
    assert_eq!(doc.cursors, before);
    assert_eq!(doc.to_save_bytes(), original.as_bytes());
    assert!(!doc.is_dirty());
    assert!(doc.redo());
    assert!(doc.redo());
    assert_eq!(doc.breakpoints, points);
    assert_eq!(doc.to_save_bytes(), original.as_bytes());
}

#[test]
fn line_comment_remove_skips_plain_lines_and_preserves_noop_history() {
    let mut doc = EditorDocument::from_text(
        DocumentId::new(1),
        None,
        LanguageId::Sql,
        "-- α😀\nplain\n\t--x\n\u{a0}-- y",
    );
    doc.cursors = vec![
        Cursor::collapsed(1),
        Cursor::collapsed(5),
        Cursor::collapsed(8),
        Cursor::selection(doc.buffer.len_chars(), doc.buffer.line_to_char(2)),
    ];
    let original = doc.cursors.clone();
    assert!(doc.remove_line_comment());
    assert_eq!(doc.buffer.text(), "α😀\nplain\n\tx\n\u{a0}-- y");
    assert_eq!(
        doc.cursors,
        [
            Cursor::collapsed(0),
            Cursor::collapsed(2),
            Cursor::collapsed(5),
            Cursor::selection(doc.buffer.len_chars(), doc.buffer.line_to_char(2))
        ]
    );
    let version = doc.version;
    let _ = doc.take_journal();
    let after = doc.cursors.clone();
    assert!(!doc.remove_line_comment());
    assert_eq!(doc.version, version);
    assert_eq!(doc.cursors, after);
    assert!(doc.take_journal().is_empty());
    assert!(doc.undo());
    assert_eq!(doc.cursors, original);
    assert!(!doc.is_dirty());
    assert!(doc.redo());
    assert_eq!(doc.cursors, after);
}

#[test]
fn line_comment_force_add_and_toggle_use_one_mode_across_all_carets() {
    let mut doc = EditorDocument::from_text(
        DocumentId::new(1),
        None,
        LanguageId::Python,
        "# first\nskip\nlast",
    );
    doc.cursors = vec![Cursor::collapsed(0), Cursor::collapsed(4), Cursor::collapsed(14)];
    assert!(doc.toggle_line_comment());
    assert_eq!(doc.buffer.text(), "# # first\nskip\n# last");
    assert!(doc.add_line_comment());
    assert_eq!(doc.buffer.text(), "# # # first\nskip\n# # last");
    assert!(doc.remove_line_comment());
    assert!(doc.toggle_line_comment());
    assert_eq!(doc.buffer.text(), "# first\nskip\nlast");
    assert_eq!(doc.cursors, [Cursor::collapsed(0), Cursor::collapsed(4), Cursor::collapsed(14)]);
    let mut empty = EditorDocument::from_text(DocumentId::new(2), None, LanguageId::Python, "");
    assert!(empty.add_line_comment());
    assert_eq!(empty.buffer.text(), "# ");
    assert!(empty.remove_line_comment());
    assert_eq!(empty.buffer.text(), "");
    empty.language = LanguageId::Json;
    assert!(!empty.add_line_comment());
    assert!(!empty.remove_line_comment());
}

#[test]
fn line_comment_respects_unicode_whitespace_without_deleting_any_of_it() {
    let mut doc =
        EditorDocument::from_text(DocumentId::new(1), None, LanguageId::Rust, "\u{a0}// foo");
    assert!(doc.toggle_line_comment());
    assert_eq!(doc.buffer.text(), "// \u{a0}// foo");
    assert!(doc.toggle_line_comment());
    assert_eq!(doc.buffer.text(), "\u{a0}// foo");
}
