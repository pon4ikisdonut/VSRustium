use super::{dispatch_frame, editing_app, key_event, run_batch, shortcut};
use crate::actions::execute_command;
use crate::state::{
    navigation::{BACK, FORWARD},
    Overlay, PanelTab,
};
use egui::{Event, Key, Modifiers};
use vsr_core::Position;
use vsr_editor::Cursor;

fn alt(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::ALT,
    }
}

#[test]
fn implementation_shortcuts_respect_user_chords_and_removals() -> anyhow::Result<()> {
    use vsr_core::command::navigation_keys::{IMPLEMENTATION, PEEK_IMPLEMENTATION};
    for (shift, binding, action) in [
        (false, IMPLEMENTATION, "editor.action.goToImplementation"),
        (true, PEEK_IMPLEMENTATION, "editor.action.peekImplementation"),
    ] {
        let tmp = tempfile::tempdir()?;
        let (mut app, ctx) = editing_app(tmp.path())?;
        let first = app.state.new_untitled_tab();
        let before = app.state.tabs.len();
        let mut f12 = shortcut(Key::F12);
        if let Event::Key { modifiers, .. } = &mut f12 {
            modifiers.mac_cmd = cfg!(target_os = "macos");
            modifiers.ctrl = !modifiers.mac_cmd;
            modifiers.shift = shift;
        }
        let hint = |app: &crate::app::VsrApp| {
            crate::keybindings::hint(&app.state.keybindings, action, binding)
        };
        assert_eq!(hint(&app).as_deref(), Some(binding));
        run_batch(&mut app, &ctx, vec![f12.clone(), key_event(Key::F12, false)]);
        // The native shortcut ran without needing a live language server.
        assert!(app.state.status_toast.take().unwrap().message.contains("Open a file"));

        app.state.keybindings.extend_from_jsonc(&format!(
            r#"[{{"key":"{binding} x","command":"workbench.action.files.newUntitledFile","when":"editorTextFocus"}}]"#
        ))?;
        assert_eq!(hint(&app), None);
        run_batch(&mut app, &ctx, vec![f12.clone(), key_event(Key::F12, false)]);
        assert!(app.state.status_toast.is_none());
        assert_eq!(app.state.active_tab, Some(first));
        run_batch(
            &mut app,
            &ctx,
            vec![key_event(Key::X, true), Event::Text("x".into()), key_event(Key::X, false)],
        );
        assert_eq!(app.state.tabs.len(), before + 1);
        assert_ne!(app.state.active_tab, Some(first));
        assert!(app.state.active_doc().unwrap().buffer.is_empty());

        app.state.keybindings.extend_from_jsonc(&format!(
            r#"[
                {{"key":"{binding} x","command":"-workbench.action.files.newUntitledFile"}},
                {{"key":"{binding}","command":"-{action}"}}
            ]"#
        ))?;
        assert_eq!(hint(&app), None);
        run_batch(&mut app, &ctx, vec![f12, key_event(Key::X, true), Event::Text("x".into())]);
        assert!(app.state.status_toast.is_none());
        assert_eq!(app.state.tabs.len(), before + 1);
        assert_eq!(app.state.active_doc().unwrap().buffer.text(), "x");
    }
    Ok(())
}

#[test]
fn go_to_line_alt_and_palette_round_trip_unicode_selection_without_edits() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    let path = tmp.path().join("unicode.txt");
    let text = "🍎甲\r\nmiddle\r\n🌍abc";
    std::fs::write(&path, text)?;
    app.state.open_file(&path).unwrap();
    let doc = app.state.active_doc_mut().unwrap();
    doc.set_selection(Position::new(0, 2), Position::new(0, 1));
    let version = doc.version;
    run_batch(
        &mut app,
        &ctx,
        vec![
            shortcut(Key::G),
            Event::Text("3:2".into()),
            key_event(Key::Enter, true),
            key_event(Key::Enter, false),
        ],
    );
    assert_eq!(app.state.active_doc().unwrap().cursor_position(), Position::new(2, 1));
    run_batch(&mut app, &ctx, vec![alt(Key::ArrowLeft)]);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::selection(2, 1));
    run_batch(
        &mut app,
        &ctx,
        vec![
            key_event(Key::F1, true),
            Event::Text("Go Forward".into()),
            key_event(Key::Enter, true),
            key_event(Key::Enter, false),
        ],
    );
    assert_eq!(app.state.overlay, Overlay::None);
    let doc = app.state.active_doc().unwrap();
    assert_eq!(doc.cursor_position(), Position::new(2, 1));
    assert!(doc.primary_cursor().is_collapsed());
    assert_eq!(doc.buffer.text(), text);
    assert_eq!(doc.version, version);
    assert!(!doc.is_dirty() && !doc.history.can_undo());
    Ok(())
}

#[test]
fn tab_history_survives_split_mru_and_prunes_closed_editors() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    let first = app.state.new_untitled_tab();
    app.state.set_tab_pinned(first, true);
    app.state.active_doc_mut().unwrap().insert_text("draft");
    app.state.focus_group(true);
    let second = app.state.new_untitled_tab();
    assert_eq!(app.state.split_tabs(), Some([first, second]));
    run_batch(&mut app, &ctx, vec![alt(Key::ArrowLeft)]);
    assert_eq!(app.state.active_tab, Some(first));
    assert!(!app.state.right_pane_active);
    run_batch(&mut app, &ctx, vec![alt(Key::ArrowRight)]);
    assert_eq!(app.state.active_tab, Some(second));
    assert!(app.state.right_pane_active);
    // The raw hook parks Tab until dispatch, so the raw event list can be empty.
    dispatch_frame(&mut app, &ctx, Modifiers::NONE, vec![shortcut(Key::Tab)]);
    assert_eq!(app.state.active_tab, Some(first));
    assert_eq!(app.state.split_tabs(), Some([first, second]));
    assert!(app.state.tab_pinned(first));
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "draft");
    assert!(doc.undo());
    assert!(doc.buffer.is_empty());
    execute_command(&mut app.state, &ctx, BACK);
    assert_eq!(app.state.active_tab, Some(second));
    app.state.close_tab(first);
    assert!(!app.state.can_navigate(FORWARD));
    execute_command(&mut app.state, &ctx, FORWARD);
    assert_eq!(app.state.active_tab, Some(second));
    assert!(app.state.tabs.iter().all(|t| t.id != first));
    Ok(())
}

#[test]
fn history_chords_respect_user_prefix_override_removal_and_widget_focus() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    let first = app.state.new_untitled_tab();
    let second = app.state.new_untitled_tab();
    let untouched = |app: &mut crate::app::VsrApp| {
        let left = dispatch_frame(app, &ctx, Modifiers::ALT, vec![alt(Key::ArrowLeft)]);
        assert!(matches!(left.as_slice(), [Event::Key { key: Key::ArrowLeft, .. }]));
        assert_eq!(app.state.active_tab, Some(second));
    };
    app.state.panel_visible = true;
    app.state.active_panel_tab = PanelTab::Terminal;
    app.state.terminal_focused = true;
    untouched(&mut app);
    app.state.terminal_focused = false;
    app.state.find_bar.open = true;
    untouched(&mut app);
    app.state.find_bar.open = false;
    app.state.overlay = Overlay::QuickOpen;
    untouched(&mut app);
    app.state.overlay = Overlay::None;
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.text_edit_singleline(&mut String::new()).request_focus();
        });
    });
    untouched(&mut app);
    ctx.memory_mut(|m| m.stop_text_input());
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"alt+left ctrl+j","command":"workbench.action.navigateBack"}
    ]"#,
    )?;
    run_batch(&mut app, &ctx, vec![alt(Key::ArrowLeft)]);
    assert_eq!(app.state.active_tab, Some(second));
    run_batch(&mut app, &ctx, vec![shortcut(Key::J)]);
    assert_eq!(app.state.active_tab, Some(first));
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"alt+right","command":"-workbench.action.navigateForward"},
        {"key":"alt+left","command":"workbench.action.navigateForward"}
    ]"#,
    )?;
    run_batch(&mut app, &ctx, vec![alt(Key::ArrowRight)]);
    assert_eq!(app.state.active_tab, Some(first));
    run_batch(&mut app, &ctx, vec![alt(Key::ArrowLeft)]);
    assert_eq!(app.state.active_tab, Some(second));
    Ok(())
}
