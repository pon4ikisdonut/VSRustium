use super::{editing_app, key_event, run_batch, shortcut};
use crate::actions::execute_command;
use crate::state::Overlay;
use egui::{Event, Key};
use vsr_core::command::editor_groups as group;

fn palette(command: &str) -> Vec<Event> {
    vec![
        key_event(Key::F1, true),
        key_event(Key::F1, false),
        Event::Text(command.into()),
        key_event(Key::Enter, true),
        key_event(Key::Enter, false),
    ]
}

fn chord(key: Key, mac: bool) -> Vec<Event> {
    let modified = |key| {
        let mut event = shortcut(key);
        if let Event::Key { modifiers, .. } = &mut event {
            modifiers.mac_cmd = mac;
            modifiers.ctrl = !mac;
        }
        event
    };
    let mut events = vec![
        modified(Key::K),
        key_event(Key::K, false),
        if key == Key::M { modified(key) } else { key_event(key, true) },
    ];
    if key == Key::Equals {
        events.push(Event::Text("=".into()));
    }
    events.push(key_event(key, false));
    events
}

#[test]
fn editor_groups_move_with_focus_size_and_selection_in_both_layouts() -> anyhow::Result<()> {
    for (stacked, towards_first, towards_second) in
        [(false, Key::ArrowLeft, Key::ArrowRight), (true, Key::ArrowUp, Key::ArrowDown)]
    {
        let dir = tempfile::tempdir()?;
        let (mut app, ctx) = editing_app(dir.path())?;
        let first = app.state.new_untitled_tab();
        app.state.active_doc_mut().unwrap().insert_text("first");
        app.state.split_towards(stacked);
        let second = app.state.new_untitled_tab();
        let selection = vsr_editor::Cursor::selection(5, 1);
        let doc = app.state.active_doc_mut().unwrap();
        doc.insert_text("draft 🦀");
        doc.cursors = vec![selection];
        app.state.split_layout.first = 327;
        run_batch(&mut app, &ctx, chord(towards_second, false));
        run_batch(
            &mut app,
            &ctx,
            chord(if stacked { Key::ArrowLeft } else { Key::ArrowUp }, false),
        );
        assert_eq!(app.state.split_tabs(), Some([first, second]));
        run_batch(&mut app, &ctx, chord(towards_first, false));
        assert_eq!(app.state.split_tabs(), Some([second, first]));
        assert_eq!(app.state.split_layout.first, 673);
        assert!(app.state.editor_focused && !app.state.right_pane_active);
        assert_eq!(app.state.active_tab, Some(second));
        assert_eq!(app.state.active_doc().unwrap().primary_cursor(), selection);
        run_batch(&mut app, &ctx, chord(towards_second, true));
        assert_eq!(app.state.split_tabs(), Some([first, second]));
        assert_eq!(app.state.split_layout.first, 327);
        assert!(app.state.right_pane_active);
        run_batch(&mut app, &ctx, chord(Key::Equals, stacked));
        assert_eq!(app.state.split_layout.first, 500);
        assert_eq!(app.state.active_doc().unwrap().primary_cursor(), selection);
        run_batch(&mut app, &ctx, vec![Event::Text("X".into())]);
        assert_eq!(app.state.active_doc().unwrap().buffer.text(), "dX 🦀");
        run_batch(&mut app, &ctx, vec![shortcut(Key::Z)]);
        assert_eq!(app.state.active_doc().unwrap().buffer.text(), "draft 🦀");
        run_batch(&mut app, &ctx, vec![shortcut(Key::Num1)]);
        assert_eq!(app.state.active_doc().unwrap().buffer.text(), "first");
    }
    Ok(())
}

#[test]
fn editor_groups_palette_expands_and_maximize_restores_after_cancel() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    let first = app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().insert_text("keep");
    for id in [
        group::MAXIMIZE,
        group::LEFT,
        group::RIGHT,
        group::UP,
        group::DOWN,
        group::RESET,
        group::EXPAND,
        group::TOGGLE_SIZES,
    ] {
        assert!(vsr_core::find_command(id).is_some());
        execute_command(&mut app.state, &ctx, id);
    }
    assert!(!app.state.split_editor && !app.state.group_maximized);
    assert_eq!(app.state.split_layout.first, 500);
    app.state.split_towards(true);
    let second = app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().insert_text("second");
    run_batch(&mut app, &ctx, palette("Move Editor Group"));
    assert_eq!(app.state.split_tabs(), Some([second, first]));
    run_batch(&mut app, &ctx, palette("Swap Editor Groups"));
    assert_eq!(app.state.split_tabs(), Some([first, second]));
    run_batch(&mut app, &ctx, palette("Expand Editor Group"));
    assert_eq!(app.state.split_layout.first, 100);
    execute_command(&mut app.state, &ctx, group::TOGGLE_SIZES);
    assert_eq!(app.state.split_layout.first, 500);
    run_batch(&mut app, &ctx, vec![shortcut(Key::Num1)]);
    execute_command(&mut app.state, &ctx, group::TOGGLE_SIZES);
    assert_eq!(app.state.split_layout.first, 900);
    app.state.split_layout.first = 619;
    run_batch(&mut app, &ctx, chord(Key::M, false));
    assert!(app.state.group_maximized);
    run_batch(&mut app, &ctx, vec![shortcut(Key::W)]);
    assert!(
        matches!(app.state.overlay, Overlay::ConfirmCloseTab { tab_id, .. } if tab_id == first)
    );
    run_batch(&mut app, &ctx, vec![key_event(Key::Escape, true), key_event(Key::Escape, false)]);
    assert_eq!(app.state.overlay, Overlay::None);
    assert!(app.state.group_maximized);
    assert_eq!(app.state.split_tabs(), Some([first, second]));
    run_batch(&mut app, &ctx, vec![shortcut(Key::Num2), Event::Text("!".into())]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "second!");
    run_batch(&mut app, &ctx, chord(Key::M, true));
    assert!(!app.state.group_maximized);
    assert_eq!(app.state.split_layout.first, 619);
    run_batch(&mut app, &ctx, chord(Key::M, false));
    assert!(app.state.group_maximized);
    app.state.close_tab(second);
    assert!(!app.state.split_editor && !app.state.group_maximized);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "keep");
    assert!(app.state.active_doc().unwrap().is_dirty());
    Ok(())
}

#[test]
fn editor_groups_chords_respect_escape_and_user_overrides() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    app.state.new_untitled_tab();
    app.state.split_towards(false);
    app.state.split_layout.first = 319;
    run_batch(&mut app, &ctx, chord(Key::Escape, false));
    run_batch(&mut app, &ctx, vec![key_event(Key::Equals, true), Event::Text("=".into())]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "=");
    assert_eq!(app.state.split_layout.first, 319);
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"ctrl+k left","command":"workbench.action.evenEditorWidths"},
        {"key":"ctrl+k ctrl+m x","command":"workbench.action.minimizeOtherEditors"}
    ]"#,
    )?;
    run_batch(&mut app, &ctx, chord(Key::ArrowLeft, false));
    assert!(app.state.right_pane_active);
    assert_eq!(app.state.split_layout.first, 500);
    run_batch(&mut app, &ctx, chord(Key::M, false));
    assert!(!app.state.group_maximized);
    run_batch(&mut app, &ctx, vec![key_event(Key::X, true), Event::Text("x".into())]);
    assert_eq!(app.state.split_layout.first, 100);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "=");
    Ok(())
}
