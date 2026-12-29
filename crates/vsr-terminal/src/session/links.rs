use super::*;

#[test]
fn terminal_link_wrapping_tracks_the_viewport_and_never_joins_hidden_rows() {
    let mut grid = Screen::new(2, 8, 24);
    grid.parser.process(b"src/main.rs:7:5");
    let snap = TerminalSession::capture(&mut grid, true, 24);
    assert_eq!(snap.logical_rows(0), Some(0..2));
    assert_eq!(snap.logical_rows(1), Some(0..2));
    grid.parser.process(b"\r\nend");
    let snap = TerminalSession::capture(&mut grid, true, 24);
    assert_eq!(snap.row_text(0), ".rs:7:5");
    assert_eq!(snap.logical_rows(0), None);
    assert_eq!(snap.logical_rows(1), Some(1..2));
    assert_eq!(grid.parser.screen().scrollback(), 0);
    grid.parser.screen_mut().set_scrollback(1);
    let snap = TerminalSession::capture(&mut grid, true, 24);
    assert_eq!(snap.row_text(0), "src/main");
    assert_eq!(snap.logical_rows(1), Some(0..2));
    assert_eq!(grid.parser.screen().scrollback(), 1);
}

#[test]
fn terminal_link_rejects_partial_bottom_combining_and_alternate_screen_rows() {
    let mut grid = Screen::new(2, 8, 24);
    grid.parser.process(b"prefix\r\nsrc/main.txt");
    grid.parser.screen_mut().set_scrollback(1);
    let snap = TerminalSession::capture(&mut grid, true, 24);
    assert_eq!(snap.row_text(1), "src/main");
    assert_eq!(snap.logical_rows(1), None);
    let mut grid = Screen::new(2, 24, 24);
    grid.parser.process("src/e\u{301}.txt\r\nsrc/字.txt".as_bytes());
    let snap = TerminalSession::capture(&mut grid, true, 24);
    assert_eq!(snap.logical_rows(0), None);
    assert_eq!(snap.logical_rows(1), Some(1..2));
    grid.parser.process(b"\x1b[?1049hfile.txt");
    let snap = TerminalSession::capture(&mut grid, true, 24);
    assert!(snap.alternate_screen);
    assert_eq!(snap.logical_rows(0), None);
}
