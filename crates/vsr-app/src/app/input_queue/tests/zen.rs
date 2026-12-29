use super::{editing_app, key_event, run_batch, shortcut};
use crate::actions::execute_command;
use crate::app::zen::TOGGLE;
use crate::state::{Overlay, PanelTab};
use egui::{Event, Key, Modifiers, ViewportCommand};

fn chord(mac: bool) -> Vec<Event> {
    let mut prefix = shortcut(Key::K);
    if let Event::Key { modifiers, .. } = &mut prefix {
        modifiers.mac_cmd = mac;
        modifiers.ctrl = !mac;
    }
    vec![
        prefix,
        key_event(Key::K, false),
        key_event(Key::Z, true),
        Event::Text("z".into()),
        key_event(Key::Z, false),
    ]
}

fn escape() -> Vec<Event> {
    vec![key_event(Key::Escape, true), key_event(Key::Escape, false)]
}

#[test]
fn zen_mode_chord_keeps_drafts_split_and_editor_input_and_respects_overrides() -> anyhow::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    let state = &mut app.state;
    let left = state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("first");
    state.toggle_split();
    state.focus_group(true);
    let right = state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("draft 🦀");
    state.active_doc_mut().unwrap().select_all();
    state.panel_visible = true;
    state.active_panel_tab = PanelTab::Problems;
    state.sidebar_visible = false;
    let before = crate::session::fingerprint(state);
    run_batch(&mut app, &ctx, chord(false));
    assert!(app.state.zen.is_some() && app.state.full_screen);
    assert!(!app.state.sidebar_visible && !app.state.panel_visible);
    assert_eq!(crate::session::fingerprint(&app.state), before);
    assert_eq!(app.state.split_tabs(), Some([left, right]));
    assert!(app.state.right_pane_active);
    run_batch(&mut app, &ctx, vec![Event::Text("type".into())]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "type");
    run_batch(&mut app, &ctx, vec![shortcut(Key::Z), key_event(Key::Z, false)]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "draft 🦀");
    run_batch(&mut app, &ctx, vec![shortcut(Key::B)]);
    assert!(app.state.sidebar_visible);
    run_batch(&mut app, &ctx, chord(true));
    assert!(app.state.zen.is_none() && !app.state.full_screen);
    assert!(!app.state.sidebar_visible && app.state.panel_visible);
    assert_eq!(app.state.active_panel_tab, PanelTab::Problems);
    assert_eq!(app.state.split_tabs(), Some([left, right]));
    assert!(app.state.right_pane_active);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "draft 🦀");
    app.state
        .keybindings
        .extend_from_jsonc(r#"[{"key":"ctrl+k z","command":"workbench.action.togglePanel"}]"#)?;
    run_batch(&mut app, &ctx, chord(false));
    assert!(app.state.zen.is_none() && !app.state.panel_visible);
    Ok(())
}

#[test]
fn zen_mode_escape_requires_two_distinct_presses_outside_dialogs_and_find() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    let tab = app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().insert_text("keep");
    run_batch(
        &mut app,
        &ctx,
        vec![
            key_event(Key::F1, true),
            Event::Text("Toggle Zen Mode".into()),
            key_event(Key::Enter, true),
            key_event(Key::Enter, false),
        ],
    );
    assert!(app.state.zen.is_some());
    run_batch(&mut app, &ctx, vec![shortcut(Key::W)]);
    assert!(matches!(app.state.overlay, Overlay::ConfirmCloseTab { tab_id, .. } if tab_id == tab));
    run_batch(&mut app, &ctx, escape());
    assert_eq!(app.state.overlay, Overlay::None);
    run_batch(&mut app, &ctx, escape());
    assert!(app.state.zen.is_some());
    run_batch(&mut app, &ctx, vec![shortcut(Key::F)]);
    assert!(app.state.find_bar.open);
    run_batch(&mut app, &ctx, escape());
    assert!(!app.state.find_bar.open);
    run_batch(&mut app, &ctx, escape());
    assert!(app.state.zen.is_some());
    run_batch(&mut app, &ctx, vec![Event::Text("!".into())]);
    run_batch(
        &mut app,
        &ctx,
        vec![
            key_event(Key::Escape, true),
            key_event(Key::Escape, true),
            key_event(Key::Escape, false),
        ],
    );
    assert!(app.state.zen.is_some(), "holding Esc must not exit");
    run_batch(&mut app, &ctx, [escape(), escape()].concat());
    assert!(app.state.zen.is_none());
    assert_eq!(app.state.active_tab, Some(tab));
    assert!(app.state.active_doc().unwrap().is_dirty());
    Ok(())
}

#[test]
fn zen_mode_escape_during_drag_and_multi_cursor_cancel_stays_with_editor() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().insert_text("a\nb");
    execute_command(&mut app.state, &ctx, TOGGLE);
    // Observe the actual event handoff before the editor processes each
    // cancellation, including when a drag restores a previous cursor set.
    let dispatch = |app: &mut crate::app::VsrApp, event| {
        super::dispatch_frame(app, &ctx, Modifiers::NONE, vec![event])
    };
    let pointer = |pressed| Event::PointerButton {
        pos: egui::pos2(150., 120.),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::ALT | Modifiers::SHIFT,
    };
    let press = |app: &mut crate::app::VsrApp| {
        let key = key_event(Key::Escape, true);
        assert!(dispatch(app, key.clone()).contains(&key));
        dispatch(app, key_event(Key::Escape, false));
        assert!(app.state.zen.is_some());
    };
    dispatch(&mut app, pointer(true));
    press(&mut app);
    dispatch(&mut app, pointer(false));
    press(&mut app); // The earlier drag cancel must not count towards exit.
    app.state.active_doc_mut().unwrap().add_cursor_char(0);
    assert_eq!(app.state.active_doc().unwrap().cursors.len(), 2);
    press(&mut app); // Never steal the collapse command even if Escape was armed.
    app.state.active_doc_mut().unwrap().cursors.truncate(1);
    press(&mut app);
    run_batch(&mut app, &ctx, escape());
    assert!(app.state.zen.is_none());
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "a\nb");
    Ok(())
}

#[test]
fn zen_mode_leaves_escape_to_the_terminal_and_user_bindings() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    app.state.new_untitled_tab();
    execute_command(&mut app.state, &ctx, TOGGLE);
    app.state.panel_visible = true;
    app.state.active_panel_tab = PanelTab::Terminal;
    app.state.terminal_focused = true;
    for _ in 0..2 {
        let left = super::dispatch_frame(&mut app, &ctx, Modifiers::NONE, escape());
        assert!(left.contains(&key_event(Key::Escape, true)));
        super::dispatch_frame(&mut app, &ctx, Modifiers::NONE, Vec::new());
    }
    assert!(app.state.zen.is_some() && app.state.terminal_focused);
    app.state.hide_panel();
    app.state.keybindings.extend_from_jsonc(
        r#"[{
        "key":"escape","command":"workbench.action.togglePanel","when":"inZenMode"
    }]"#,
    )?;
    for expected in [true, false] {
        run_batch(&mut app, &ctx, escape());
        assert!(app.state.zen.is_some());
        assert_eq!(app.state.panel_visible, expected);
    }
    Ok(())
}

#[test]
fn zen_mode_only_reverses_its_own_fullscreen_and_does_not_restore_hidden_layout(
) -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    let state = &mut app.state;
    let paths = state.paths.clone();
    crate::session::begin(state);
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("draft");
    let toggle = |state: &mut crate::state::VsrAppState, command: &str| {
        let out = ctx.run(Default::default(), |ctx| execute_command(state, ctx, command));
        out.viewport_output[&egui::ViewportId::ROOT].commands.iter().find_map(|command| {
            match command {
                ViewportCommand::Fullscreen(v) => Some(*v),
                _ => None,
            }
        })
    };
    const FULL: &str = "workbench.action.toggleFullScreen";
    assert_eq!(toggle(state, TOGGLE), Some(true));
    assert_eq!(toggle(state, TOGGLE), Some(false));
    assert_eq!(toggle(state, FULL), Some(true));
    assert_eq!(toggle(state, TOGGLE), None);
    assert_eq!(toggle(state, TOGGLE), None);
    assert!(state.full_screen);
    assert_eq!(toggle(state, FULL), Some(false));
    assert_eq!(toggle(state, TOGGLE), Some(true));
    assert_eq!(toggle(state, FULL), Some(false));
    assert_eq!(toggle(state, TOGGLE), None);
    assert!(!state.full_screen);
    assert_eq!(toggle(state, TOGGLE), Some(true));
    assert!(!state.sidebar_visible);
    crate::session::save(state)?;
    drop(app);
    let mut restored =
        crate::state::VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    crate::session::begin(&mut restored);
    assert_eq!(restored.active_doc().unwrap().buffer.text(), "draft");
    assert!(restored.active_doc().unwrap().is_dirty());
    assert!(restored.zen.is_none() && !restored.full_screen && restored.sidebar_visible);
    Ok(())
}

#[test]
fn zen_mode_mouse_exit_remains_visible_in_a_compact_window() -> anyhow::Result<()> {
    compact_window_exit(false)
}

#[test]
fn zen_mode_drag_on_exit_does_not_move_the_window_or_trigger_exit() -> anyhow::Result<()> {
    compact_window_exit(true)
}

fn compact_window_exit(after_drag: bool) -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    app.state.new_untitled_tab();
    execute_command(&mut app.state, &ctx, TOGGLE);
    execute_command(&mut app.state, &ctx, "workbench.action.toggleFullScreen");
    let mut frame = |events| {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400., 280.))),
            events,
            ..Default::default()
        };
        ctx.run(raw, |ctx| {
            egui::TopBottomPanel::top("title")
                .exact_height(35.)
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| crate::ui::title_bar::show(&mut app.state, ui));
        })
    };
    let pos = frame(vec![])
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t)
                if t.galley.text().contains("Exit Zen Mode")
                    && t.galley.text().contains("Esc Esc")
                    && shape.clip_rect.contains(t.visual_bounding_rect().center()) =>
            {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .expect("visible way to leave Zen");
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let hover = frame(vec![Event::PointerMoved(pos)]);
    assert_eq!(hover.platform_output.cursor_icon, egui::CursorIcon::PointingHand);
    if after_drag {
        frame(vec![press(pos, true)]);
        let away = pos + egui::vec2(110., 0.);
        let drag = frame(vec![Event::PointerMoved(away)]);
        assert!(!drag.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|command| matches!(command, ViewportCommand::StartDrag)));
        frame(vec![press(away, false)]);
        let hover = frame(vec![Event::PointerMoved(pos)]);
        assert_eq!(hover.platform_output.cursor_icon, egui::CursorIcon::PointingHand);
    }
    for pressed in [true, false] {
        frame(vec![press(pos, pressed)]);
    }
    assert!(app.state.zen.is_none() && !app.state.full_screen);
    Ok(())
}
