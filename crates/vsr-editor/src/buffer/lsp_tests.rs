use super::*;

// Independent model: consume scalars, never query Ropey's lines or UTF-16
// indices. Tree-sitter uses LF and byte columns even inside a CRLF pair.
fn check(buffer: &TextBuffer) {
    let source = buffer.text();
    let mut pos = Position::zero();
    let mut syntax = Position::zero();
    let mut byte = 0;
    let mut previous_cr = false;
    for (index, ch) in source.chars().enumerate() {
        assert_eq!(buffer.syntax_point(byte), syntax, "{source:?} at byte {byte}");
        if previous_cr && ch == '\n' {
            assert_eq!(buffer.char_to_lsp(index), None, "{source:?} inside CRLF");
        } else {
            assert_eq!(buffer.char_to_lsp(index), Some(pos), "{source:?} at {index}");
            assert_eq!(buffer.lsp_to_char(pos), Some(index), "{source:?} at {pos:?}");
            let next_unit = Position::new(pos.line, pos.character + 1);
            if matches!(ch, '\n' | '\r') {
                assert_eq!(buffer.lsp_to_char(next_unit), None, "{source:?} beyond EOL");
                pos = Position::new(pos.line + 1, 0);
            } else {
                if ch.len_utf16() == 2 {
                    assert_eq!(buffer.lsp_to_char(next_unit), None, "{source:?} in surrogate");
                }
                pos.character += ch.len_utf16();
            }
        }
        byte += ch.len_utf8();
        if ch == '\n' {
            syntax = Position::new(syntax.line + 1, 0);
        } else {
            syntax.character += ch.len_utf8();
        }
        previous_cr = ch == '\r';
    }
    let end = source.chars().count();
    assert_eq!(buffer.syntax_point(byte), syntax);
    assert_eq!(buffer.lsp_len_lines(), pos.line + 1);
    assert_eq!(buffer.char_to_lsp(end), Some(pos));
    assert_eq!(buffer.lsp_to_char(pos), Some(end));
    assert_eq!(buffer.char_to_lsp(end + 1), None);
    assert_eq!(buffer.lsp_to_char(Position::new(pos.line, pos.character + 1)), None);
    assert_eq!(buffer.lsp_to_char(Position::new(pos.line + 1, 0)), None);
}

#[test]
fn lsp_exact_coordinates_for_all_breaks_and_utf16_boundaries() {
    for source in [
        "",
        "😀e\u{301}猫",
        "x\r\ny\r\n",
        "\n\r\r\n\r",
        "\u{2028}😀\u{2029}",
        "α\u{b}🐈\u{c}\u{85}🦀\u{2028}\r\u{2029}\nΩ\r\n",
    ] {
        let buffer = TextBuffer::from_text(source);
        check(&buffer);
        assert_eq!(buffer.char_to_lsp(usize::MAX), None);
        assert_eq!(buffer.lsp_to_char(Position::new(usize::MAX, 0)), None);
        assert_eq!(buffer.lsp_to_char(Position::new(0, usize::MAX)), None);
    }
    let buffer = TextBuffer::from_text("a\u{2028}b\nx");
    assert_eq!(buffer.char_to_lsp(2), Some(Position::new(0, 2)));
    assert_eq!(buffer.lsp_to_char(Position::new(1, 0)), Some(4));
    assert_eq!(buffer.char_to_pos(4), Position::new(2, 0));
}

#[test]
fn lsp_maps_follow_crlf_splits_joins_and_unicode_edits() {
    for left in ["", "\r", "\n", "\r\n", "\u{2028}", "\u{b}"] {
        for right in ["", "\n", "\r", "\r\n", "\u{2029}", "\u{85}"] {
            let source = format!("🦀{left}{right}z");
            let mut buffer = TextBuffer::from_text(&source);
            for start in 0..=buffer.len_chars() {
                for insert in ["\r", "\n", "\u{2028}", "猫\r\n\u{c}😀"] {
                    let end = start + insert.chars().count();
                    buffer.insert_char_raw(start, insert);
                    check(&buffer);
                    assert_eq!(buffer.delete_chars(start, end), insert);
                    check(&buffer);
                }
            }
            assert_eq!(buffer.text(), source);
        }
    }
}

#[test]
fn lsp_maps_are_optional_and_released_after_the_last_unusual_break() {
    let mut buffer = TextBuffer::from_text("a\r\nb\nc");
    assert!(buffer.syntax_rows.is_none() && buffer.lsp_rows.is_none());
    buffer.insert_char_raw(2, "X");
    assert!(buffer.syntax_rows.is_some() && buffer.lsp_rows.is_none());
    check(&buffer);
    buffer.replace_chars(1, 2, "\u{2028}");
    let snapshot = buffer.clone();
    assert!(buffer.lsp_rows.is_some());
    check(&buffer);
    buffer.replace_chars(1, 2, "\r");
    assert!(buffer.lsp_rows.is_none());
    check(&buffer);
    buffer.delete_chars(2, 3);
    check(&buffer);
    assert!(buffer.syntax_rows.is_none() && buffer.lsp_rows.is_none());
    check(&snapshot);
}

#[test]
fn lsp_positions_cross_chunks_and_many_editor_rows() {
    let mut buffer = TextBuffer::from_text(&format!("{}\r猫\r\n", "a\u{2028}😀".repeat(2000)));
    assert_eq!(buffer.len_lines(), 2003);
    assert_eq!(buffer.lsp_len_lines(), 3);
    assert_eq!(buffer.char_to_lsp(6000), Some(Position::new(0, 8000)));
    assert_eq!(buffer.lsp_to_char(Position::new(0, 7999)), None);
    assert_eq!(buffer.lsp_to_char(Position::new(1, 0)), Some(6001));
    buffer.insert_char_raw(3000, "\n");
    assert_eq!(buffer.char_to_lsp(6001), Some(Position::new(1, 4000)));
    assert_eq!(buffer.lsp_to_char(Position::new(1, 4000)), Some(6001));
    buffer.delete_chars(0, 6001);
    check(&buffer);
}
