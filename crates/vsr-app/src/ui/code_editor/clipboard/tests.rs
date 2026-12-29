use super::*;
use crate::state::{Overlay, VsrAppState};
use egui::{Key, RawInput};
use vsr_core::{AppPaths, Position};

fn editor(dir: &tempfile::TempDir, text: &str) -> (Context, VsrAppState) {
    let root = dir.path();
    let paths =
        AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    state.new_untitled_tab();
    state.editor_focused = true;
    let doc = state.active_doc_mut().unwrap();
    *doc = EditorDocument::from_bytes(doc.id, None, text.as_bytes());
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    (ctx, state)
}

// Inspect egui's output before a native backend would write to the OS.
fn frame(ctx: &Context, state: &mut VsrAppState, events: Vec<Event>) -> Vec<String> {
    let input = RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(850., 600.))),
        events,
        ..Default::default()
    };
    let active = state.tabs.iter().position(|tab| Some(tab.id) == state.active_tab).unwrap();
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| super::super::show(state, ui, active, true));
    });
    output
        .platform_output
        .commands
        .into_iter()
        .filter_map(|command| match command {
            OutputCommand::CopyText(text) => Some(text),
            _ => None,
        })
        .collect()
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::CTRL | Modifiers::COMMAND,
    }
}

#[test]
fn empty_selection_clipboard_preserves_crlf_bom_column_and_history() {
    let dir = tempfile::tempdir().unwrap();
    let original = "\u{feff}a🐾b\r\n🌈last";
    let (ctx, mut state) = editor(&dir, original);
    let doc = state.active_doc_mut().unwrap();
    doc.set_cursor_position(Position::new(1, 2));
    doc.breakpoints.insert(0);
    let version = doc.version;
    assert_eq!(frame(&ctx, &mut state, vec![key(Key::C), Event::Copy]), ["🌈last\r\n"]);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.version, version);
    doc.set_cursor_position(Position::new(0, 2));
    frame(&ctx, &mut state, vec![key(Key::V), Event::Paste("🌈last\n".into())]);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "🌈last\r\na🐾b\r\n🌈last");
    assert_eq!(doc.cursor_position(), Position::new(1, 2));
    assert!(doc.breakpoints.contains(&1));
    assert!(doc.undo());
    assert_eq!(doc.to_save_bytes(), original.as_bytes());
    assert_eq!(doc.cursor_position(), Position::new(0, 2));
    assert!(doc.breakpoints.contains(&0));
    assert!(doc.redo());
    frame(&ctx, &mut state, vec![Event::Paste("🌈last\r\n".into())]);
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.buffer.text(), "🌈last\r\n🌈last\r\na🐾b\r\n🌈last");
    assert_eq!(doc.cursor_position(), Position::new(2, 2));
}

#[test]
fn empty_selection_clipboard_uses_destination_line_endings_across_tabs() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut state) = editor(&dir, "abc\r\nxyz");
    assert_eq!(frame(&ctx, &mut state, vec![Event::Copy]), ["abc\r\n"]);
    state.new_untitled_tab();
    let doc = state.active_doc_mut().unwrap();
    doc.paste_text("12\n34");
    doc.set_cursor_position(Position::new(1, 1));
    frame(&ctx, &mut state, vec![Event::Paste("abc\r\n".into())]);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "12\nabc\n34");
    assert_eq!(doc.cursor_position(), Position::new(2, 1));
    assert!(doc.undo());
    state.settings.editor_empty_selection_clipboard = false;
    frame(&ctx, &mut state, vec![Event::Paste("abc\n".into())]);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "12\n3abc\n4");
}

#[test]
fn empty_selection_clipboard_cannot_edit_behind_a_native_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut state) = editor(&dir, "private\nnext");
    let _ = ctx.run(Default::default(), |ctx| {
        egui::Modal::new(Id::new("sidebar-confirm")).show(ctx, |ui| ui.label("Review"));
    });
    assert_eq!(state.overlay, Overlay::None);
    assert!(frame(&ctx, &mut state, vec![Event::Cut, Event::Paste("hidden".into())]).is_empty());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "private\nnext");
}

#[test]
fn empty_selection_clipboard_cuts_once_including_an_empty_final_line() {
    let dir = tempfile::tempdir().unwrap();
    for (text, row, copied, remaining) in [
        ("abc", 0, "abc\n", ""),
        ("ab\r\n", 1, "\r\n", "ab"),
        ("ab\r\n🧭", 1, "🧭\r\n", "ab"),
        ("ab\n\ncd", 1, "\n", "ab\ncd"),
        ("ab\ncd\nef", 1, "cd\n", "ab\nef"),
    ] {
        let (ctx, mut state) = editor(&dir, text);
        let doc = state.active_doc_mut().unwrap();
        doc.set_cursor_position(Position::new(row, 0));
        doc.breakpoints.insert(row);
        assert_eq!(frame(&ctx, &mut state, vec![key(Key::X), Event::Cut]), [copied]);
        let doc = state.active_doc_mut().unwrap();
        assert_eq!(doc.buffer.text(), remaining);
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), text);
        assert_eq!(doc.cursor_position(), Position::new(row, 0));
        assert!(doc.breakpoints.contains(&row));
    }
}

#[test]
fn empty_selection_clipboard_needs_an_uninterrupted_local_copy_and_the_same_ending() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut state) = editor(&dir, "ab");
    state.active_doc_mut().unwrap().cursors = vec![Cursor::collapsed(1)];
    for reason in ["foreign", "unfocused", "same words", "other line", "selection"] {
        assert_eq!(frame(&ctx, &mut state, vec![key(Key::C)]), ["ab\n"]);
        match reason {
            "foreign" => {
                let _ = ctx.run(RawInput::default(), |ctx| ctx.copy_text("ab\n".into()));
            }
            "unfocused" => {
                let _ = ctx.run(RawInput { focused: false, ..Default::default() }, |_| {});
            }
            "selection" => {
                let doc = state.active_doc_mut().unwrap();
                doc.cursors = vec![Cursor::selection(0, 1)];
                assert_eq!(frame(&ctx, &mut state, vec![Event::Copy]), ["a"]);
                state.active_doc_mut().unwrap().cursors = vec![Cursor::collapsed(1)];
            }
            _ => {
                let other = if reason == "same words" { "ab" } else { "xy\n" };
                frame(&ctx, &mut state, vec![Event::Paste(other.into())]);
                let doc = state.active_doc_mut().unwrap();
                assert_eq!(doc.buffer.text(), format!("a{other}b"));
                assert!(doc.undo());
            }
        }
        frame(&ctx, &mut state, vec![Event::Paste("ab\n".into())]);
        let doc = state.active_doc_mut().unwrap();
        assert_eq!(doc.buffer.text(), "aab\nb", "{reason}");
        assert!(doc.undo());
    }
}

#[test]
fn empty_selection_clipboard_respects_focus_setting_and_existing_selections() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, mut state) = editor(&dir, "ab\ncd");
    state.terminal_focused = true;
    assert!(frame(&ctx, &mut state, vec![Event::Cut]).is_empty());
    state.terminal_focused = false;
    state.overlay = Overlay::CommandPalette;
    assert!(frame(&ctx, &mut state, vec![Event::Cut]).is_empty());
    state.overlay = Overlay::None;
    state.settings.editor_empty_selection_clipboard = false;
    assert!(frame(&ctx, &mut state, vec![Event::Copy, key(Key::X)]).is_empty());
    state.settings.editor_empty_selection_clipboard = true;
    let mut altgr = key(Key::X);
    if let Event::Key { modifiers, .. } = &mut altgr {
        modifiers.alt = true;
    }
    assert!(frame(&ctx, &mut state, vec![altgr]).is_empty());
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "ab\ncd");
    doc.cursors = vec![Cursor::collapsed(1), Cursor::collapsed(4)];
    assert!(frame(&ctx, &mut state, vec![Event::Cut]).is_empty());
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "ab\ncd");
    assert_eq!(doc.cursors.len(), 2);
    doc.cursors = vec![Cursor::collapsed(1)];
    assert_eq!(frame(&ctx, &mut state, vec![Event::Copy]), ["ab\n"]);
    state.active_doc_mut().unwrap().cursors = vec![Cursor::selection(1, 4)];
    frame(&ctx, &mut state, vec![Event::Paste("ab\n".into())]);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "aab\nd");
    assert!(doc.undo());
    state.settings.editor_empty_selection_clipboard = false;
    assert_eq!(frame(&ctx, &mut state, vec![key(Key::X)]), ["b\nc"]);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "ad");
}
