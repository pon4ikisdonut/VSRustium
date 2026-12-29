use super::{dispatch_frame, editing_app, key_event, run_batch, shifted_command, shortcut};
use crate::app::VsrApp;
use crate::state::Overlay;
use egui::{Context, Event, Key};
use vsr_editor::{Cursor, EditorDocument};

fn editor(root: &std::path::Path, text: &str) -> anyhow::Result<(VsrApp, Context)> {
    let (mut app, ctx) = editing_app(root)?;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    *doc = EditorDocument::from_text(doc.id, None, vsr_core::LanguageId::Rust, text);
    Ok((app, ctx))
}

fn chord(key: Key, physical_key: Option<Key>) -> Event {
    Event::Key { key, physical_key, pressed: true, repeat: false, modifiers: shifted_command() }
}

fn jump() -> Event {
    chord(Key::Pipe, Some(Key::Backslash))
}

#[test]
fn nested_unicode_crlf_jumps_and_palette_selection_do_not_edit() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let text = "🍎(Ж\r\n [x] /* ) */\r\n\")\" )";
    let end = text.chars().count();
    let (mut app, ctx) = editor(tmp.path(), text)?;
    let doc = app.state.active_doc_mut().unwrap();
    let version = doc.version;
    doc.cursors[0] = Cursor::collapsed(2);
    run_batch(&mut app, &ctx, vec![jump()]);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::collapsed(end - 1));
    run_batch(&mut app, &ctx, vec![chord(Key::Backslash, None)]);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::collapsed(1));

    for (from, to) in [(1, Cursor::selection(1, end)), (end, Cursor::selection(end, 1))] {
        app.state.active_doc_mut().unwrap().cursors[0] = Cursor::collapsed(from);
        run_batch(
            &mut app,
            &ctx,
            vec![
                chord(Key::P, None),
                Event::Text("Select to Bracket".into()),
                key_event(Key::Enter, true),
                key_event(Key::Enter, false),
            ],
        );
        assert_eq!(app.state.overlay, Overlay::None);
        let doc = app.state.active_doc().unwrap();
        assert_eq!(doc.primary_cursor(), to);
        assert_eq!(doc.version, version);
        assert_eq!(doc.buffer.text(), text);
        assert!(!doc.is_dirty() && !doc.history.can_undo());
    }
    Ok(())
}

#[test]
fn adjacent_empty_and_unmatched_pairs_follow_the_painted_match() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path(), "()[] \"()\" /*()*/ ([)] (")?;
    for (from, to) in [
        (0, 1),
        (1, 0),
        (2, 3),
        (4, 2),
        (6, 6),
        (12, 12),
        (17, 17),
        (18, 18),
        (19, 19),
        (20, 20),
        (22, 22),
    ] {
        app.state.active_doc_mut().unwrap().cursors[0] = Cursor::collapsed(from);
        run_batch(&mut app, &ctx, vec![chord(Key::Slash, Some(Key::Backslash))]);
        assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::collapsed(to));
    }
    let cursors = [Cursor::collapsed(0), Cursor::collapsed(2)];
    app.state.active_doc_mut().unwrap().cursors = cursors.to_vec();
    run_batch(&mut app, &ctx, vec![jump()]);
    assert_eq!(app.state.active_doc().unwrap().cursors, cursors);
    Ok(())
}

#[test]
fn navigation_reveals_far_column_and_row_once() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let text = format!("{{\r\n{}{} }}", "Ж\r\n".repeat(90), "🌐\t".repeat(250));
    let (mut app, ctx) = editor(tmp.path(), &text)?;
    run_batch(&mut app, &ctx, vec![chord(Key::Pipe, None)]);
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.cursor_position(), vsr_core::Position::new(91, 501));
    assert!((60..91).contains(&doc.scroll.first_visible_line));
    assert!(doc.scroll.offset_x > 0.);
    doc.scroll.offset_x = 0.;
    run_batch(&mut app, &ctx, vec![key_event(Key::Pipe, false)]);
    assert_eq!(app.state.active_doc().unwrap().scroll.offset_x, 0.);
    run_batch(&mut app, &ctx, vec![jump()]);
    let doc = app.state.active_doc().unwrap();
    assert_eq!(doc.primary_cursor(), Cursor::collapsed(0));
    assert_eq!(doc.scroll.first_visible_line, 0);
    Ok(())
}

#[test]
fn logical_override_prefix_and_removal_win_before_default_navigation() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path(), "(xyz)")?;
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"ctrl+shift+backslash ctrl+j","command":"editor.action.selectToBracket"}
    ]"#,
    )?;
    run_batch(&mut app, &ctx, vec![jump(), shortcut(Key::J)]);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::selection(0, 5));
    app.state.active_doc_mut().unwrap().cursors[0] = Cursor::collapsed(0);
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"ctrl+shift+backslash ctrl+j","command":"-editor.action.selectToBracket"},
        {"key":"ctrl+shift+\\","command":"-editor.action.jumpToBracket"}
    ]"#,
    )?;
    run_batch(&mut app, &ctx, vec![jump(), chord(Key::Backslash, None)]);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::collapsed(0));
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"ctrl+shift+\\","command":"editor.action.jumpToBracket"},
        {"key":"ctrl+shift+|","command":"editor.action.selectToBracket"}
    ]"#,
    )?;
    run_batch(&mut app, &ctx, vec![jump()]);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::selection(0, 5));
    app.state.active_doc_mut().unwrap().cursors[0] = Cursor::collapsed(0);
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"cmd+shift+backslash","command":"editor.action.selectToBracket"}]"#,
    )?;
    let mut cmd = chord(Key::Backslash, None);
    if let Event::Key { modifiers, .. } = &mut cmd {
        modifiers.ctrl = false;
        modifiers.mac_cmd = true;
    }
    run_batch(&mut app, &ctx, vec![cmd]);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::selection(0, 5));
    Ok(())
}

#[test]
fn shortcut_leaves_other_layout_keys_terminal_find_and_fields_alone() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path(), "[]")?;
    let untouched = |app: &mut VsrApp, key: Event| {
        let left = dispatch_frame(app, &ctx, shifted_command(), vec![key]);
        assert!(matches!(left.as_slice(), [Event::Key { pressed: true, .. }]));
    };
    untouched(&mut app, chord(Key::Pipe, Some(Key::Slash)));
    let mut alt_gr = jump();
    if let Event::Key { modifiers, .. } = &mut alt_gr {
        modifiers.alt = true;
    }
    untouched(&mut app, alt_gr);
    app.state.terminal_focused = true;
    untouched(&mut app, jump());
    untouched(&mut app, chord(Key::Backslash, None));
    app.state.terminal_focused = false;
    app.state.find_bar.open = true;
    untouched(&mut app, jump());
    app.state.find_bar.open = false;
    app.state.overlay = Overlay::CommandPalette;
    untouched(&mut app, jump());
    app.state.overlay = Overlay::None;
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.text_edit_singleline(&mut String::new()).request_focus();
        });
    });
    untouched(&mut app, chord(Key::Backslash, None));
    Ok(())
}
