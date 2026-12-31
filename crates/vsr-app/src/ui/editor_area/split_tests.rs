use super::*;
use crate::state::split::Layout as SplitLayout;
use crate::state::Overlay;
use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput};
use std::fs;
use vsr_config::{ContextKeys, KeyEventSpec};
use vsr_core::AppPaths;

mod breadcrumbs;
mod labels;
mod stacked;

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
    let _ = render(ctx, state, width, events);
}

fn render(
    ctx: &Context,
    state: &mut VsrAppState,
    width: f32,
    events: Vec<Event>,
) -> egui::FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 600.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| show(state, ui));
    })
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

fn visible(output: &egui::FullOutput, text: &str) -> Option<Pos2> {
    output.shapes.iter().find_map(|s| {
        let egui::Shape::Text(t) = &s.shape else { return None };
        let center = t.visual_bounding_rect().center();
        (t.galley.text().trim_end() == text && s.clip_rect.contains(center)).then_some(center)
    })
}

#[test]
fn conflict_banner_wraps_actions_and_opens_a_read_only_comparison() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let file = dir.path().canonicalize()?.join("experiment.txt");
    fs::write(&file, "old")?;
    let id = state.open_file(&file).unwrap();
    state.active_doc_mut().unwrap().insert_text("unsaved ");
    let original = state.file_snapshots[&file];
    fs::write(&file, "new")?;
    assert!(state.check_file_conflict(&file));
    for width in [1100., 330., 202.] {
        let output = render(&ctx, &mut state, width, vec![]);
        for action in ["Compare", "Dismiss", "Overwrite anyway"] {
            let at = visible(&output, action).unwrap_or_else(|| panic!("{action} at {width}"));
            assert!(at.x < width && at.y < 240., "{action} at {at:?}");
        }
        assert!(visible(&output, "Reload").is_none());
    }

    // A watcher update between down and up must invalidate the old button.
    let view = render(&ctx, &mut state, 330., vec![]);
    let overwrite = visible(&view, "Overwrite anyway").unwrap();
    frame(&ctx, &mut state, 330., vec![Event::PointerMoved(overwrite)]);
    frame(&ctx, &mut state, 330., vec![press(overwrite, true)]);
    fs::write(&file, "even newer")?;
    assert!(state.check_file_conflict(&file));
    frame(&ctx, &mut state, 330., vec![press(overwrite, false)]);
    assert!(state.conflict_state(&file).is_some());
    assert_eq!(state.file_snapshots[&file], original);

    let view = render(&ctx, &mut state, 330., vec![]);
    let compare = visible(&view, "Compare").unwrap();
    frame(&ctx, &mut state, 330., vec![Event::PointerMoved(compare)]);
    for down in [true, false] {
        frame(&ctx, &mut state, 330., vec![press(compare, down)]);
    }
    assert_eq!(state.overlay, Overlay::CompareSaved { tab_id: id });
    assert_eq!(fs::read_to_string(&file)?, "even newer");
    assert_eq!(state.active_doc().unwrap().buffer.text(), "unsaved old");
    assert_eq!(state.file_snapshots[&file], original);
    assert!(state.conflict_state(&file).is_some());
    crate::compare_saved::dismiss(&ctx);
    Ok(())
}

#[test]
fn conflict_banner_only_offers_reload_for_a_changed_clean_document() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let file = dir.path().canonicalize()?.join("sample.txt");
    fs::write(&file, "old")?;
    state.open_file(&file).unwrap();
    fs::write(&file, "fresh")?;
    assert!(state.check_file_conflict(&file));
    let output = render(&ctx, &mut state, 256., vec![]);
    assert!(visible(&output, "Compare").is_none());
    assert!(visible(&output, "Overwrite anyway").is_none());
    let reload = visible(&output, "Reload").unwrap();
    frame(&ctx, &mut state, 256., vec![Event::PointerMoved(reload)]);
    for down in [true, false] {
        frame(&ctx, &mut state, 256., vec![press(reload, down)]);
    }
    assert_eq!(state.active_doc().unwrap().buffer.text(), "fresh");
    assert!(state.conflict_state(&file).is_none());
    fs::remove_file(&file)?;
    assert!(state.check_file_conflict(&file));
    let output = render(&ctx, &mut state, 256., vec![]);
    assert!(visible(&output, "Dismiss").is_some());
    for action in ["Compare", "Reload", "Overwrite anyway"] {
        assert!(visible(&output, action).is_none());
    }
    Ok(())
}

#[test]
fn markdown_side_toolbar_live_edits_undo_and_narrow_close() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let file = dir.path().join("live.md");
    fs::write(&file, "")?;
    let id = state.open_file(&file).unwrap();
    let click_at = |state: &mut VsrAppState, width, pos| {
        frame(&ctx, state, width, vec![Event::PointerMoved(pos)]);
        for down in [true, false] {
            frame(&ctx, state, width, vec![press(pos, down)]);
        }
    };
    let toolbar = render(&ctx, &mut state, 900., vec![]);
    let button = visible(&toolbar, "\u{eb28}").expect("preview action");
    click_at(&mut state, 900., button);
    assert_eq!(state.markdown_side.as_ref().unwrap().tab, id);
    let wide = render(&ctx, &mut state, 900., vec![Event::Text("# Draft".into())]);
    assert!(visible(&wide, "Draft").unwrap().x > 450.);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "# Draft");
    execute_command(&mut state, &ctx, "undo");
    let empty = render(&ctx, &mut state, 300., vec![]);
    assert!(visible(&empty, "Draft").is_none());
    assert!(state.active_doc().unwrap().buffer.text().is_empty());
    execute_command(&mut state, &ctx, "redo");
    let narrow = render(&ctx, &mut state, 300., vec![]);
    assert!(visible(&narrow, "Draft").unwrap().y > 300.);
    let close = visible(&narrow, "×").expect("visible close button");
    let before = crate::session::fingerprint(&state);
    click_at(&mut state, 300., close);
    assert!(state.markdown_side.is_none());
    assert_eq!(crate::session::fingerprint(&state), before);
    assert_eq!(state.active_tab, Some(id));
    assert!(state.active_doc_mut().unwrap().undo());
    assert!(fs::read_to_string(file)?.is_empty());
    Ok(())
}

#[test]
fn markdown_side_keeps_split_and_hot_exit_drafts_until_actual_source_close() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    crate::session::begin(&mut state);
    let file = dir.path().join("notes.md");
    fs::write(&file, "disk")?;
    let id = state.open_file(&file).unwrap();
    state.active_doc_mut().unwrap().insert_text("# Draft\n");
    state.toggle_split();
    execute_command(&mut state, &ctx, "markdown.showPreviewToSide");
    frame(&ctx, &mut state, 1100., vec![]);
    assert_eq!(state.split_tabs(), Some([id, id]));
    let other = state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("Other draft");
    for width in [1100., 300., 600., 1100.] {
        let drawn = render(&ctx, &mut state, width, vec![]);
        assert!(visible(&drawn, "Preview: notes.md").is_some());
        assert_eq!(state.split_tabs(), Some([other, id]));
        assert_eq!(state.active_tab, Some(other));
    }
    state.select_tab(id);
    assert!(state.right_pane_active);
    crate::session::save(&state)?;
    execute_command(&mut state, &ctx, "workbench.action.closeActiveEditor");
    assert!(matches!(state.overlay, Overlay::ConfirmCloseTab { tab_id, .. } if tab_id == id));
    assert!(state.markdown_side.is_some());
    state.overlay = Overlay::None;
    state.select_tab(other);
    state.close_tab(id);
    assert!(state.markdown_side.is_none());
    assert_eq!(state.active_tab, Some(other));
    assert_ne!(state.open_file(&file), Some(id));
    assert!(state.markdown_side.is_none());
    drop(state);
    let (_, mut restored) = window(dir.path())?;
    crate::session::begin(&mut restored);
    assert!(restored.markdown_side.is_none());
    assert_eq!(restored.tabs.len(), 2);
    assert!(restored.right_pane_active && restored.split_editor);
    assert_eq!(restored.active_doc().unwrap().buffer.text(), "# Draft\ndisk");
    restored.focus_other_pane();
    assert_eq!(restored.active_doc().unwrap().buffer.text(), "Other draft");
    assert_eq!(fs::read_to_string(&file)?, "disk");
    Ok(())
}

#[test]
fn drop_targets_match_the_panes_and_leave_the_center_and_separator_clear() {
    use groups::drop_target;
    let area = Rect::from_min_max(pos2(20., 45.), pos2(921., 590.));
    let layout = SplitLayout::default();
    let left = area.with_max_x(468.);
    let right = area.with_min_x(473.);
    assert_eq!(drop_target(area, pos2(24., 60.), None), Some((false, left, layout)));
    assert_eq!(drop_target(area, pos2(900., 60.), None), Some((true, right, layout)));
    assert_eq!(drop_target(area, pos2(410., 310.), None), None);
    assert_eq!(drop_target(area, pos2(410., 60.), Some(layout)), Some((false, left, layout)));
    assert_eq!(drop_target(area, pos2(500., 60.), Some(layout)), Some((true, right, layout)));
    for pos in [pos2(19., 90.), pos2(80., 30.), pos2(470.5, 90.), pos2(700., 591.)] {
        assert_eq!(drop_target(area, pos, Some(layout)), None);
    }
    let narrow = Rect::from_min_size(Pos2::ZERO, vec2(319., 600.));
    assert_eq!(drop_target(narrow, pos2(15., 30.), Some(layout)), None);
    let stacked = SplitLayout { stacked: true, first: 500 };
    assert_eq!(
        drop_target(area, pos2(410., 60.), None),
        Some((false, area.with_max_y(315.), stacked))
    );
    assert_eq!(
        drop_target(area, pos2(450., 545.), None),
        Some((true, area.with_min_y(320.), stacked))
    );
    assert_eq!(drop_target(area, pos2(80., 317.), Some(stacked)), None);
    assert!(drop_target(narrow, pos2(185., 95.), Some(stacked)).is_some());
    assert!(drop_target(narrow.with_max_y(199.), pos2(185., 95.), Some(stacked)).is_none());
}

#[test]
fn placing_active_visible_and_hidden_tabs_reuses_two_panes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (_, mut state) = window(dir.path())?;
    let a = state.new_untitled_tab();
    let b = state.new_untitled_tab();
    let c = state.new_untitled_tab();
    state.place_tab(c, false);
    assert_eq!(state.split_tabs(), Some([c, b]));
    state.place_tab(a, true);
    assert_eq!(state.split_tabs(), Some([c, a]));
    state.place_tab(a, false);
    assert_eq!(state.split_tabs(), Some([a, c]));
    state.place_tab(c, true);
    assert!(state.right_pane_active);
    assert_eq!(state.active_tab, Some(c));
    state.place_tab(b, false);
    state.place_tab(u64::MAX, true);
    assert_eq!(state.split_tabs(), Some([b, c]));
    assert_eq!(state.tabs.iter().map(|t| t.id).collect::<Vec<_>>(), [a, b, c]);
    Ok(())
}

fn drag_first_tab(ctx: &Context, state: &mut VsrAppState, to: Pos2) -> Option<Rect> {
    let start = pos2(35., 24.);
    frame(ctx, state, 1000., vec![Event::PointerMoved(start)]);
    frame(ctx, state, 1000., vec![press(start, true)]);
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000., 600.))),
        events: vec![Event::PointerMoved(to)],
        ..Default::default()
    };
    let mut area = Rect::NOTHING;
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            area = ui.available_rect_before_wrap();
            area.min.y += TAB_BAR_HEIGHT;
            show(state, ui);
        });
    });
    assert_eq!(state.dragged_tab_id, Some(state.tabs[0].id));
    let fill = state.palette.accent.gamma_multiply(0.24);
    let painted = output.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.fill == fill => Some(r.rect),
        _ => None,
    });
    let layout = state.split_editor.then_some(state.split_layout);
    assert_eq!(painted, groups::drop_target(area, to, layout).map(|(_, rect, _)| rect));
    painted
}

#[test]
fn pinned_editors_survive_bulk_close_but_explicit_close_confirms_dirty_text() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let saved = state.new_untitled_tab();
    let dirty = state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("draft 🌍");
    for command in ["workbench.action.pinEditor", "workbench.action.unpinEditor"] {
        assert!(vsr_core::find_command(command).is_some());
    }
    execute_command(&mut state, &ctx, "workbench.action.pinEditor");
    state.set_tab_pinned(saved, true);
    state.set_tab_pinned(u64::MAX, true);
    let ids = |s: &VsrAppState| s.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
    assert_eq!(ids(&state), [dirty, saved]);
    assert_eq!(state.active_tab, Some(dirty));
    let other = state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("other");
    let clean = state.new_untitled_tab();
    state.reorder_tab(dirty, saved);
    state.reorder_tab(other, dirty);
    state.reorder_tab(saved, clean);
    assert_eq!(ids(&state), [saved, dirty, other, clean]);
    execute_command(&mut state, &ctx, "workbench.action.closeSavedEditors");
    assert_eq!(ids(&state), [saved, dirty, other]);
    state.new_untitled_tab();
    state.select_tab(other);
    execute_command(&mut state, &ctx, "workbench.action.closeOtherEditors");
    assert_eq!(ids(&state), [saved, dirty, other]);
    assert_eq!(state.overlay, Overlay::None);
    execute_command(&mut state, &ctx, "workbench.action.closeAllEditors");
    assert_eq!(
        state.overlay,
        Overlay::ConfirmCloseTab { tab_id: other, remaining: vec![], bulk: true }
    );
    state.overlay = Overlay::None;
    state.close_tab(other);
    execute_command(&mut state, &ctx, "workbench.action.closeAllEditors");
    assert_eq!(ids(&state), [saved, dirty]);
    assert!(state.has_dirty_tabs());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft 🌍");
    execute_command(&mut state, &ctx, "workbench.action.closeActiveEditor");
    assert_eq!(
        state.overlay,
        Overlay::ConfirmCloseTab { tab_id: dirty, remaining: vec![], bulk: false }
    );
    state.overlay = Overlay::None;
    state.select_tab(saved);
    execute_command(&mut state, &ctx, "workbench.action.unpinEditor");
    assert_eq!(ids(&state), [dirty, saved]);
    execute_command(&mut state, &ctx, "workbench.action.closeSavedEditors");
    assert_eq!(ids(&state), [dirty]);
    Ok(())
}

#[test]
fn pin_while_bulk_close_waits_protects_the_queue_and_cancels_the_current_prompt(
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    for decision in ["Save", "Don't Save"] {
        let (ctx, mut state) = window(dir.path())?;
        ctx.style_mut(|style| style.animation_time = 0.);
        let first = dir.path().join("first.txt");
        fs::write(&first, "disk")?;
        let a = state.open_file(&first).unwrap();
        state.active_doc_mut().unwrap().insert_text("draft ");
        let b = state.new_untitled_tab();
        let c = state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("keep this");
        let keep = state.new_untitled_tab();
        state.close_other_tabs(keep);
        assert_eq!(
            state.overlay,
            Overlay::ConfirmCloseTab { tab_id: a, remaining: vec![c, b], bulk: true }
        );
        state.set_tab_pinned(b, true);

        // Drive the actual overlay continuation, including the Save path.
        let dialog = |state: &mut VsrAppState, events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(840., 600.))),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| crate::ui::overlays::show(state, ctx))
        };
        let _ = dialog(&mut state, vec![]);
        let _ = dialog(&mut state, vec![]);
        let frame = dialog(&mut state, vec![]);
        let pos = frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == decision => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("close confirmation");
        let _ = dialog(&mut state, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let _ = dialog(&mut state, vec![press(pos, pressed)]);
        }
        assert_eq!(
            fs::read_to_string(&first)?,
            if decision == "Save" { "draft disk" } else { "disk" }
        );
        assert!(state.tab_pinned(b));
        assert_eq!(
            state.overlay,
            Overlay::ConfirmCloseTab { tab_id: c, remaining: vec![], bulk: true }
        );
        state.set_tab_pinned(c, true);
        assert_eq!(state.overlay, Overlay::None);
        assert_eq!(state.active_tab, Some(keep));
        assert_eq!(state.tabs.len(), 3);
        state.close_unpinned_tabs();
        assert_eq!(state.tabs.len(), 2);
        state.select_tab(c);
        assert_eq!(state.active_doc().unwrap().buffer.text(), "keep this");
        execute_command(&mut state, &ctx, "workbench.action.closeActiveEditor");
        assert_eq!(
            state.overlay,
            Overlay::ConfirmCloseTab { tab_id: c, remaining: vec![], bulk: false }
        );
    }
    Ok(())
}

#[test]
fn pinned_save_as_and_reopen_do_not_inherit_a_stale_close_request() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (_, mut state) = window(dir.path())?;
    let first = state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("pause");
    let saved = state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("雪 draft");
    state.close_unpinned_tabs();
    let Overlay::ConfirmCloseTab { tab_id, remaining, .. } = state.overlay.clone() else {
        panic!("expected confirmation");
    };
    assert_eq!(tab_id, first);
    state.set_tab_pinned(saved, true);
    assert!(state.save_tab_as(saved, dir.path().join("saved.txt")));
    state.overlay = Overlay::None;
    state.close_tab(first);
    // Even an earlier copy of the pending IDs must respect the current pin.
    state.request_close_tabs(remaining.clone());
    assert_eq!(state.active_tab, Some(saved));
    state.request_close_tab(saved);
    state.reopen_closed_file();
    let fresh = state.active_tab.unwrap();
    assert_ne!(fresh, saved);
    assert!(state.tab_pinned(fresh));
    state.set_tab_pinned(fresh, false);
    state.request_close_tabs(remaining);
    assert_eq!(state.active_tab, Some(fresh));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "雪 draft");
    Ok(())
}

#[cfg(unix)]
#[test]
fn stale_reopen_alias_cannot_transfer_a_pin_to_a_different_editor() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (_, mut state) = window(dir.path())?;
    let old = dir.path().join("old.txt");
    let other = dir.path().join("other.txt");
    fs::write(&old, "first")?;
    fs::write(&other, "second")?;
    let id = state.open_file(&old).unwrap();
    state.set_tab_pinned(id, true);
    state.request_close_tab(id);
    let other_id = state.open_file(&other).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft ");
    let cursor = state.active_doc().unwrap().cursor_position();
    fs::remove_file(&old)?;
    std::os::unix::fs::symlink(&other, &old)?;
    state.reopen_closed_file();
    assert!(!state.tab_pinned(other_id));
    assert_eq!(state.active_doc().unwrap().cursor_position(), cursor);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft second");
    Ok(())
}

#[test]
fn pinned_tab_ignores_middle_click_and_reopens_under_its_new_id() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let path = dir.path().join("notes.txt");
    fs::write(&path, "雪🌍text")?;
    for _ in 0..6 {
        state.new_untitled_tab();
    }
    let id = state.open_file(&path).unwrap();
    let pos = vsr_core::Position::new(0, 2);
    state.active_doc_mut().unwrap().set_cursor_position(pos);
    frame(&ctx, &mut state, 340., vec![]);
    execute_command(&mut state, &ctx, "workbench.action.pinEditor");
    let middle_click = |state: &mut VsrAppState| {
        let pos = pos2(35., 24.);
        frame(&ctx, state, 340., vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(
                &ctx,
                state,
                340.,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Middle,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
    };
    middle_click(&mut state);
    assert_eq!(state.tabs.len(), 7);
    assert_eq!(state.tabs[0].id, id);
    assert!(state.tab_pinned(id));
    state.request_close_tab(id);
    assert!(!state.tab_pinned(id));
    execute_command(&mut state, &ctx, "workbench.action.reopenClosedEditor");
    let new = state.active_tab.unwrap();
    assert_ne!(id, new);
    assert!(state.tab_pinned(new));
    assert_eq!(state.active_doc().unwrap().cursor_position(), pos);
    state.set_tab_pinned(new, false);
    middle_click(&mut state);
    assert_eq!(state.tabs.len(), 6);
    assert!(!state.tabs.iter().any(|t| t.id == new));
    Ok(())
}

#[test]
fn tab_drag_preserves_dirty_selection_save_and_undo_across_a_swap() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let first = dir.path().join("a.txt");
    let second = dir.path().join("b.txt");
    fs::write(&first, "one")?;
    fs::write(&second, "two")?;
    let a = state.open_file(&first).unwrap();
    let selection = vsr_editor::Cursor::selection(0, 5);
    let doc = state.active_doc_mut().unwrap();
    doc.insert_text("draft🚀");
    doc.cursors = vec![selection];
    let b = state.open_file(&second).unwrap();
    state.set_tab_pinned(a, true);
    let end = pos2(890., 180.);
    assert!(drag_first_tab(&ctx, &mut state, end).is_some());
    assert_eq!(state.active_tab, Some(b));
    assert!(!state.split_editor);
    frame(&ctx, &mut state, 1000., vec![press(end, false)]);
    assert_eq!(state.split_tabs(), Some([b, a]));
    assert_eq!(state.dragged_tab_id, None);
    assert!(state.right_pane_active && state.editor_focused);
    assert!(state.tab_pinned(a));
    execute_command(&mut state, &ctx, "workbench.action.unpinEditor");
    execute_command(&mut state, &ctx, "workbench.action.pinEditor");
    assert_eq!(state.split_tabs(), Some([b, a]));
    assert!(state.tab_pinned(a));
    assert_eq!(state.active_doc().unwrap().primary_cursor(), selection);
    assert!(state.active_doc().unwrap().is_dirty());
    ctrl_s(&ctx, &mut state);
    assert_eq!(fs::read_to_string(&first)?, "draft🚀one");
    assert_eq!(fs::read_to_string(&second)?, "two");
    let left = pos2(410., 180.);
    assert!(drag_first_tab(&ctx, &mut state, left).is_some());
    frame(&ctx, &mut state, 1000., vec![press(left, false)]);
    assert_eq!(state.split_tabs(), Some([a, b]));
    assert!(!state.right_pane_active);
    frame(&ctx, &mut state, 1000., vec![Event::Text("edit".into())]);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "edit🚀one");
    let doc = state.active_doc_mut().unwrap();
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "draft🚀one");
    assert!(!doc.is_dirty());
    assert!(state.tab_pinned(a));
    Ok(())
}

#[test]
fn canceled_tab_drags_never_reorder_or_change_focus() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let a = state.new_untitled_tab();
    let b = state.new_untitled_tab();
    let end = pos2(72., 240.);
    for cancel in [
        Event::PointerGone,
        Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
    ] {
        assert!(drag_first_tab(&ctx, &mut state, end).is_some());
        frame(&ctx, &mut state, 1000., vec![cancel]);
        assert_eq!(state.dragged_tab_id, None);
        frame(&ctx, &mut state, 1000., vec![press(end, false)]);
    }
    assert!(drag_first_tab(&ctx, &mut state, end).is_some());
    state.overlay = Overlay::CommandPalette;
    frame(&ctx, &mut state, 1000., vec![press(end, false)]);
    state.overlay = Overlay::None;
    for outside in [pos2(440., 180.), pos2(1010., 180.)] {
        assert!(drag_first_tab(&ctx, &mut state, outside).is_none());
        frame(&ctx, &mut state, 1000., vec![press(outside, false)]);
    }
    assert_eq!(state.dragged_tab_id, None);
    assert_eq!(state.active_tab, Some(b));
    assert!(!state.split_editor);
    assert_eq!(state.tabs[0].id, a);
    let other_tab = pos2(172., 23.);
    assert!(drag_first_tab(&ctx, &mut state, other_tab).is_none());
    frame(&ctx, &mut state, 1000., vec![press(other_tab, false)]);
    assert_eq!(state.tabs[0].id, b);
    assert_eq!(state.active_tab, Some(b));
    assert!(!state.split_editor);
    Ok(())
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
fn editor_groups_maximized_hit_testing_and_toolbar_restore_follow_the_real_divider(
) -> anyhow::Result<()> {
    use vsr_core::command::editor_groups as group;
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let first = state.new_untitled_tab();
    state.split_towards(false);
    let second = state.new_untitled_tab();
    state.split_layout.first = 655;
    execute_command(&mut state, &ctx, group::MAXIMIZE);
    let narrow = render(&ctx, &mut state, 292., vec![]);
    assert!(visible(&narrow, "\u{eabb}").is_some());
    let wide = render(&ctx, &mut state, 1000., vec![]);
    let restore = visible(&wide, "\u{eabb}").expect("restore action");
    click(&ctx, &mut state, 560.);
    assert_eq!(state.active_tab, Some(second));
    let start = pos2(35., 24.);
    let end = pos2(70., 200.);
    frame(&ctx, &mut state, 1000., vec![Event::PointerMoved(start)]);
    frame(&ctx, &mut state, 1000., vec![press(start, true)]);
    frame(&ctx, &mut state, 1000., vec![Event::PointerMoved(end)]);
    assert_eq!(state.dragged_tab_id, Some(first));
    frame(&ctx, &mut state, 1000., vec![press(end, false)]);
    assert!(state.group_maximized && state.dragged_tab_id.is_none());
    assert_eq!(state.active_tab, Some(second));
    frame(&ctx, &mut state, 1000., vec![Event::PointerMoved(restore)]);
    for down in [true, false] {
        frame(&ctx, &mut state, 1000., vec![press(restore, down)]);
    }
    assert!(!state.group_maximized);
    assert_eq!(state.split_tabs(), Some([first, second]));
    assert_eq!(state.split_layout.first, 655);
    click(&ctx, &mut state, 560.);
    assert_eq!(state.active_tab, Some(first));
    execute_command(&mut state, &ctx, group::EXPAND);
    click(&ctx, &mut state, 780.);
    assert_eq!(state.active_tab, Some(first));
    click(&ctx, &mut state, 920.);
    assert_eq!(state.active_tab, Some(second));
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
    execute_command(&mut state, &ctx, vsr_core::command::editor_groups::LEFT);
    assert!(!state.right_pane_active);
    execute_command(&mut state, &ctx, vsr_core::command::editor_groups::MAXIMIZE);
    assert!(state.group_maximized);
    frame(&ctx, &mut state, 1000., vec![Event::Text("!".into())]);
    state.request_close_tab(id);
    assert!(!state.split_editor && !state.right_pane_active && state.secondary_tab.is_none());
    assert!(!state.group_maximized);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "Ω!");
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
