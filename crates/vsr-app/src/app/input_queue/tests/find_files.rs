use super::{dispatch_frame, editing_app, key_event, shifted_command, Context, Event, Key, VsrApp};
use crate::actions::execute_command;
use crate::state::{ActivityView, AsyncMessage, Overlay, PanelTab};
use crate::ui::{activity_bar, editor_area, sidebar};
use egui::{pos2, Modifiers, PointerButton, RawInput, Rect};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use vsr_editor::Cursor;

const FIND: &str = "workbench.action.findInFiles";
const REPLACE: &str = "workbench.action.replaceInFiles";

fn shortcut(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: shifted_command(),
    }
}

// Use the normal input queue and widget order, including a narrow sidebar.
fn batch(app: &mut VsrApp, ctx: &Context, mut events: Vec<Event>) {
    for pass in 0..16 {
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_max(pos2(0., 0.), pos2(820., 500.))),
            events: std::mem::take(&mut events),
            ..Default::default()
        };
        eframe::App::raw_input_hook(app, ctx, &mut input);
        if pass != 0 && input.events.is_empty() {
            return;
        }
        let _ = ctx.run(input, |ctx| {
            app.handle_global_shortcuts(ctx);
            egui::SidePanel::left("activity")
                .exact_width(activity_bar::ACTIVITY_BAR_WIDTH)
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| activity_bar::show(&mut app.state, ui));
            if app.state.sidebar_visible {
                let panel = egui::SidePanel::left("sidebar")
                    .default_width(170.)
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| sidebar::show(&mut app.state, ui));
                assert_eq!(panel.response.rect.width(), 170.);
            }
            egui::CentralPanel::default().show(ctx, |ui| editor_area::show(&mut app.state, ui));
            app.input.finish(ctx, &mut app.state);
        });
    }
    panic!("input queue did not drain");
}

#[test]
fn find_files_shortcuts_refocus_but_the_icon_still_toggles() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    app.state.new_untitled_tab();
    app.state.sidebar_visible = false;
    app.state.search.replace_text = "manual".into();
    batch(&mut app, &ctx, vec![shortcut(Key::H), Event::Text("first".into())]);
    assert!(app.state.sidebar_visible && app.state.search.show_replace);
    assert_eq!(app.state.search.query, "first");
    assert_eq!(app.state.search.replace_text, "manual");
    batch(&mut app, &ctx, vec![shortcut(Key::H), Event::Text("second".into())]);
    assert_eq!(app.state.search.replace_text, "second");
    batch(&mut app, &ctx, vec![shortcut(Key::F)]);
    assert_eq!(app.state.search.query, "first");
    assert!(!app.state.search.show_replace);
    batch(&mut app, &ctx, vec![shortcut(Key::F), Event::Text("新".into())]);
    assert_eq!(app.state.active_view, ActivityView::Search);
    assert!(app.state.sidebar_visible && crate::app::editing_text_field(&ctx));
    assert_eq!(app.state.search.query, "新");
    assert_eq!(app.state.search.replace_text, "second");
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "");
    let pos = pos2(24., 72.);
    batch(&mut app, &ctx, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        let event = Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        batch(&mut app, &ctx, vec![event]);
    }
    assert!(!app.state.sidebar_visible);
    Ok(())
}

#[test]
fn find_files_seed_is_literal_and_invalidates_preview_and_queued_replies() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    let path = dir.path().join("source.txt");
    let source = "a.b猫\naxb猫\n";
    std::fs::write(&path, source)?;
    app.state.workspace_root = Some(dir.path().to_owned());
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    doc.paste_text("a.b猫");
    doc.cursors = vec![Cursor::selection(4, 0)];
    let search = &mut app.state.search;
    search.query = "old".into();
    search.use_regex = true;
    search.show_replace = true;
    search.replace_text = "manual".into();
    search.include_glob = "*.txt".into();
    search.replace_preview.push(vsr_workspace::ReplacePreview {
        path: path.clone(),
        line: 1,
        old_line: "old".into(),
        new_line: "manual".into(),
        replacement_count: 1,
    });
    search
        .expected_snapshots
        .insert(path.clone(), vsr_workspace::FileSnapshot::from_bytes(b"old", 0));
    let old_search = Arc::new(AtomicBool::new(false));
    let old_preview = Arc::new(AtomicBool::new(false));
    search.search_cancel_flag = Some(old_search.clone());
    search.replace_preview_cancel_flag = Some(old_preview.clone());
    search.replace_running = true;
    let generation = search.last_generation;
    let preview_generation = search.replace_generation;
    batch(&mut app, &ctx, vec![shortcut(Key::H)]);
    assert!(old_search.load(Ordering::Relaxed) && old_preview.load(Ordering::Relaxed));
    assert_eq!(app.state.search.query, r"a\.b猫");
    assert!(app.state.search.use_regex && app.state.search.show_replace);
    assert!(app.state.search.replace_preview.is_empty());
    assert!(app.state.search.expected_snapshots.is_empty());
    assert!(!app.state.search.replace_running && !app.state.search.replace_apply_running);
    assert_eq!(app.state.search.replace_text, "manual");
    assert_eq!(app.state.search.include_glob, "*.txt");
    app.state
        .async_tx
        .send(AsyncMessage::SearchFinished { generation, result: Err("stale search".into()) })
        .unwrap();
    app.state
        .async_tx
        .send(AsyncMessage::ReplacePreviewFinished {
            generation: preview_generation,
            result: Err("stale preview".into()),
        })
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while app.state.search.running {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
        app.state.drain_async_messages();
    }
    assert!(app.state.search.error.is_none() && app.state.search.replace_error.is_none());
    assert_eq!(app.state.search.summary.results.len(), 1);
    assert_eq!(app.state.search.summary.results[0].line, 1);
    assert_eq!(std::fs::read_to_string(path)?, source);
    Ok(())
}

#[test]
fn find_files_rejects_bad_selections_and_leaves_an_active_apply_untouched() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    app.state.new_untitled_tab();
    app.state.search.query = "manual".into();
    for text in ["", "  ", "x\ny", "a\u{2028}b", "x\u{202e}", "猫".repeat(257).as_str()] {
        let doc = app.state.active_doc_mut().unwrap();
        doc.replace_all_text(text);
        doc.select_all();
        app.state.editor_focused = true;
        execute_command(&mut app.state, &ctx, FIND);
        assert_eq!(app.state.search.query, "manual");
    }
    app.state.search.replace_apply_running = true;
    let generation = app.state.search.replace_generation;
    execute_command(&mut app.state, &ctx, REPLACE);
    assert_eq!(app.state.search.replace_generation, generation);
    assert!(!app.state.search.show_replace);
    assert!(app.state.search.replace_apply_running);
    Ok(())
}

#[test]
fn find_files_shortcuts_leave_terminal_dialogs_and_user_overrides_alone() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    app.state.new_untitled_tab();
    app.state.sidebar_visible = false;
    for id in [FIND, REPLACE] {
        assert!(vsr_core::find_command(id).is_some());
    }
    app.state.panel_visible = true;
    app.state.active_panel_tab = PanelTab::Terminal;
    app.state.terminal_focused = true;
    for key in [Key::F, Key::H] {
        let event = shortcut(key);
        assert_eq!(dispatch_frame(&mut app, &ctx, shifted_command(), vec![event.clone()]), [event]);
    }
    app.state.terminal_focused = false;
    app.state.overlay = Overlay::CommandPalette;
    dispatch_frame(&mut app, &ctx, shifted_command(), vec![shortcut(Key::H)]);
    assert!(!app.state.sidebar_visible);
    app.state.overlay = Overlay::None;
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"ctrl+shift+f","command":"-workbench.view.search"},
        {"key":"ctrl+shift+h x","command":"workbench.action.togglePanel"}
    ]"#,
    )?;
    batch(&mut app, &ctx, vec![shortcut(Key::F), shortcut(Key::H), key_event(Key::X, true)]);
    assert!(!app.state.panel_visible && !app.state.sidebar_visible);
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"ctrl+shift+h","command":"workbench.action.togglePanel"}]"#,
    )?;
    batch(&mut app, &ctx, vec![shortcut(Key::H)]);
    assert!(app.state.panel_visible && !app.state.sidebar_visible);
    Ok(())
}
