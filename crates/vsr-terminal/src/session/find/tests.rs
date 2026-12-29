use super::*;

fn screen(rows: u16, cols: u16, history: usize, text: &str) -> Screen {
    let mut screen = Screen::new(rows, cols, history);
    screen.parser.process(text.as_bytes());
    screen
}

#[test]
fn terminal_find_deep_history_preserves_title_and_bell_metadata() {
    let mut screen = screen(2, 20, 100, "\x1b]0;Orbit\x07\x07start\r\n");
    screen.parser.process("row\r\n".repeat(90).as_bytes());
    screen.parser.process(b"\x1b]2;Mission\x07\x07");
    let mut find = TerminalFind::new("start");
    find.update(&mut screen);
    assert_eq!(find.progress(), Some((1, 1, false)));
    assert!(screen.parser.screen().scrollback() > 80);
    assert_eq!(screen.parser.screen().cell(0, 0).unwrap().contents(), "s");
    assert_eq!(screen.parser.callbacks().title, "Mission");
    assert_eq!(screen.parser.callbacks().bells, 2);
}

#[test]
fn terminal_find_scrolls_by_match_and_preserves_manual_scroll() {
    let mut screen = screen(2, 20, 6, "One\r\n2\r\n3\r\n4\r\n5\r\n6\r\nONE\r\n8");
    let mut find = TerminalFind::new("one");
    find.update(&mut screen);
    assert_eq!(find.progress(), Some((2, 2, false)));
    assert_eq!(screen.parser.screen().scrollback(), 0);
    find.step(false);
    find.update(&mut screen);
    assert_eq!(find.progress(), Some((1, 2, false)));
    assert_eq!(screen.parser.screen().scrollback(), 6);
    assert_eq!(find.highlights(6, 0, 20).next(), Some((0..3, true)));
    screen.parser.screen_mut().set_scrollback(3);
    find.update(&mut screen);
    assert_eq!(screen.parser.screen().scrollback(), 3);
    assert!(find.highlights(3, 0, 20).next().is_none());
    find.step(true);
    find.update(&mut screen);
    assert_eq!(screen.parser.screen().scrollback(), 0);
    assert_eq!(find.progress(), Some((2, 2, false)));
}

#[test]
fn terminal_find_reveals_matches_after_resize_when_the_row_leaves_the_view() {
    let mut screen = screen(5, 16, 20, "on\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8");
    let mut find = TerminalFind::new("on");
    find.update(&mut screen);
    assert_eq!(find.progress(), Some((1, 1, false)));
    screen.parser.screen_mut().set_scrollback(0);
    screen.parser.set_size(2.try_into().unwrap(), 12.try_into().unwrap());
    screen.revision += 1;
    find.update(&mut screen);
    assert_eq!(find.progress(), Some((1, 1, false)));
    let offset = screen.parser.screen().scrollback();
    assert_eq!(find.highlights(offset, 0, 12).next(), Some((0..2, true)));
}

#[test]
fn terminal_find_unicode_columns_wraps_boundaries_and_retention() {
    let mut screen = screen(3, 6, 0, "discard\r\na界e\u{301}ЯzЮ\r\n2");
    let mut find = TerminalFind::new("界e\u{301}яzю");
    find.update(&mut screen);
    assert_eq!(find.highlights(0, 0, 6).next(), Some((1..6, true)));
    assert_eq!(find.highlights(0, 1, 6).next(), Some((0..1, true)));
    for query in ["ю2", "discard", "  ", ""] {
        let mut find = TerminalFind::new(query);
        find.update(&mut screen);
        assert_eq!(find.progress(), Some((0, 0, false)));
    }
}

#[test]
fn terminal_find_yields_bounds_hits_and_restarts_after_revision_change() {
    let mut screen = screen(5, 100, 400, &"a".repeat(30_000));
    screen.parser.screen_mut().set_scrollback(2);
    let mut find = TerminalFind::new("a");
    find.update(&mut screen);
    assert_eq!(find.progress(), None);
    assert_eq!(screen.parser.screen().scrollback(), 2);
    assert_eq!(find.hits.len(), MAX_HITS);
    find.step(false);
    find.update(&mut screen);
    assert_eq!(find.progress(), Some((1, MAX_HITS, true)));
    screen.parser.screen_mut().set_scrollback(0);
    screen.parser.process(b"\r\n");
    screen.revision += 1;
    find.update(&mut screen);
    assert_eq!(find.progress(), None);
    screen.parser.process(b"\x1b[?1049h\x1b[Hclean");
    screen.revision += 1;
    find.update(&mut screen);
    assert_eq!(find.progress(), Some((1, 1, false)));
    assert_eq!(find.highlights(0, 0, 100).next(), Some((3..4, true)));
    let long = TerminalFind::new(&"界".repeat(100_000));
    assert_eq!(long.needle.len(), TerminalFind::QUERY_LIMIT);
}
