use super::*;
use crate::state::Overlay;
use egui::{Modifiers, RawInput};
use std::fs;

const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };

fn key(key: Key, shift: bool) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers { shift, ..CTRL },
    }
}

fn plain(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

fn window(root: &std::path::Path) -> anyhow::Result<(VsrApp, Context, [u64; 3])> {
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let a = state.new_untitled_tab();
    let b = state.new_untitled_tab();
    let c = state.new_untitled_tab();
    let ctx = Context::default();
    let app = VsrApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), state);
    Ok((app, ctx, [a, b, c]))
}

fn frame(
    app: &mut VsrApp,
    ctx: &Context,
    modifiers: Modifiers,
    events: Vec<Event>,
) -> egui::FullOutput {
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(940., 620.))),
        modifiers,
        events,
        ..Default::default()
    };
    eframe::App::raw_input_hook(app, ctx, &mut input);
    ctx.run(input, |ctx| {
        app.handle_global_shortcuts(ctx);
        egui::CentralPanel::default()
            .show(ctx, |ui| crate::ui::editor_area::show(&mut app.state, ui));
        show(&app.state, ctx);
        app.input.finish(ctx, &mut app.state);
    })
}

#[test]
fn held_ctrl_cycles_a_frozen_order_and_commits_only_on_release() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, ctx, [a, b, c]) = window(temp.path())?;
    app.state.set_tab_pinned(b, true);
    app.state.select_tab(a);
    app.state.active_doc_mut().unwrap().insert_text("draft");
    app.state.toggle_split();
    app.state.focus_group(true);
    app.state.select_tab(c);
    let strip = app.state.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
    for (reverse, target) in [(false, a), (false, b), (false, c), (true, b), (true, a)] {
        frame(&mut app, &ctx, CTRL, vec![key(Key::Tab, reverse)]);
        let history = &app.state.mru;
        assert_eq!(history.order[history.selected.unwrap()], target);
        assert_eq!(app.state.active_tab, Some(c));
        assert_eq!(app.state.split_tabs(), Some([a, c]));
        assert!(app.state.right_pane_active);
    }
    frame(&mut app, &ctx, Modifiers::NONE, vec![]);
    assert_eq!(app.state.active_tab, Some(a));
    assert_eq!(app.state.split_tabs(), Some([a, c]));
    assert!(!app.state.right_pane_active);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "draft");
    app.state.active_doc_mut().unwrap().undo();
    assert!(app.state.active_doc().unwrap().buffer.text().is_empty());
    assert!(app.state.tab_pinned(b));
    assert_eq!(app.state.tabs.iter().map(|t| t.id).collect::<Vec<_>>(), strip);
    // Two quick taps toggle the previous editor, including across panes.
    for id in [c, a] {
        frame(&mut app, &ctx, Modifiers::NONE, vec![key(Key::Tab, false)]);
        assert_eq!(app.state.active_tab, Some(id));
        assert!(app.state.mru.selected.is_none());
    }
    Ok(())
}

#[test]
fn batched_ctrl_tabs_and_escape_stay_in_order_behind_edits() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, ctx, [a, _, c]) = window(temp.path())?;
    let tab = || key(Key::Tab, false);
    frame(
        &mut app,
        &ctx,
        Modifiers::NONE,
        vec![Event::Text("before".into()), tab(), tab(), key(Key::Escape, false)],
    );
    for _ in 0..3 {
        frame(&mut app, &ctx, Modifiers::NONE, vec![]);
        assert_eq!(app.state.active_tab, Some(c));
    }
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "before");
    assert!(app.state.mru.selected.is_none());
    frame(&mut app, &ctx, Modifiers::NONE, vec![tab(), tab(), Event::Text("after".into())]);
    assert_eq!(app.state.active_tab, Some(c));
    frame(&mut app, &ctx, Modifiers::NONE, vec![]);
    assert_eq!(app.state.active_tab, Some(a));
    frame(&mut app, &ctx, Modifiers::NONE, vec![]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "after");
    // Holding Ctrl for an unrelated command cancels the tentative choice.
    frame(&mut app, &ctx, Modifiers::NONE, vec![tab(), key(Key::W, false)]);
    frame(&mut app, &ctx, Modifiers::NONE, vec![]);
    assert_eq!(app.state.active_tab, Some(a));
    assert!(matches!(app.state.overlay, Overlay::ConfirmCloseTab { tab_id, .. } if tab_id == a));
    Ok(())
}

#[test]
fn duplicate_titles_show_paths_without_moving_focus_or_saving_on_preview() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, ctx, _) = window(temp.path())?;
    for folder in ["one", "two"] {
        let dir = temp.path().join(folder);
        fs::create_dir(&dir)?;
        let file = dir.join("same.txt");
        fs::write(&file, "saved")?;
        app.state.open_file(&file).unwrap();
    }
    let file = temp.path().join("two/same.txt");
    let id = app.state.active_tab;
    app.state.settings.files_auto_save = vsr_config::AutoSave::OnFocusChange;
    app.state.active_doc_mut().unwrap().insert_text("changed ");
    let checkpoint = |app: &mut VsrApp| {
        let focused = crate::app::editor_area_focused(&app.state, &ctx);
        assert!(focused);
        app.autosave.update(&mut app.state, true, focused, std::time::Instant::now());
    };
    checkpoint(&mut app);
    let out = frame(&mut app, &ctx, CTRL, vec![key(Key::Tab, false)]);
    for folder in ["one", "two"] {
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
            if t.galley.text().ends_with(folder))));
    }
    checkpoint(&mut app);
    frame(&mut app, &ctx, CTRL, vec![key(Key::Escape, false)]);
    frame(&mut app, &ctx, Modifiers::NONE, vec![]);
    checkpoint(&mut app);
    assert_eq!(app.state.active_tab, id);
    assert_eq!(fs::read_to_string(&file)?, "saved");
    assert!(app.state.active_doc().unwrap().is_dirty());
    frame(&mut app, &ctx, Modifiers::NONE, vec![key(Key::Tab, false)]);
    checkpoint(&mut app);
    assert_eq!(fs::read_to_string(&file)?, "changed saved");
    Ok(())
}

#[test]
fn narrow_switcher_fits_whole_hints_and_disambiguates_identical_filenames() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, ctx, _) = window(temp.path())?;
    for (name, alias) in [("one", "Client"), ("two", "Service")] {
        let dir = temp.path().join(name).join("src");
        fs::create_dir_all(&dir)?;
        let file = dir.join("flight.txt");
        fs::write(&file, alias)?;
        app.state.open_file(&file).unwrap();
        let path = app.state.active_doc().unwrap().path.as_ref().unwrap();
        app.state.folders.push((path.parent().unwrap().parent().unwrap().to_owned(), alias.into()));
    }
    step(&mut app.state, PREVIOUS);
    for width in [1360., 422., 298., 180., 120.] {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 360.))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| show(&app.state, ctx));
        let mut labels = Vec::new();
        for shape in &out.shapes {
            let egui::Shape::Text(t) = &shape.shape else { continue };
            assert!(t.pos.x >= shape.clip_rect.left() + 5.);
            assert!(t.pos.x + t.galley.size().x <= shape.clip_rect.right() - 5.);
            assert_eq!(t.galley.rows.len(), 1);
            labels.push(t.galley.text());
        }
        assert!(labels[0].contains("2 / 5"), "{labels:?}");
        if width >= 180. {
            assert!(labels[0].contains("Release Ctrl"), "{labels:?}");
        }
        if width >= 298. {
            assert!(labels[0].contains("Esc"), "{labels:?}");
            for name in ["Client/src", "Service/src"] {
                assert!(labels.contains(&name), "{labels:?}");
            }
        }
    }
    let root = app.state.folders[0].0.clone();
    app.state.folders[1].1 = "Client".into();
    assert!(folder_label(&app.state, &root).ends_with("one"));
    app.state.folders.push((root.join("src"), "Nested".into()));
    assert_eq!(folder_label(&app.state, &root.join("src/sub")), "Nested/sub");
    Ok(())
}

#[test]
fn escape_blur_close_and_workspace_change_cancel_the_selection() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, ctx, [a, b, c]) = window(temp.path())?;
    let begin = |app: &mut VsrApp| {
        frame(app, &ctx, CTRL, vec![key(Key::Tab, false)]);
        assert!(app.state.mru.selected.is_some());
    };
    let release = |app: &mut VsrApp| {
        frame(app, &ctx, Modifiers::NONE, vec![]);
        assert!(app.state.mru.selected.is_none());
        assert_eq!(app.state.active_tab, Some(c));
    };
    begin(&mut app);
    frame(&mut app, &ctx, Modifiers::NONE, vec![Event::WindowFocused(false)]);
    release(&mut app);
    begin(&mut app);
    app.state.overlay = Overlay::ConfirmQuit;
    release(&mut app);
    app.state.overlay = Overlay::None;
    begin(&mut app);
    app.state.close_tab(b);
    release(&mut app);
    begin(&mut app);
    let root = temp.path().join("workspace");
    fs::create_dir(&root)?;
    assert!(app.state.activate_folders(vec![(root.canonicalize()?, "Folder".into())], None));
    release(&mut app);
    crate::actions::execute_command(&mut app.state, &ctx, PREVIOUS);
    assert_eq!(app.state.active_tab, Some(a));
    Ok(())
}

#[test]
fn physical_control_and_mac_command_remain_distinct_for_tab() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, ctx, [a, _, c]) = window(temp.path())?;
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"cmd+tab","command":"workbench.action.toggleSidebarVisibility"}]"#,
    )?;
    let sidebar = app.state.sidebar_visible;
    let mut tab = plain(Key::Tab);
    if let Event::Key { modifiers, .. } = &mut tab {
        modifiers.command = true;
        modifiers.mac_cmd = true;
    }
    frame(&mut app, &ctx, Modifiers::NONE, vec![tab]);
    assert_eq!(app.state.active_tab, Some(c));
    assert_ne!(app.state.sidebar_visible, sidebar);
    let mut reverse = key(Key::Tab, true);
    if let Event::Key { modifiers, .. } = &mut reverse {
        modifiers.command = false;
    }
    frame(&mut app, &ctx, Modifiers::NONE, vec![reverse]);
    assert_eq!(app.state.active_tab, Some(a));
    Ok(())
}

#[test]
fn text_fields_modals_terminal_and_user_bindings_keep_their_tab() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, ctx, [_, b, c]) = window(temp.path())?;
    let tap = |app: &mut VsrApp| {
        frame(app, &ctx, Modifiers::NONE, vec![key(Key::Tab, false)]);
        assert_eq!(app.state.active_tab, Some(c));
        assert!(app.state.mru.selected.is_none());
    };
    app.state.overlay = Overlay::CommandPalette;
    tap(&mut app);
    app.state.overlay = Overlay::None;
    app.state.find_bar.open = true;
    tap(&mut app);
    app.state.find_bar.open = false;
    app.state.terminal_focused = true;
    tap(&mut app);
    app.state.terminal_focused = false;
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.text_edit_singleline(&mut String::new()).request_focus();
        });
    });
    assert!(editing_text_field(&ctx));
    tap(&mut app);
    ctx.memory_mut(|m| m.stop_text_input());
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"ctrl+tab x","command":"workbench.action.toggleSidebarVisibility"}]"#,
    )?;
    let sidebar = app.state.sidebar_visible;
    tap(&mut app);
    assert_eq!(app.pending_chords.len(), 1);
    frame(&mut app, &ctx, Modifiers::NONE, vec![plain(Key::X), Event::Text("x".into())]);
    assert_ne!(app.state.sidebar_visible, sidebar);
    assert!(app.state.active_doc().unwrap().buffer.text().is_empty());
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"ctrl+tab","command":"workbench.action.toggleSidebarVisibility"}]"#,
    )?;
    tap(&mut app);
    assert_eq!(app.state.sidebar_visible, sidebar);
    app.state.keybindings = vsr_config::KeybindingMatcher::with_defaults();
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"ctrl+tab","command":"-workbench.action.quickOpenPreviousRecentlyUsedEditor"},
        {"key":"f8","command":"workbench.action.quickOpenPreviousRecentlyUsedEditor"}
    ]"#,
    )?;
    tap(&mut app);
    frame(&mut app, &ctx, Modifiers::NONE, vec![plain(Key::F8)]);
    assert_eq!(app.state.active_tab, Some(b));
    Ok(())
}
