use super::{editing_app, key_event, run_batch, shortcut};
use egui::{Event, Key, Modifiers};
use vsr_core::{LanguageId, Position};
use vsr_editor::{Cursor, EditorDocument};

fn key(key: Key, mods: Modifiers) -> Event {
    Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: mods }
}

fn vertical(keycode: Key) -> Event {
    let mods = if cfg!(target_os = "linux") {
        Modifiers { alt: true, shift: true, ..Modifiers::NONE }
    } else {
        Modifiers {
            command: true,
            mac_cmd: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            alt: true,
            ..Modifiers::NONE
        }
    };
    key(keycode, mods)
}

#[test]
fn occurrence_shortcuts_select_before_the_first_character_in_the_same_batch() -> anyhow::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    app.state.new_untitled_tab();
    for (code, shift) in [(Key::L, true), (Key::F2, false)] {
        let doc = app.state.active_doc_mut().unwrap();
        let original = "x xx x\r\nx_x X x";
        *doc = EditorDocument::from_text(doc.id, None, LanguageId::PlainText, original);
        doc.set_cursor_position(Position::new(0, 5));
        let mods = Modifiers {
            command: true,
            ctrl: !cfg!(target_os = "macos"),
            mac_cmd: cfg!(target_os = "macos"),
            shift,
            ..Modifiers::NONE
        };
        run_batch(
            &mut app,
            &ctx,
            vec![key(code, mods), key_event(code, false), Event::Text("🌊".into())],
        );
        let doc = app.state.active_doc_mut().unwrap();
        assert_eq!(doc.buffer.text(), "🌊 xx 🌊\r\nx_x X 🌊");
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), original);
        assert_eq!(doc.cursors.len(), 3);
    }
    Ok(())
}

#[test]
fn insert_cursor_shortcuts_apply_before_text_and_undo_each_edit_once() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    let text = "one\r\ntwo\r\n三";
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::PlainText, text);
    doc.set_cursor_position(Position::new(1, 2));
    run_batch(
        &mut app,
        &ctx,
        vec![
            vertical(Key::ArrowDown),
            key_event(Key::ArrowDown, false),
            vertical(Key::ArrowUp),
            key_event(Key::ArrowUp, false),
            Event::Text("!".into()),
        ],
    );
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "on!e\r\ntw!o\r\n三!");
    run_batch(&mut app, &ctx, vec![shortcut(Key::Z)]);
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), text);
    assert_eq!(doc.cursors.len(), 3);
    doc.set_selection(Position::new(1, 1), Position::new(0, 0));
    run_batch(
        &mut app,
        &ctx,
        vec![
            key(Key::I, Modifiers { alt: true, shift: true, ..Modifiers::NONE }),
            key_event(Key::I, false),
            Event::Text("?".into()),
        ],
    );
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "one?\r\nt?wo\r\n三");
    assert!(doc.undo());
    assert_eq!(doc.cursors, [Cursor::collapsed(3), Cursor::collapsed(6)]);
    Ok(())
}

#[test]
fn insert_cursor_down_reveals_its_last_caret_without_editing_and_opens_target_folds(
) -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    let text =
        format!("fn main() {{\n{}\n}}\nfn other() {{\n    g();\n}}\n", "    f();\n".repeat(40));
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::Rust, &text);
    doc.folded_lines.extend([0, 43]);
    doc.set_cursor_position(Position::new(0, 4));
    for _ in 0..35 {
        run_batch(&mut app, &ctx, vec![vertical(Key::ArrowDown), key_event(Key::ArrowDown, false)]);
    }
    let doc = app.state.active_doc().unwrap();
    assert_eq!(doc.cursors.len(), 36);
    assert_eq!(doc.cursor_position(), Position::new(0, 4));
    assert!(doc.scroll.first_visible_line > 0);
    assert!(!doc.folded_lines.contains(&0));
    assert!(doc.folded_lines.contains(&43));
    assert!(!doc.is_dirty());
    assert_eq!(doc.buffer.text(), text);
    Ok(())
}

#[test]
fn copy_lines_shortcuts_do_not_add_carets() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::PlainText, "abc\nend");
    doc.set_cursor_position(Position::new(0, 1));
    let ctrl = cfg!(target_os = "linux");
    let mods = Modifiers { ctrl, command: ctrl, shift: true, alt: true, ..Modifiers::NONE };
    for (arrow, line) in [(Key::ArrowUp, 0), (Key::ArrowDown, 1)] {
        run_batch(&mut app, &ctx, vec![key(arrow, mods), key_event(arrow, false)]);
        let doc = app.state.active_doc_mut().unwrap();
        assert_eq!(doc.buffer.text(), "abc\nabc\nend");
        assert_eq!(doc.cursor_position(), Position::new(line, 1));
        assert_eq!(doc.cursors.len(), 1);
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), "abc\nend");
    }
    Ok(())
}
