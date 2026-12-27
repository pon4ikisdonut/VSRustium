use super::*;
use crate::state::Overlay;
use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput};
use std::fs;
use vsr_config::{ContextKeys, KeyEventSpec};
use vsr_core::AppPaths;

fn window(dir: &Path) -> anyhow::Result<(Context, VsrAppState)> {
    let paths = AppPaths::from_root_dirs(dir.join("config"), dir.join("data"), dir.join("cache"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.settings.editor_font_size = 14.;
    state.settings.editor_minimap_enabled = false;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    Ok((ctx, state))
}

fn frame(ctx: &Context, state: &mut VsrAppState, width: f32, events: Vec<Event>) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 600.))),
        events,
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| show(state, ui));
    });
}

fn press(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn click(ctx: &Context, state: &mut VsrAppState, x: f32) {
    let pos = pos2(x, 74.);
    frame(ctx, state, 1000., vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        frame(ctx, state, 1000., vec![press(pos, pressed)]);
    }
}

fn ctrl_s(ctx: &Context, state: &mut VsrAppState) {
    let key = KeyEventSpec::new(vsr_config::Modifiers { ctrl: true, ..Default::default() }, "s");
    let keys = ContextKeys::new().with_bool("terminalFocus", state.terminal_focused);
    let id =
        state.keybindings.match_chords_with_context(&[key], &keys).unwrap().as_str().to_owned();
    assert_eq!(id, "workbench.action.files.save");
    execute_command(state, ctx, &id);
}

#[test]
fn split_click_typing_and_save_follow_the_visible_file_on_each_side() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let left = dir.path().join("one/note.txt");
    let right = dir.path().join("two/note.txt");
    for (path, text) in [(&left, "left"), (&right, "right")] {
        fs::create_dir(path.parent().unwrap())?;
        fs::write(path, text)?;
    }
    let right_id = state.open_file(&right).unwrap();
    execute_command(&mut state, &ctx, "workbench.action.splitEditor");
    let left_id = state.open_file(&left).unwrap();
    let positions = Some([left_id, right_id]);
    assert_eq!(state.split_tabs(), positions);
    frame(&ctx, &mut state, 1000., vec![]);
    state.terminal_focused = true;
    state.editor_focused = false;
    click(&ctx, &mut state, 700.);
    assert!(state.right_pane_active && state.editor_focused && !state.terminal_focused);
    assert_eq!(state.active_tab, Some(right_id));
    assert_eq!(state.split_tabs(), positions);
    assert_eq!(state.active_doc().unwrap().primary_cursor().head, 5);
    frame(&ctx, &mut state, 1000., vec![Event::Text(" R".into())]);
    ctrl_s(&ctx, &mut state);
    assert_eq!(fs::read_to_string(&right)?, "right R");
    assert_eq!(fs::read_to_string(&left)?, "left");
    assert!(!state.has_dirty_tabs());

    // A narrow window temporarily shows only the active pane.
    frame(&ctx, &mut state, 292., vec![Event::Text("!".into())]);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "right R!");
    assert_eq!(state.split_tabs(), positions);
    frame(&ctx, &mut state, 1000., vec![]);
    click(&ctx, &mut state, 200.);
    assert!(!state.right_pane_active);
    assert_eq!(state.active_tab, Some(left_id));
    assert_eq!(state.split_tabs(), positions);
    assert_eq!(state.active_doc().unwrap().primary_cursor().head, 4);
    assert_eq!(state.active_doc().unwrap().primary_cursor().anchor, 4);
    frame(&ctx, &mut state, 1000., vec![Event::Text(" L".into())]);
    ctrl_s(&ctx, &mut state);
    assert_eq!(fs::read_to_string(&left)?, "left L");
    assert_eq!(fs::read_to_string(&right)?, "right R");
    assert!(state.has_dirty_tabs());
    assert_eq!(state.open_file(&right), Some(right_id));
    assert_eq!(state.split_tabs(), positions);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "right R!");
    ctrl_s(&ctx, &mut state);
    assert_eq!(fs::read_to_string(&right)?, "right R!");
    assert!(!state.has_dirty_tabs());
    Ok(())
}

#[test]
fn split_mirror_routes_input_once_and_preserves_the_dirty_buffer_on_join() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let id = state.new_untitled_tab();
    state.toggle_split();
    frame(&ctx, &mut state, 1000., vec![]);
    click(&ctx, &mut state, 700.);
    assert!(state.right_pane_active);
    frame(&ctx, &mut state, 1000., vec![Event::Text("Ω".into())]);
    assert_eq!(state.split_tabs(), Some([id, id]));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "Ω");
    state.request_close_tab(id);
    assert!(!state.split_editor && !state.right_pane_active && state.secondary_tab.is_none());
    assert_eq!(state.active_tab, Some(id));
    assert_eq!(state.overlay, Overlay::None);
    state.request_close_tab(id);
    assert!(matches!(state.overlay, Overlay::ConfirmCloseTab { tab_id, .. } if tab_id == id));
    Ok(())
}

#[test]
fn split_drag_and_modal_do_not_transfer_keyboard_input() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let right = state.new_untitled_tab();
    state.toggle_split();
    let left = state.new_untitled_tab();
    frame(&ctx, &mut state, 1000., vec![]);
    let start = pos2(200., 105.);
    let end = pos2(700., 105.);
    frame(&ctx, &mut state, 1000., vec![Event::PointerMoved(start)]);
    frame(&ctx, &mut state, 1000., vec![press(start, true)]);
    frame(&ctx, &mut state, 1000., vec![Event::PointerMoved(end)]);
    frame(&ctx, &mut state, 1000., vec![press(end, false)]);
    assert_eq!(state.active_tab, Some(left));
    state.overlay = Overlay::CommandPalette;
    click(&ctx, &mut state, 700.);
    assert_eq!(state.active_tab, Some(left));
    assert_eq!(state.split_tabs(), Some([left, right]));
    Ok(())
}

#[test]
fn split_selection_close_and_join_keep_the_surviving_visible_tab() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (_, mut state) = window(dir.path())?;
    state.toggle_split();
    assert!(!state.split_editor);
    let right = state.new_untitled_tab();
    state.toggle_split();
    let left = state.new_untitled_tab();
    let hidden = state.new_untitled_tab();
    state.select_tab(left);
    state.select_tab(right);
    assert!(state.right_pane_active);
    assert_eq!(state.split_tabs(), Some([left, right]));
    state.reorder_tab(hidden, left);
    state.close_tab(right);
    assert_eq!(state.active_tab, Some(left));
    assert!(!state.split_editor && !state.right_pane_active);
    state.toggle_split();
    state.select_tab(hidden);
    state.focus_other_pane();
    state.toggle_split();
    assert_eq!(state.active_tab, Some(left));
    assert!(state.secondary_tab.is_none());
    state.toggle_split();
    state.select_tab(hidden);
    state.close_tab(left);
    assert_eq!(state.active_tab, Some(hidden));
    assert!(!state.split_editor && !state.right_pane_active);
    Ok(())
}
