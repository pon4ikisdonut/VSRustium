use super::*;

fn setup(source: &str) -> (egui::Context, VsrAppState, f32) {
    let (ctx, mut state) = editor();
    state.settings.editor_font_size = 14.;
    state.settings.editor_line_numbers = LineNumbers::Off;
    state.settings.editor_word_wrap = WordWrap::Off;
    state.settings.editor_sticky_scroll_enabled = false;
    state.settings.editor_minimap_enabled = false;
    let doc = state.active_doc_mut().unwrap();
    *doc = EditorDocument::from_text(doc.id, None, doc.language, source);
    frame(&ctx, &mut state, vec![]);
    let cell = ctx.fonts(|f| f.glyph_width(&FontId::monospace(14.), 'M').round());
    (ctx, state, cell)
}

fn point(cell: f32, row: usize, column: usize) -> egui::Pos2 {
    pos2(54. + column as f32 * cell, 17. + row as f32 * 19.)
}

fn press(pos: egui::Pos2, shift: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers { alt: true, shift, ..Modifiers::NONE },
    }
}

// Release modifiers before the mouse button: the initial press owns the gesture.
fn drag(ctx: &egui::Context, state: &mut VsrAppState, start: egui::Pos2, end: egui::Pos2) {
    frame(ctx, state, vec![Event::PointerMoved(start), press(start, true)]);
    frame(ctx, state, vec![Event::PointerMoved(end)]);
    frame(ctx, state, vec![pointer(end, false)]);
}

fn selected(state: &VsrAppState) -> Vec<String> {
    let doc = state.active_doc().unwrap();
    doc.cursors.iter().map(|cursor| cursor.selected_text(&doc.buffer)).collect()
}

#[test]
fn column_drag_uses_tab_stops_clips_short_rows_and_undo_restores_direction() {
    let source = "α\tbcde\r\n12\r\nЖ😀xy日Z\r\n    7890\r\n\r\n0000tail";
    let (ctx, mut state, cell) = setup(source);
    let start = point(cell, 0, 4);
    let end = point(cell, 5, 6);
    for (from, to, reverse) in [(start, end, false), (end, start, true)] {
        drag(&ctx, &mut state, from, to);
        assert_eq!(selected(&state), ["bc", "日Z", "78", "ta"]);
        let doc = state.active_doc().unwrap();
        let cursors = doc.cursors.clone();
        assert!(cursors.iter().all(|c| c.is_reversed() == reverse));
        let before = doc.history.undo_len();
        frame(&ctx, &mut state, vec![Event::Text("!".into())]);
        let doc = state.active_doc_mut().unwrap();
        assert_eq!(doc.history.undo_len(), before + 1);
        assert_eq!(doc.buffer.text(), "α\t!de\r\n12\r\nЖ😀xy!\r\n    !90\r\n\r\n0000!il");
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), source);
        assert_eq!(doc.cursors, cursors);
        assert!(!doc.is_dirty());
    }
}

#[test]
fn column_drag_escape_cancels_while_held_and_collapses_after_release() {
    let (ctx, mut state, cell) = setup("aaa\nb\n\ncccc");
    let start = point(cell, 0, 2);
    let end = point(cell, 3, 2);
    let doc = state.active_doc_mut().unwrap();
    doc.set_selection(vsr_core::Position::new(0, 1), vsr_core::Position::new(0, 0));
    let before = doc.cursors.clone();
    frame(&ctx, &mut state, vec![Event::PointerMoved(start), press(start, true)]);
    frame(&ctx, &mut state, vec![Event::PointerMoved(end)]);
    assert_eq!(state.active_doc().unwrap().cursors.len(), 4);
    frame(&ctx, &mut state, vec![key(Key::Escape, Modifiers::NONE)]);
    assert_eq!(state.active_doc().unwrap().cursors, before);
    let other = point(cell, 3, 4);
    frame(&ctx, &mut state, vec![Event::PointerMoved(other)]);
    frame(&ctx, &mut state, vec![pointer(other, false)]);
    assert_eq!(state.active_doc().unwrap().cursors, before);
    drag(&ctx, &mut state, start, end);
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.cursors.iter().map(|c| c.head).collect::<Vec<_>>(), [2, 5, 6, 9]);
    frame(&ctx, &mut state, vec![key(Key::Escape, Modifiers::NONE)]);
    assert_eq!(state.active_doc().unwrap().cursors, [Cursor::collapsed(2)]);
}

#[test]
fn column_drag_escape_restores_multiple_cursors_even_for_a_single_row() {
    let (ctx, mut state, cell) = setup("abcd\n1234");
    let start = point(cell, 0, 1);
    let end = point(cell, 0, 3);
    let previous = vec![Cursor::collapsed(0), Cursor::collapsed(6)];
    state.active_doc_mut().unwrap().cursors = previous.clone();
    frame(&ctx, &mut state, vec![Event::PointerMoved(start), press(start, true)]);
    frame(&ctx, &mut state, vec![Event::PointerMoved(end)]);
    assert_eq!(selected(&state), ["bc"]);
    frame(&ctx, &mut state, vec![key(Key::Escape, Modifiers::NONE)]);
    assert_eq!(state.active_doc().unwrap().cursors, previous);
    frame(&ctx, &mut state, vec![pointer(end, false)]);
    assert_eq!(state.active_doc().unwrap().cursors, previous);
    frame(&ctx, &mut state, vec![key(Key::Escape, Modifiers::NONE)]);
    assert_eq!(state.active_doc().unwrap().cursors, [Cursor::collapsed(0)]);
}

#[test]
fn column_drag_respects_folded_lines_and_wrap_boundaries() {
    let (ctx, mut state, cell) = setup("fn a() {\n    hidden();\n}\nvisible");
    let doc = state.active_doc_mut().unwrap();
    doc.language = LanguageId::Rust;
    doc.folded_lines.insert(0);
    drag(&ctx, &mut state, point(cell, 0, 0), point(cell, 1, 2));
    assert_eq!(selected(&state), ["fn", "vi"]);
    frame(&ctx, &mut state, vec![Event::Text("Z".into())]);
    assert_eq!(state.active_doc().unwrap().buffer.line_content(1), "    hidden();");
    state.settings.editor_word_wrap = WordWrap::On;
    let doc = state.active_doc_mut().unwrap();
    doc.folded_lines.clear();
    doc.replace_all_text(&"Ж".repeat(300));
    doc.scroll.first_visible_line = 0;
    click(&ctx, &mut state, point(cell, 1, 0));
    let width = state.active_doc().unwrap().primary_cursor().head;
    assert!((10..150).contains(&width));
    drag(&ctx, &mut state, point(cell, 0, 2), point(cell, 2, 4));
    let doc = state.active_doc().unwrap();
    assert_eq!(selected(&state), ["ЖЖ", "ЖЖ", "ЖЖ"]);
    assert_eq!(doc.cursors[1].range(), (width + 2, width + 4));
    assert_eq!(doc.cursors[2].range(), (2 * width + 2, 2 * width + 4));
}

#[test]
fn column_drag_alt_click_and_plain_drag_are_distinct() {
    let (ctx, mut state, cell) = setup("abc\n123");
    let start = point(cell, 0, 0);
    let end = point(cell, 1, 1);
    for count in [2, 1] {
        frame(&ctx, &mut state, vec![Event::PointerMoved(end), press(end, false)]);
        frame(&ctx, &mut state, vec![pointer(end, false)]);
        assert_eq!(state.active_doc().unwrap().cursors.len(), count);
    }
    drag(&ctx, &mut state, start, end);
    assert_eq!(selected(&state), ["a", "1"]);
    frame(&ctx, &mut state, vec![Event::PointerMoved(start), pointer(start, true)]);
    frame(&ctx, &mut state, vec![Event::PointerMoved(end)]);
    frame(&ctx, &mut state, vec![pointer(end, false)]);
    assert_eq!(selected(&state), ["abc\n1"]);
}

#[test]
fn column_drag_uses_horizontal_scroll_and_cancels_stale_gestures() {
    let (ctx, mut state, cell) = setup(&format!("0123456789\nabcdefghij\n{}", "x".repeat(300)));
    state.active_doc_mut().unwrap().scroll.offset_x = cell * 3.;
    let start = point(cell, 0, 1);
    let end = point(cell, 1, 4);
    drag(&ctx, &mut state, start, end);
    assert_eq!(selected(&state), ["456", "efg"]);
    frame(&ctx, &mut state, vec![Event::PointerMoved(start), press(start, true)]);
    let doc = state.active_doc_mut().unwrap();
    doc.replace_all_text("other text");
    let before = doc.cursors.clone();
    frame(&ctx, &mut state, vec![Event::PointerMoved(end)]);
    frame(&ctx, &mut state, vec![pointer(end, false)]);
    assert_eq!(state.active_doc().unwrap().cursors, before);
}

#[test]
fn column_drag_and_alt_click_match_fractional_tab_hits_and_keep_cursors_below_eof() {
    let source = "\tabc\n\tdef";
    let (ctx, mut state, cell) = setup(source);
    state.active_doc_mut().unwrap().tab_size = 4;
    // Just left of a four-cell tab's midpoint. Rounding to cell 2 first
    // would move the caret to the far side of the tab.
    let near = |row| point(cell, row, 1) + egui::vec2(cell * 0.75, 0.);
    click(&ctx, &mut state, near(1));
    assert_eq!(state.active_doc().unwrap().primary_cursor().head, 5);
    for pos in [near(0), point(cell, 10, 1)] {
        frame(&ctx, &mut state, vec![Event::PointerMoved(pos), press(pos, false)]);
        frame(&ctx, &mut state, vec![pointer(pos, false)]);
    }
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.cursors.iter().map(|c| c.head).collect::<Vec<_>>(), [0, 5, 9]);
    drag(&ctx, &mut state, near(0), point(cell, 1, 5));
    assert_eq!(selected(&state), ["\ta", "\td"]);
    frame(&ctx, &mut state, vec![Event::Text("!".into())]);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "!bc\n!ef");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), source);
    assert_eq!(selected(&state), ["\ta", "\td"]);
}

#[test]
fn column_drag_escape_clears_the_only_row_with_real_text() {
    let (ctx, mut state, cell) = setup("a\n12345\nb");
    drag(&ctx, &mut state, point(cell, 0, 2), point(cell, 2, 4));
    assert_eq!(selected(&state), ["34"]);
    frame(&ctx, &mut state, vec![key(Key::Escape, Modifiers::NONE)]);
    assert_eq!(state.active_doc().unwrap().cursors, [Cursor::collapsed(6)]);
    frame(&ctx, &mut state, vec![Event::Text("!".into())]);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "a\n1234!5\nb");
}
