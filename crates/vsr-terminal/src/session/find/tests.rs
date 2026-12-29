use super::*;

fn screen(rows: u16, cols: u16, history: usize, text: &str) -> Screen {
    let mut screen = Screen::new(rows, cols, history);
    screen.parser.process(text.as_bytes());
    screen
}

fn finish(find: &mut TerminalFind, screen: &mut Screen) -> (usize, usize, bool) {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        find.update(screen);
        if let Some(result) = find.progress() {
            return result;
        }
        assert!(Instant::now() < deadline, "terminal search stalled");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn terminal_find_word_escapes_literals_and_uses_unicode_boundaries() {
    let mut grid = screen(3, 42, 0, "ёж! ЁЖ_1 яёж ёж2\r\nA.B axb a.b_c\r\ne\u{301} e");
    let mut find = TerminalFind::default();
    for (query, row, cols) in [("ЁЖ", 0, 0..2), ("a.b", 1, 0..3), ("e", 2, 2..3)] {
        find.set_query(query, true, false);
        assert_eq!(finish(&mut find, &mut grid), (1, 1, false));
        assert_eq!(find.highlights(0, row, 42).next(), Some((cols, true)));
    }
    find.set_query(r"ё[жз]", true, true);
    assert_eq!(finish(&mut find, &mut grid), (1, 1, false));
    find.set_query(r"ё[жз]", false, true);
    assert_eq!(finish(&mut find, &mut grid), (4, 4, false));
}

#[test]
fn terminal_find_regex_maps_utf8_wide_marks_gaps_and_soft_wraps() {
    let mut grid = screen(4, 6, 0, "a界e\u{301}ЯzЮ\r\n2\r\n\x1b[4G界");
    let mut find = TerminalFind::default();
    find.set_query(r"界e\p{M}яzю$", false, true);
    assert_eq!(finish(&mut find, &mut grid), (1, 1, false));
    assert_eq!(find.highlights(0, 0, 6).next(), Some((1..6, true)));
    assert_eq!(find.highlights(0, 1, 6).next(), Some((0..1, true)));
    find.set_query("\u{301}", false, true);
    assert_eq!(finish(&mut find, &mut grid), (1, 1, false));
    assert_eq!(find.highlights(0, 0, 6).next(), Some((3..4, true)));
    find.set_query(r"^ {3}界$", false, true);
    assert_eq!(finish(&mut find, &mut grid), (1, 1, false));
    assert_eq!(find.highlights(0, 3, 6).next(), Some((0..5, true)));
    for query in [r"^ю", r"z$", r"ю\s*2", r"^|$", r"\b", ""] {
        find.set_query(query, false, true);
        assert_eq!(finish(&mut find, &mut grid), (0, 0, false), "{query:?}");
        assert_eq!(find.error(), None);
    }
}

#[test]
fn terminal_find_regex_limits_and_invalid_queries_leave_no_stale_results() {
    let mut grid = screen(3, 80, 400, &format!("{}tail\r\ntail", "x".repeat(30_000)));
    grid.parser.screen_mut().set_scrollback(8);
    let mut find = TerminalFind::default();
    find.set_query("tail$", false, true);
    find.update(&mut grid);
    assert_eq!(find.progress(), None);
    assert_eq!(grid.parser.screen().scrollback(), 8);
    assert_eq!(finish(&mut find, &mut grid), (1, 1, false));
    assert!(find.skipped_lines());
    for query in ["[", "a{99999999}", &"a".repeat(TerminalFind::QUERY_LIMIT + 1)] {
        find.set_query(query, false, true);
        assert_eq!(finish(&mut find, &mut grid), (0, 0, false));
        assert!(find.error().is_some(), "{query}");
        assert!(find.highlights(0, 2, 80).next().is_none());
    }
    find.set_query(r"ta)|(?:il", true, true);
    assert_eq!(finish(&mut find, &mut grid), (0, 0, false));
    assert_eq!(find.error(), Some("Invalid regex"));
    find.set_query("tail", false, false);
    assert_eq!(finish(&mut find, &mut grid), (2, 2, false));
    assert!(!find.skipped_lines() && find.error().is_none());
}

#[test]
fn terminal_find_regex_keeps_partial_lines_between_pages_and_discards_stale_jobs() {
    let text = format!("{}{}tail\r\nlast", "x\r\n".repeat(127), "A".repeat(128));
    let mut grid = screen(4, 128, 300, &text);
    let mut find = TerminalFind::default();
    find.set_query("(", false, true);
    find.update(&mut grid);
    assert_eq!(find.progress(), None);
    find.set_query(r"^a{128}tail$", true, true);
    assert_eq!(finish(&mut find, &mut grid), (1, 1, false));
    assert_eq!(find.highlights(0, 1, 128).next(), Some((0..128, true)));
    assert_eq!(find.highlights(0, 2, 128).next(), Some((0..4, true)));

    find.set_query(r"x|clean", false, true);
    find.update(&mut grid);
    assert_eq!(find.progress(), None);
    for _ in 0..10 {
        grid.parser.process(b"x");
        grid.revision += 1;
        find.update(&mut grid);
        assert_eq!(find.progress(), None);
        assert_eq!(find.next, 0);
    }
    grid.parser.process(b"\x1b[?1049h\x1b[Hclean clean");
    grid.revision += 1;
    find.step(false);
    assert_eq!(finish(&mut find, &mut grid), (1, 2, false));
    assert_eq!(find.highlights(0, 0, 128).collect::<Vec<_>>(), vec![(0..5, true), (6..11, false)]);
}

#[test]
fn terminal_find_regex_retains_latest_hits_and_reveals_older_matches() {
    let mut grid = screen(3, 100, 400, &format!("{}\r\n", "a".repeat(90)).repeat(220));
    let mut find = TerminalFind::default();
    find.set_query("a", false, true);
    assert_eq!(finish(&mut find, &mut grid), (MAX_HITS, MAX_HITS, true));
    find.step(false);
    assert_eq!(finish(&mut find, &mut grid), (1, MAX_HITS, true));
    assert!(grid.parser.screen().scrollback() > 90);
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
