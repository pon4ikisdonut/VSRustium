use std::path::Path;

use egui::{Context, Event, Key};

use crate::app::VsrApp;
use crate::state::{Overlay, VsrAppState};
use crate::ui::editor_area;

mod bracket;
mod editor_groups;
mod find_files;
mod find_selection;
mod folding;
mod insert_cursor;
mod marker;
mod navigation;
mod roots;
mod smart_select;
mod zen;

fn key_event(key: Key, pressed: bool) -> Event {
    Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE }
}

fn shortcut(key: Key) -> Event {
    let mut event = key_event(key, true);
    if let Event::Key { modifiers, .. } = &mut event {
        modifiers.ctrl = true;
        modifiers.command = true;
    }
    event
}

// Deliver one OS batch, then run the repaints it requests. Exercise both
// shortcut dispatch and the actual widgets (including the editor's own keys).
fn run_batch(app: &mut VsrApp, ctx: &Context, mut events: Vec<Event>) {
    for _ in 0..16 {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000., 600.))),
            events: std::mem::take(&mut events),
            ..Default::default()
        };
        eframe::App::raw_input_hook(app, ctx, &mut input);
        if input.events.is_empty() {
            return;
        }
        let _ = ctx.run(input, |ctx| {
            app.handle_global_shortcuts(ctx);
            egui::CentralPanel::default().show(ctx, |ui| editor_area::show(&mut app.state, ui));
            crate::ui::overlays::show(&mut app.state, ctx);
            app.input.finish(ctx, &mut app.state);
        });
    }
    panic!("input queue did not drain");
}

fn editing_app(root: &Path) -> anyhow::Result<(VsrApp, Context)> {
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let ctx = Context::default();
    let app = VsrApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), state);
    Ok((app, ctx))
}

#[cfg(unix)]
fn terminal_batch(app: &mut VsrApp, ctx: &Context, mut events: Vec<Event>) {
    for _ in 0..16 {
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600., 260.))),
            events: std::mem::take(&mut events),
            ..Default::default()
        };
        eframe::App::raw_input_hook(app, ctx, &mut raw);
        if raw.events.is_empty() {
            return;
        }
        let _ = ctx.run(raw, |ctx| {
            app.handle_global_shortcuts(ctx);
            egui::CentralPanel::default()
                .show(ctx, |ui| crate::ui::panel::show(&mut app.state, ui));
            crate::ui::overlays::show(&mut app.state, ctx);
            app.input.finish(ctx, &mut app.state);
        });
    }
    panic!("terminal input queue did not drain");
}

#[cfg(unix)]
#[test]
fn terminal_pane_shortcut_batch_sends_text_only_to_the_chosen_pty() -> anyhow::Result<()> {
    use std::time::{Duration, Instant};
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    app.state.settings.terminal_integrated_shell = Some("/bin/cat".to_owned());
    app.state.spawn_terminal_tab();
    let first = app.state.terminal_manager.active_id().unwrap();
    let mut split = shortcut(Key::Num5);
    if let Event::Key { modifiers, .. } = &mut split {
        modifiers.shift = true;
    }
    let mut held = split.clone();
    if let Event::Key { repeat, .. } = &mut held {
        *repeat = true;
    }
    let mut left = key_event(Key::ArrowLeft, true);
    if let Event::Key { modifiers, .. } = &mut left {
        modifiers.alt = true;
        modifiers.mac_cmd = cfg!(target_os = "macos");
        modifiers.command = modifiers.mac_cmd;
    }
    terminal_batch(
        &mut app,
        &ctx,
        vec![
            split,
            held,
            key_event(Key::Num5, false),
            Event::Text("second".into()),
            left,
            key_event(Key::ArrowLeft, false),
            Event::Text("first".into()),
        ],
    );
    let manager = &app.state.terminal_manager;
    assert_eq!(manager.len(), 2);
    assert_eq!(manager.active_id(), Some(first));
    let second = manager.panes(first).unwrap()[1];
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let a = manager.get(first).unwrap().session.plain_text();
        let b = manager.get(second).unwrap().session.plain_text();
        if a.contains("first") && b.contains("second") {
            assert!(!a.contains("second") && !b.contains("first"), "{a:?} {b:?}");
            break;
        }
        assert!(Instant::now() < deadline, "{a:?} {b:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    app.state.terminal_manager.close_all();
    Ok(())
}

#[cfg(unix)]
#[test]
fn terminal_find_batch_keeps_query_and_control_keys_out_of_a_live_pty() -> anyhow::Result<()> {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    app.state.new_untitled_tab();
    app.state.find_bar.open = true;
    let received = Arc::new(Mutex::new(Vec::new()));
    let tap = received.clone();
    let mut opts = vsr_terminal::TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", "stty raw -echo && printf READY && exec /bin/cat"]);
    opts.output_tap = Some(Arc::new(move |chunk| {
        if let Some(chunk) = chunk {
            tap.lock().unwrap().extend_from_slice(chunk);
        }
    }));
    let id = app.state.try_start_terminal(opts, None, true).unwrap();
    let wait = |ready: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !ready() {
            assert!(Instant::now() < deadline, "PTY output {:?}", received.lock().unwrap());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&|| app.state.terminal_manager.get(id).unwrap().session.plain_text().contains("READY"));
    let batch = |app: &mut VsrApp, events: Vec<Event>| terminal_batch(app, &ctx, events);
    let mut find = shortcut(Key::F);
    if let Event::Key { modifiers, .. } = &mut find {
        modifiers.mac_cmd = cfg!(target_os = "macos");
        modifiers.ctrl = !modifiers.mac_cmd;
    }
    let mut previous = key_event(Key::Enter, true);
    if let Event::Key { modifiers, .. } = &mut previous {
        modifiers.shift = true;
    }
    batch(
        &mut app,
        vec![
            find.clone(),
            Event::Text("Re".into()),
            Event::Paste("ady".into()),
            key_event(Key::Enter, true),
            key_event(Key::Enter, false),
            previous,
            Event::Copy,
            key_event(Key::C, false),
        ],
    );
    assert!(app.state.terminal_find.is_some() && crate::app::editing_text_field(&ctx));
    batch(&mut app, vec![key_event(Key::Escape, true), Event::Text("sent".into())]);
    wait(&|| received.lock().unwrap().ends_with(b"sent"));
    assert_eq!(&*received.lock().unwrap(), b"READYsent");
    assert!(app.state.terminal_find.is_none() && app.state.terminal_focused);
    assert!(app.state.find_bar.open && !app.state.editor_focused);
    assert!(!crate::app::editing_text_field(&ctx));
    let alt = "\x1b[?1049h";
    batch(&mut app, vec![Event::Text(alt.into())]);
    wait(&|| app.state.terminal_manager.get(id).unwrap().session.alternate_screen());
    batch(&mut app, vec![find.clone(), Event::Text("\x1b[?1049l".into())]);
    wait(&|| !app.state.terminal_manager.get(id).unwrap().session.alternate_screen());
    let key = if cfg!(target_os = "macos") { "cmd+f" } else { "ctrl+f" };
    app.state.keybindings.extend_from_jsonc(&format!(
        r#"[{{"key":"{key}","command":"-workbench.action.terminal.focusFind"}}]"#
    ))?;
    batch(&mut app, vec![find, Event::Text("done".into())]);
    wait(&|| received.lock().unwrap().ends_with(b"done"));
    assert_eq!(&*received.lock().unwrap(), b"READYsent\x1b[?1049h\x06\x1b[?1049l\x06done");
    app.state.terminal_manager.close_all();
    Ok(())
}

// Inspect the events left for widgets without accessing the system clipboard.
fn dispatch_frame(
    app: &mut VsrApp,
    ctx: &Context,
    modifiers: egui::Modifiers,
    events: Vec<Event>,
) -> Vec<Event> {
    let mut input = egui::RawInput { events, modifiers, ..Default::default() };
    eframe::App::raw_input_hook(app, ctx, &mut input);
    let mut remaining = Vec::new();
    let _ = ctx.run(input, |ctx| {
        app.handle_global_shortcuts(ctx);
        remaining = ctx.input(|i| i.events.clone());
    });
    remaining
}

fn shifted_command() -> egui::Modifiers {
    egui::Modifiers { ctrl: true, command: true, shift: true, ..Default::default() }
}

fn shifted_v(pressed: bool) -> Event {
    Event::Key {
        key: Key::V,
        physical_key: Some(Key::V),
        pressed,
        repeat: false,
        modifiers: shifted_command(),
    }
}

fn markdown_app(root: &Path) -> anyhow::Result<(VsrApp, Context)> {
    let (mut app, ctx) = editing_app(root)?;
    let path = root.join("notes.md");
    std::fs::write(&path, "# Notes")?;
    app.state.open_file(&path).expect("Markdown editor");
    Ok((app, ctx))
}

#[test]
fn markdown_side_chord_consumes_v_only_in_markdown_and_respects_user_rules() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = markdown_app(dir.path())?;
    let chord = |key, text: &str| {
        vec![
            shortcut(Key::K),
            key_event(Key::K, false),
            key_event(key, true),
            Event::Text(text.into()),
            key_event(key, false),
        ]
    };
    let id = app.state.active_tab.unwrap();
    run_batch(&mut app, &ctx, chord(Key::V, "v"));
    assert_eq!(app.state.markdown_side.as_ref().unwrap().tab, id);
    assert_eq!(app.state.overlay, Overlay::None);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "# Notes");
    crate::preview::side::close(&mut app.state);
    run_batch(&mut app, &ctx, chord(Key::U, "u"));
    assert!(app.state.active_tab.is_none(), "Close Saved Editors still works");
    app.state.new_untitled_tab();
    run_batch(&mut app, &ctx, chord(Key::V, "v"));
    assert!(app.state.markdown_side.is_none());
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "v");
    app.state.open_file(&dir.path().join("notes.md")).unwrap();
    app.state
        .keybindings
        .extend_from_jsonc(r#"[{"key":"ctrl+k v","command":"markdown.showPreview"}]"#)?;
    run_batch(&mut app, &ctx, chord(Key::V, "v"));
    assert_eq!(app.state.overlay, Overlay::MarkdownPreview);
    assert!(app.state.markdown_side.is_none());
    Ok(())
}

#[test]
fn markdown_side_focus_blocks_typing_paste_save_and_close_of_source() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = markdown_app(dir.path())?;
    app.state.settings.files_auto_save = vsr_config::AutoSave::OnFocusChange;
    let checkpoint = |app: &mut VsrApp| {
        let editor = crate::app::editor_area_focused(&app.state, &ctx);
        app.autosave.update(&mut app.state, true, editor, std::time::Instant::now());
    };
    app.state.active_doc_mut().unwrap().insert_text("draft ");
    checkpoint(&mut app);
    crate::actions::execute_command(&mut app.state, &ctx, "markdown.showPreviewToSide");
    let pos = egui::pos2(800., 160.);
    run_batch(&mut app, &ctx, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        run_batch(
            &mut app,
            &ctx,
            vec![Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        checkpoint(&mut app);
    }
    assert!(crate::preview::side::focused(&app.state));
    run_batch(
        &mut app,
        &ctx,
        vec![
            Event::Text("x".into()),
            Event::Paste("y".into()),
            shortcut(Key::Z),
            shortcut(Key::S),
            shortcut(Key::W),
        ],
    );
    assert!(app.state.markdown_side.is_none());
    assert!(app.state.editor_focused && app.state.has_dirty_tabs());
    assert_eq!(app.state.overlay, Overlay::None);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "draft # Notes");
    assert_eq!(std::fs::read_to_string(dir.path().join("notes.md"))?, "# Notes");
    Ok(())
}

#[test]
fn markdown_release_opens_preview_only_for_an_unpaired_native_shortcut() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = markdown_app(dir.path())?;
    let none = egui::Modifiers::NONE;
    let shifted = shifted_command();
    // V was released before the other keys. By the time the frame is
    // delivered the modifiers on RawInput can already have been cleared.
    assert!(dispatch_frame(&mut app, &ctx, none, vec![shifted_v(false)]).is_empty());
    assert_eq!(app.state.overlay, Overlay::MarkdownPreview);
    app.state.overlay = Overlay::None;
    for mods in [
        none,
        egui::Modifiers { shift: false, ..shifted },
        egui::Modifiers { alt: true, ..shifted },
        egui::Modifiers { ctrl: false, mac_cmd: true, ..shifted },
    ] {
        let mut release = shifted_v(false);
        if let Event::Key { modifiers, .. } = &mut release {
            *modifiers = mods;
        }
        assert_eq!(dispatch_frame(&mut app, &ctx, shifted, vec![release.clone()]), [release]);
    }
    let batch = vec![Event::Text("next".into()), shifted_v(false)];
    assert_eq!(dispatch_frame(&mut app, &ctx, shifted, batch.clone()), batch);
    assert_eq!(app.state.overlay, Overlay::None);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "# Notes");
    Ok(())
}

#[test]
fn markdown_release_cannot_reopen_after_paste_or_key_in_a_split_batch() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = markdown_app(dir.path())?;
    let none = egui::Modifiers::NONE;
    for event in [Event::Paste("payload".into()), shifted_v(true)] {
        let batch = vec![event, shifted_v(false)];
        assert!(dispatch_frame(&mut app, &ctx, none, batch).is_empty());
        assert_eq!(app.state.overlay, Overlay::MarkdownPreview);
        // A popup can close between the native press and its queued release.
        app.state.overlay = Overlay::None;
        assert_eq!(dispatch_frame(&mut app, &ctx, none, vec![]), [shifted_v(false)]);
        assert_eq!(app.state.overlay, Overlay::None);
    }
    let plain = egui::Modifiers { shift: false, ..shifted_command() };
    let paste = Event::Paste("ordinary Ctrl+V".into());
    assert_eq!(dispatch_frame(&mut app, &ctx, plain, vec![paste.clone()]), [paste]);
    dispatch_frame(&mut app, &ctx, none, vec![]);
    // Pressing Shift while holding V cannot convert that paste into a preview.
    dispatch_frame(&mut app, &ctx, none, vec![shifted_v(false)]);
    assert_eq!(app.state.overlay, Overlay::None);
    dispatch_frame(&mut app, &ctx, none, vec![shifted_v(false)]);
    assert_eq!(app.state.overlay, Overlay::MarkdownPreview);
    Ok(())
}

#[test]
fn markdown_release_respects_widget_focus_modal_and_document_changes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = markdown_app(dir.path())?;
    let release = |app: &mut VsrApp| {
        let overlay = app.state.overlay.clone();
        let remaining = dispatch_frame(app, &ctx, shifted_command(), vec![shifted_v(false)]);
        assert_eq!(remaining, [shifted_v(false)]);
        assert_eq!(app.state.overlay, overlay);
    };
    app.state.find_bar.open = true;
    release(&mut app);
    app.state.find_bar.open = false;
    app.state.terminal_focused = true;
    release(&mut app);
    app.state.terminal_focused = false;
    app.state.overlay = Overlay::ConfirmQuit;
    release(&mut app);
    let paste = Event::Paste("modal input".into());
    assert_eq!(dispatch_frame(&mut app, &ctx, shifted_command(), vec![paste.clone()]), [paste]);
    app.state.overlay = Overlay::None;
    release(&mut app);
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.text_edit_singleline(&mut String::new()).request_focus();
        });
    });
    assert!(crate::app::editing_text_field(&ctx));
    release(&mut app);
    ctx.memory_mut(|m| m.stop_text_input());
    let path = dir.path().join("notes.txt");
    std::fs::write(&path, "plain text")?;
    app.state.open_file(&path).expect("plain editor");
    release(&mut app);
    Ok(())
}

#[test]
fn markdown_release_never_executes_a_remap_or_interrupts_a_chord() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = markdown_app(dir.path())?;
    let shifted = shifted_command();
    dispatch_frame(&mut app, &ctx, egui::Modifiers::CTRL, vec![shortcut(Key::K)]);
    let pending = app.pending_chords.clone();
    assert!(!pending.is_empty());
    dispatch_frame(&mut app, &ctx, shifted, vec![shifted_v(false)]);
    assert_eq!(app.pending_chords, pending);
    assert_eq!(app.state.overlay, Overlay::None);
    app.pending_chords.clear();
    app.pending_chord_since = None;
    let count = app.state.tabs.len();
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"ctrl+shift+v","command":"workbench.action.files.newUntitledFile"}]"#,
    )?;
    dispatch_frame(&mut app, &ctx, shifted, vec![shifted_v(false)]);
    assert_eq!(app.state.overlay, Overlay::None);
    assert_eq!(app.state.tabs.len(), count);
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"ctrl+shift+v","command":"-workbench.action.files.newUntitledFile"},
            {"key":"ctrl+shift+v","command":"-markdown.showPreview"}]"#,
    )?;
    dispatch_frame(&mut app, &ctx, shifted, vec![shifted_v(false)]);
    assert_eq!(app.state.overlay, Overlay::None);
    Ok(())
}

#[test]
fn native_shift_cut_opens_extensions_once_and_respects_user_rules() -> anyhow::Result<()> {
    use crate::state::ActivityView;
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    let path = dir.path().join("main.rs");
    std::fs::write(&path, "fn main() {}")?;
    app.state.open_file(&path).unwrap();
    app.state.active_doc_mut().unwrap().select_all();
    let shifted = shifted_command();
    let none = egui::Modifiers::NONE;
    // On X11 the press arrives as Cut, followed by a separate unmodified release.
    assert!(dispatch_frame(&mut app, &ctx, shifted, vec![Event::Cut]).is_empty());
    dispatch_frame(&mut app, &ctx, none, vec![key_event(Key::X, false)]);
    assert_eq!(app.state.active_view, ActivityView::Extensions);
    assert!(app.state.sidebar_visible);

    app.state
        .keybindings
        .extend_from_jsonc(r#"[{"key":"ctrl+shift+x","command":"-workbench.view.extensions"}]"#)?;
    assert!(dispatch_frame(&mut app, &ctx, shifted, vec![Event::Cut]).is_empty());
    assert!(app.state.sidebar_visible);
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"ctrl+shift+x","command":"workbench.view.search","when":"editorTextFocus"}]"#,
    )?;
    let commit = Event::Ime(egui::ImeEvent::Commit("文".into()));
    assert_eq!(dispatch_frame(&mut app, &ctx, shifted, vec![commit.clone(), Event::Cut]), [commit]);
    assert_eq!(app.state.active_view, ActivityView::Extensions);
    assert!(dispatch_frame(&mut app, &ctx, none, vec![]).is_empty());
    assert_eq!(app.state.active_view, ActivityView::Search);
    Ok(())
}

#[test]
fn line_comment_chords_accept_key_and_native_copy_without_stealing_ctrl_c() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    let path = dir.path().join("sample.rs");
    let original = "\u{feff}let π = 3;\r\n// old\r\n";
    std::fs::write(&path, original)?;
    app.state.open_file(&path).unwrap();
    let doc = app.state.active_doc_mut().unwrap();
    doc.toggle_breakpoint(1);
    doc.select_all();
    let plain = egui::Modifiers { shift: false, ..shifted_command() };
    assert_eq!(dispatch_frame(&mut app, &ctx, plain, vec![Event::Copy]), [Event::Copy]);
    let prefix = |app: &mut VsrApp| {
        assert!(dispatch_frame(app, &ctx, plain, vec![shortcut(Key::K)]).is_empty());
    };
    prefix(&mut app);
    assert!(dispatch_frame(&mut app, &ctx, plain, vec![Event::Copy]).is_empty());
    assert!(!app.state.active_doc().unwrap().is_dirty());
    dispatch_frame(&mut app, &ctx, egui::Modifiers::NONE, vec![key_event(Key::C, false)]);
    let added = "// let π = 3;\r\n// // old\r\n";
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), added);
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::U)]);
    assert_eq!(app.state.active_doc().unwrap().to_save_bytes(), original.as_bytes());
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::C)]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), added);
    run_batch(&mut app, &ctx, vec![shortcut(Key::Z)]);
    assert_eq!(app.state.active_doc().unwrap().to_save_bytes(), original.as_bytes());
    // Both releases may arrive in the same OS batch after Ctrl went up.
    run_batch(
        &mut app,
        &ctx,
        vec![shortcut(Key::K), key_event(Key::K, false), Event::Copy, key_event(Key::C, false)],
    );
    let doc = app.state.active_doc().unwrap();
    assert_eq!(doc.buffer.text(), added);
    assert!(doc.breakpoints.contains(&1));
    assert_eq!(std::fs::read(&path)?, original.as_bytes());
    Ok(())
}

#[test]
fn line_comment_copy_checks_alternates_focus_and_user_rules() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    let source = app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().language = vsr_core::LanguageId::Rust;
    let plain = egui::Modifiers { shift: false, ..shifted_command() };
    let prefix = |app: &mut VsrApp| {
        dispatch_frame(app, &ctx, plain, vec![shortcut(Key::K)]);
    };
    let copy = |app: &mut VsrApp| dispatch_frame(app, &ctx, plain, vec![Event::Copy]);
    let release = |app: &mut VsrApp, key| {
        dispatch_frame(app, &ctx, egui::Modifiers::NONE, vec![key_event(key, false)])
    };
    for other in [Key::Insert, Key::Copy] {
        prefix(&mut app);
        assert!(copy(&mut app).is_empty());
        assert_eq!(release(&mut app, other), [Event::Copy, key_event(other, false)]);
        release(&mut app, Key::C);
    }
    prefix(&mut app);
    assert_eq!(
        dispatch_frame(&mut app, &ctx, egui::Modifiers::NONE, vec![Event::Copy]),
        [Event::Copy]
    );
    prefix(&mut app);
    assert!(copy(&mut app).is_empty());
    app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().language = vsr_core::LanguageId::Rust;
    release(&mut app, Key::C);
    assert!(!app.state.has_dirty_tabs());
    app.state.select_tab(source);
    prefix(&mut app);
    app.state.find_bar.open = true;
    assert_eq!(copy(&mut app), [Event::Copy]);
    app.state.find_bar.open = false;
    prefix(&mut app);
    app.state.terminal_focused = true;
    assert_eq!(copy(&mut app), [Event::Copy]);
    app.state.terminal_focused = false;
    prefix(&mut app);
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.text_edit_singleline(&mut String::new()).request_focus();
        });
    });
    assert_eq!(copy(&mut app), [Event::Copy]);
    ctx.memory_mut(|m| m.stop_text_input());
    prefix(&mut app);
    app.state.overlay = Overlay::CommandPalette;
    assert_eq!(copy(&mut app), [Event::Copy]);
    app.state.overlay = Overlay::None;
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"ctrl+k ctrl+c","command":"-editor.action.addCommentLine"}]"#,
    )?;
    prefix(&mut app);
    assert_eq!(copy(&mut app), [Event::Copy]);
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"ctrl+k ctrl+c","command":"workbench.action.toggleSidebarVisibility"}]"#,
    )?;
    let before = app.state.sidebar_visible;
    prefix(&mut app);
    assert!(copy(&mut app).is_empty());
    release(&mut app, Key::C);
    assert_ne!(app.state.sidebar_visible, before);
    assert!(!app.state.has_dirty_tabs());
    Ok(())
}

#[test]
fn line_comment_block_alias_consumes_only_its_paired_character() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    doc.language = vsr_core::LanguageId::Rust;
    doc.insert_text("body");
    let press = |mods| Event::Key {
        key: Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: mods,
    };
    let alias = egui::Modifiers::ALT | egui::Modifiers::SHIFT;
    run_batch(&mut app, &ctx, vec![press(alias), Event::Text("A".into())]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "/* body */");
    run_batch(&mut app, &ctx, vec![press(shifted_command())]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "body");
    Ok(())
}

#[test]
fn clipboard_dispatch_keeps_widget_payloads_and_markdown_context() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    let path = dir.path().join("notes.md");
    std::fs::write(&path, "# Notes")?;
    app.state.open_file(&path).unwrap();
    let shifted = shifted_command();
    let plain = egui::Modifiers { shift: false, ..shifted };
    let paste = Event::Paste("original clipboard".into());
    for event in [Event::Cut, Event::Copy, paste.clone()] {
        assert_eq!(dispatch_frame(&mut app, &ctx, plain, vec![event.clone()]), [event]);
    }
    app.state.panel_visible = true;
    app.state.active_panel_tab = crate::state::PanelTab::Terminal;
    app.state.terminal_focused = true;
    for event in [Event::Copy, paste.clone()] {
        assert_eq!(dispatch_frame(&mut app, &ctx, shifted, vec![event.clone()]), [event]);
    }
    app.state.terminal_focused = false;
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.text_edit_singleline(&mut String::new()).request_focus();
        });
    });
    assert!(crate::app::editing_text_field(&ctx));
    assert_eq!(
        dispatch_frame(&mut app, &ctx, shifted, vec![paste.clone()]),
        std::slice::from_ref(&paste)
    );
    assert_eq!(app.state.overlay, Overlay::None);
    ctx.memory_mut(|m| m.stop_text_input());
    let mac = egui::Modifiers { mac_cmd: true, ctrl: false, ..shifted };
    assert!(dispatch_frame(&mut app, &ctx, mac, vec![paste]).is_empty());
    assert_eq!(app.state.overlay, Overlay::MarkdownPreview);
    Ok(())
}

#[test]
fn mixed_clipboard_batch_keeps_modifiers_with_the_matching_key() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    app.state.new_untitled_tab();
    app.state
        .keybindings
        .extend_from_jsonc(r#"[{"key":"ctrl+shift+c","command":"workbench.view.search"}]"#)?;
    let mut release = key_event(Key::X, false);
    if let Event::Key { modifiers, .. } = &mut release {
        *modifiers = egui::Modifiers { shift: false, ..shifted_command() };
    }
    let batch = vec![Event::Cut, release.clone(), Event::Copy];
    assert_eq!(dispatch_frame(&mut app, &ctx, shifted_command(), batch), [Event::Cut]);
    assert_eq!(app.state.active_view, crate::state::ActivityView::Explorer);
    assert_eq!(dispatch_frame(&mut app, &ctx, egui::Modifiers::NONE, vec![]), [release]);
    assert_eq!(app.state.active_view, crate::state::ActivityView::Search);
    Ok(())
}

#[test]
fn batched_edits_stay_in_their_groups_and_save_only_preceding_input() -> anyhow::Result<()> {
    use std::fs;
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    let left = root.path().join("left.txt");
    let right = root.path().join("right.txt");
    fs::write(&left, "\u{feff}L\r\n")?;
    fs::write(&right, "R\n")?;
    let left_id = app.state.open_file(&left).unwrap();
    run_batch(&mut app, &ctx, vec![shortcut(Key::Num2)]);
    let right_id = app.state.open_file(&right).unwrap();
    assert_eq!(app.state.split_tabs(), Some([left_id, right_id]));
    run_batch(
        &mut app,
        &ctx,
        vec![
            shortcut(Key::End),
            shortcut(Key::Home),
            Event::Text("右 ".into()),
            shortcut(Key::Num1),
            shortcut(Key::End),
            shortcut(Key::Home),
            Event::Text("лево ".into()),
            shortcut(Key::S),
            Event::Text("!".into()),
        ],
    );
    assert_eq!(fs::read_to_string(&left)?, "\u{feff}лево L\r\n");
    assert_eq!(fs::read_to_string(&right)?, "R\n");
    assert_eq!(app.state.active_tab, Some(left_id));
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "лево !L\r\n");
    assert_eq!(app.state.tabs.iter().filter(|t| t.is_dirty()).count(), 2);
    run_batch(&mut app, &ctx, vec![shortcut(Key::Num2)]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "右 R\n");
    run_batch(
        &mut app,
        &ctx,
        vec![
            Event::Paste("xy".into()),
            key_event(Key::Backspace, true),
            shortcut(Key::K),
            key_event(Key::S, true),
            Event::Text("s".into()),
        ],
    );
    assert_eq!(fs::read_to_string(&left)?, "\u{feff}лево !L\r\n");
    assert_eq!(fs::read_to_string(&right)?, "右 xR\n");
    assert!(!app.state.has_dirty_tabs());
    Ok(())
}

#[test]
fn emmet_tab_is_opt_in_and_respects_user_keybindings() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    doc.language = vsr_core::LanguageId::Html;
    doc.insert_spaces = false;
    let tab = || key_event(Key::Tab, true);
    run_batch(&mut app, &ctx, vec![Event::Text("ul>li".into()), tab()]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "ul>li\t");
    app.state.active_doc_mut().unwrap().backspace();
    app.state.settings.extra.insert(crate::emmet::TRIGGER_ON_TAB.into(), true.into());
    run_batch(&mut app, &ctx, vec![tab()]);
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "<ul><li></li></ul>");
    assert_eq!(doc.primary_cursor().head, 8);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "ul>li");
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"tab","command":"editor.action.selectAll","when":"editorTextFocus"}]"#,
    )?;
    run_batch(&mut app, &ctx, vec![tab()]);
    let doc = app.state.active_doc().unwrap();
    assert_eq!(doc.primary_cursor().selected_text(&doc.buffer), "ul>li");
    Ok(())
}

#[test]
fn emmet_tab_yields_to_snippets_and_completions() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().language = vsr_core::LanguageId::Css;
    app.state.settings.extra.insert(crate::emmet::TRIGGER_ON_TAB.into(), true.into());
    app.state.snippets =
        vsr_config::load_snippets_from_json(r#"{"Margin":{"prefix":"m10","body":"p0$1$0"}}"#)?;
    let tab = || key_event(Key::Tab, true);
    run_batch(&mut app, &ctx, vec![Event::Text("m10".into()), tab()]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "p0");
    assert!(app.state.snippet_session.is_some());
    run_batch(&mut app, &ctx, vec![tab()]);
    assert!(app.state.snippet_session.is_none());
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "p0");
    app.state.completion_popup.items =
        vsr_lsp::LspCompletionItem::list_from_json(&serde_json::json!([{"label":"px"}]));
    app.state.completion_popup.open = true;
    run_batch(&mut app, &ctx, vec![tab()]);
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "p0px");
    assert!(doc.undo());
    run_batch(&mut app, &ctx, vec![tab()]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "padding: 0;");
    Ok(())
}

#[test]
fn emmet_unknown_input_selection_and_shift_tab_keep_normal_indentation() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    app.state.new_untitled_tab();
    app.state.settings.extra.insert(crate::emmet::TRIGGER_ON_TAB.into(), true.into());
    app.state.status_toast = None;
    let doc = app.state.active_doc_mut().unwrap();
    doc.language = vsr_core::LanguageId::Html;
    doc.insert_spaces = false;
    run_batch(&mut app, &ctx, vec![Event::Text("hello div".into()), key_event(Key::Tab, true)]);
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "hello div\t");
    doc.select_all();
    doc.insert_text("div");
    doc.select_all();
    run_batch(&mut app, &ctx, vec![key_event(Key::Tab, true)]);
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "\tdiv");
    doc.cursors = vec![vsr_editor::Cursor::collapsed(4)];
    let mut back_tab = key_event(Key::Tab, true);
    if let Event::Key { modifiers, .. } = &mut back_tab {
        modifiers.shift = true;
    }
    run_batch(&mut app, &ctx, vec![back_tab]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "div");
    assert!(app.state.status_toast.is_none());
    Ok(())
}

#[test]
fn history_shortcuts_reveal_the_restored_caret_once_after_navigation() -> anyhow::Result<()> {
    use vsr_core::Position;

    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    app.state.settings.editor_word_wrap = vsr_config::WordWrap::Off;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    doc.language = vsr_core::LanguageId::Rust;
    let prefix = "Ж🌍\t".repeat(150);
    doc.replace_all_text(&format!(
        "{}fn f() {{\r\n{prefix}x\r\n}}\r\n{}",
        "// pad\r\n".repeat(7),
        "// tail\r\n".repeat(50),
    ));
    let col = prefix.chars().count();
    doc.set_selection(Position::new(8, col), Position::new(8, col + 1));
    let before = doc.cursors.clone();
    doc.insert_text("yz");
    let after = doc.cursors.clone();
    for (key, expected) in [(Key::Z, before), (Key::Y, after)] {
        // Same viewport as Go to Line 27 followed by dismissing Peek.
        let doc = app.state.active_doc_mut().unwrap();
        doc.set_cursor_position(Position::new(26, 0));
        doc.scroll.first_visible_line = 21;
        doc.scroll.offset_x = 0.;
        doc.folded_lines.insert(7);
        run_batch(&mut app, &ctx, vec![shortcut(key)]);
        let doc = app.state.active_doc_mut().unwrap();
        assert_eq!(doc.cursors, expected);
        assert_eq!(doc.cursor_position().line, 8);
        assert!(doc.scroll.first_visible_line <= 8);
        assert!(doc.scroll.offset_x > 0.);
        assert!(!doc.folded_lines.contains(&7));

        doc.scroll.first_visible_line = 21;
        doc.scroll.offset_x = 0.;
        run_batch(&mut app, &ctx, vec![Event::PointerMoved(egui::pos2(200., 180.))]);
        let doc = app.state.active_doc().unwrap();
        assert_eq!(doc.scroll.first_visible_line, 21);
        assert_eq!(doc.scroll.offset_x, 0.);
    }
    Ok(())
}

#[test]
fn tab_drag_escape_precedes_shortcuts_and_mirror_typing_is_applied_once() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    // VsrApp opens Welcome on startup. The pointer below targets the first
    // tab, which must be the document for this single-editor drag scenario.
    if let Some(welcome) = app.state.active_tab {
        app.state.close_tab(welcome);
    }
    let id = app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().insert_text("x🌍z");
    app.state.active_doc_mut().unwrap().cursors = vec![vsr_editor::Cursor::collapsed(2)];
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"esc","command":"editor.action.selectAll","when":"editorTextFocus"}]"#,
    )?;
    let start = egui::pos2(34., 23.);
    let end = egui::pos2(55., 240.);
    let button = |pressed| Event::PointerButton {
        pos: if pressed { start } else { end },
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    for cancel in [true, false] {
        run_batch(&mut app, &ctx, vec![Event::PointerMoved(start)]);
        run_batch(&mut app, &ctx, vec![button(true)]);
        run_batch(&mut app, &ctx, vec![Event::PointerMoved(end)]);
        assert_eq!(app.state.dragged_tab_id, Some(id));
        if cancel {
            run_batch(&mut app, &ctx, vec![key_event(Key::Escape, true)]);
            assert_eq!(app.state.dragged_tab_id, None);
        }
        run_batch(&mut app, &ctx, vec![button(false)]);
        assert_eq!(app.state.split_editor, !cancel);
        assert_eq!(app.state.active_doc().unwrap().primary_cursor().range(), (2, 2));
    }
    assert_eq!(app.state.split_tabs(), Some([id, id]));
    assert!(!app.state.right_pane_active);
    assert_eq!(app.state.tabs.len(), 1);
    run_batch(&mut app, &ctx, vec![Event::Text("!".into())]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "x🌍!z");
    run_batch(&mut app, &ctx, vec![shortcut(Key::Z)]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "x🌍z");
    Ok(())
}

#[test]
fn batched_custom_binding_sees_the_text_before_it() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    app.state.new_untitled_tab();
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"f3","command":"editor.action.selectAll","when":"editorTextFocus"}]"#,
    )?;
    run_batch(
        &mut app,
        &ctx,
        vec![Event::Text("replace".into()), key_event(Key::F3, true), Event::Text("result".into())],
    );
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "result");
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"q","command":"editor.action.selectAll","when":"editorTextFocus"},{"key":"w","command":"undo","when":"terminalFocus"}]"#,
    )?;
    run_batch(
        &mut app,
        &ctx,
        vec![
            key_event(Key::Q, true),
            Event::Text("q".into()),
            key_event(Key::Q, false),
            key_event(Key::W, true),
            Event::Text("w".into()),
            key_event(Key::W, false),
        ],
    );
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "w");
    Ok(())
}

#[test]
fn batched_click_switches_focus_between_edits() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    let left = app.state.new_untitled_tab();
    run_batch(&mut app, &ctx, vec![shortcut(Key::Num2)]);
    let right = app.state.new_untitled_tab();
    let pos = egui::pos2(160., 74.);
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    run_batch(
        &mut app,
        &ctx,
        vec![
            Event::Text("right".into()),
            Event::PointerMoved(pos),
            button(true),
            button(false),
            Event::Text("left".into()),
        ],
    );
    assert_eq!(app.state.split_tabs(), Some([left, right]));
    assert_eq!(app.state.active_tab, Some(left));
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "left");
    run_batch(&mut app, &ctx, vec![shortcut(Key::Num2)]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "right");
    Ok(())
}

#[test]
fn explicit_split_opens_ctrl_p_in_the_new_group_and_preserves_the_original() -> anyhow::Result<()> {
    for (command, stacked) in
        [("workbench.action.splitEditorDown", true), ("workbench.action.splitEditorRight", false)]
    {
        let dir = tempfile::tempdir()?;
        let (mut app, ctx) = editing_app(dir.path())?;
        let root = dir.path().canonicalize()?;
        let target = root.join("sibling.txt");
        std::fs::write(&target, "original")?;
        app.state.workspace_root = Some(root);
        app.state.file_index = vec![target.clone()].into();
        let first = app.state.new_untitled_tab();
        let selection = vsr_editor::Cursor::selection(5, 1);
        let doc = app.state.active_doc_mut().unwrap();
        doc.insert_text("draft");
        doc.cursors = vec![selection];
        app.state
            .keybindings
            .extend_from_jsonc(&format!(r#"[{{"key":"f3","command":"{command}"}}]"#))?;

        run_batch(&mut app, &ctx, vec![shortcut(Key::F)]);
        // The first pass of a newly opened egui Area only measures it.
        // Send the release in the next frame before looking for text focus.
        run_batch(&mut app, &ctx, vec![key_event(Key::F, false)]);
        assert!(app.state.find_bar.open);
        assert!(crate::app::editing_text_field(&ctx));
        run_batch(&mut app, &ctx, vec![key_event(Key::F3, true)]);
        assert!(app.state.right_pane_active && app.state.editor_focused);
        assert!(!app.state.find_bar.open && !crate::app::editing_text_field(&ctx));
        assert_eq!(app.state.split_layout.stacked, stacked);
        assert_eq!(app.state.split_tabs(), Some([first, first]));
        run_batch(
            &mut app,
            &ctx,
            vec![
                shortcut(Key::P),
                Event::Text("sibling".into()),
                key_event(Key::Enter, true),
                key_event(Key::Enter, false),
                Event::Text("new ".into()),
            ],
        );
        let second = app.state.active_tab.unwrap();
        assert_ne!(first, second);
        assert_eq!(app.state.split_tabs(), Some([first, second]));
        assert_eq!(app.state.active_doc().unwrap().buffer.text(), "new original");
        assert_eq!(std::fs::read_to_string(&target)?, "original");
        run_batch(&mut app, &ctx, vec![shortcut(Key::Num1)]);
        let doc = app.state.active_doc_mut().unwrap();
        assert_eq!(doc.primary_cursor(), selection);
        assert_eq!(doc.buffer.text(), "draft");
        assert!(doc.undo());
        assert!(doc.buffer.is_empty());

        // The legacy toggle still joins and then creates a first-focused mirror.
        run_batch(&mut app, &ctx, vec![shortcut(Key::Backslash)]);
        assert!(!app.state.split_editor);
        run_batch(&mut app, &ctx, vec![shortcut(Key::Backslash)]);
        assert_eq!(app.state.split_tabs(), Some([first, first]));
        assert!(!app.state.right_pane_active && !app.state.split_layout.stacked);
    }
    Ok(())
}

#[test]
fn quick_open_does_not_take_text_typed_after_enter() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    let sibling = root.path().join("sibling.txt");
    std::fs::write(&sibling, "original")?;
    let file = app.state.open_file(&sibling).unwrap();
    let other = root.path().join("other.txt");
    std::fs::write(&other, "other")?;
    app.state.open_file(&other).unwrap();
    run_batch(
        &mut app,
        &ctx,
        vec![
            shortcut(Key::P),
            Event::Text("sibling".into()),
            key_event(Key::Enter, true),
            key_event(Key::Enter, false),
            key_event(Key::X, true),
            Event::Text("x".into()),
            shortcut(Key::S),
        ],
    );
    assert_eq!(app.state.overlay, Overlay::None);
    assert_eq!(std::fs::read_to_string(&other)?, "other");
    assert_eq!(app.state.active_tab, Some(file));
    assert_eq!(std::fs::read_to_string(&sibling)?, "xoriginal");
    Ok(())
}

#[test]
fn workspace_guard_intercepts_quit_and_native_close_after_the_settings_tab_closed(
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    let path = app.state.paths.settings_path();
    let text = r#"{"editor.tabSize":6}"#;
    app.state.open_settings_tab();
    crate::ui::settings_view::drafts::edit(&app.state, &ctx, &path, text);
    app.state.close_tab(app.state.active_tab.unwrap());
    assert!(!app.state.has_dirty_tabs());
    run_batch(&mut app, &ctx, vec![shortcut(Key::Q)]);
    assert_eq!(app.state.overlay, Overlay::ConfirmWorkspace);

    let frame = |app: &mut VsrApp, events, close| {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360., 420.))),
            events,
            ..Default::default()
        };
        if close {
            input
                .viewports
                .get_mut(&input.viewport_id)
                .unwrap()
                .events
                .push(egui::ViewportEvent::Close);
        }
        ctx.run(input, |ctx| {
            crate::ui::overlays::show(&mut app.state, ctx);
            app.input.finish(ctx, &mut app.state);
        })
    };
    let click = |app: &mut VsrApp, label: &str| {
        frame(app, vec![], false);
        let output = frame(app, vec![], false);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    let center = text.visual_bounding_rect().center();
                    assert!(shape.clip_rect.contains(center));
                    Some(center)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(app, vec![Event::PointerMoved(pos), button(true)], false);
        frame(app, vec![button(false)], false)
    };
    click(&mut app, "Cancel");
    assert_eq!(app.state.overlay, Overlay::None);
    assert!(!path.exists() && !app.state.should_quit);
    let blocked = frame(&mut app, vec![], true);
    assert!(blocked.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::CancelClose));
    assert_eq!(app.state.overlay, Overlay::ConfirmWorkspace);
    let saved = click(&mut app, "Save Changes");
    assert!(saved.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::Close));
    assert_eq!(std::fs::read_to_string(path)?, text);
    assert!(!app.state.should_quit);
    Ok(())
}

#[test]
fn quit_on_a_clean_tab_cannot_discard_following_input() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    app.state.new_untitled_tab();
    app.state.hot_exit_enabled = false;
    run_batch(
        &mut app,
        &ctx,
        vec![shortcut(Key::Q), key_event(Key::X, true), Event::Text("x".into())],
    );
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "x");
    let mut input = egui::RawInput::default();
    input.viewports.get_mut(&input.viewport_id).unwrap().events.push(egui::ViewportEvent::Close);
    let output = ctx.run(input, |ctx| app.input.finish(ctx, &mut app.state));
    let viewport = &output.viewport_output[&egui::ViewportId::ROOT];
    assert!(viewport.commands.contains(&egui::ViewportCommand::CancelClose));
    assert!(matches!(app.state.overlay, Overlay::ConfirmQuit));
    assert!(!app.state.should_quit);
    Ok(())
}

fn overlay_frame(ctx: &Context) -> impl Fn(&mut VsrApp, Vec<Event>, bool) -> egui::FullOutput + '_ {
    move |app, events, close| {
        let mut input = egui::RawInput { events, ..Default::default() };
        if close {
            input
                .viewports
                .get_mut(&input.viewport_id)
                .unwrap()
                .events
                .push(egui::ViewportEvent::Close);
        }
        eframe::App::raw_input_hook(app, ctx, &mut input);
        ctx.run(input, |ctx| {
            app.handle_global_shortcuts(ctx);
            crate::ui::overlays::show(&mut app.state, ctx);
            app.input.finish(ctx, &mut app.state);
        })
    }
}

#[test]
fn notebook_draft_survives_native_close_after_batched_input() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    let path = root.path().join("draft.ipynb");
    let source = r#"{"nbformat":4,"cells":[{"cell_type":"code","source":"","outputs":[]}]}"#;
    std::fs::write(&path, source)?;
    app.state.open_file(&path).unwrap();
    app.state.hot_exit_enabled = false;
    app.state.overlay = Overlay::Notebook;
    let frame = overlay_frame(&ctx);
    frame(&mut app, vec![], false);
    frame(&mut app, vec![], false);
    let first =
        frame(&mut app, vec![Event::Paste("pending".into()), Event::Text("tail".into())], true);
    assert!(first.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::CancelClose));
    let drained = frame(&mut app, vec![], false);
    assert!(!drained.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::Close));
    let prompt = frame(&mut app, vec![], false);
    assert!(prompt.shapes.iter().any(
        |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Discard and Quit")
    ));
    frame(&mut app, vec![key_event(Key::Escape, true)], false);
    frame(&mut app, vec![key_event(Key::Escape, false)], false);
    assert_eq!(app.state.overlay, Overlay::Notebook);
    assert!(!app.state.has_dirty_tabs());
    // Hot exit cannot checkpoint an unapplied cell either.
    app.state.hot_exit_enabled = true;
    let direct = frame(&mut app, vec![], true);
    assert!(direct.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::CancelClose));
    frame(&mut app, vec![key_event(Key::Escape, true)], false);
    frame(&mut app, vec![key_event(Key::Escape, false)], false);
    frame(
        &mut app,
        vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::SHIFT,
        }],
        false,
    );
    assert!(app.state.active_doc().unwrap().buffer.text().contains("pendingtail"));
    assert_eq!(std::fs::read_to_string(path)?, source);
    Ok(())
}

#[test]
fn merge_draft_survives_quit_shortcut_and_native_close_waits_for_batched_input(
) -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    app.state.new_untitled_tab();
    let source = "<<<<<<< HEAD\ncurrent\n=======\nincoming\n>>>>>>> topic\n";
    app.state.active_doc_mut().unwrap().buffer = vsr_editor::TextBuffer::from_text(source);
    app.state.overlay = Overlay::MergeEditor;
    let frame = overlay_frame(&ctx);
    frame(&mut app, vec![], false);
    frame(&mut app, vec![], false);
    ctx.memory_mut(|m| m.request_focus(egui::Id::new("merge-editor").with("result")));
    let direct = frame(&mut app, vec![Event::Text("work".into())], true);
    assert!(direct.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::CancelClose));
    assert!(!app.state.has_dirty_tabs());
    let escape = key_event(Key::Escape, true);
    frame(&mut app, vec![escape], false);
    let shortcut = frame(&mut app, vec![shortcut(Key::Q)], false);
    assert!(!shortcut.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::Close));
    assert_eq!(app.state.overlay, Overlay::MergeEditor);
    ctx.memory_mut(|m| m.request_focus(egui::Id::new("merge-editor").with("result")));
    let first = frame(
        &mut app,
        vec![
            Event::Text(" unsaved".into()),
            key_event(Key::Enter, true),
            Event::Text("tail".into()),
        ],
        true,
    );
    assert!(first.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::CancelClose));
    let drained = frame(&mut app, vec![], false);
    assert!(!drained.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::Close));
    let prompt = frame(&mut app, vec![], false);
    assert!(prompt.shapes.iter().any(
        |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Discard Drafts and Quit")
    ));
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), source);
    assert!(!app.state.should_quit);
    Ok(())
}

#[test]
fn batched_close_waits_for_edits_and_prompts_when_hot_exit_is_disabled() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(root.path())?;
    app.state.new_untitled_tab();
    app.state.hot_exit_enabled = false;
    let mut input = egui::RawInput {
        events: vec![Event::Text("old".into()), shortcut(Key::A), Event::Text("draft".into())],
        ..Default::default()
    };
    input.viewports.get_mut(&input.viewport_id).unwrap().events.push(egui::ViewportEvent::Close);
    let frame = |app: &mut VsrApp, mut input: egui::RawInput| {
        eframe::App::raw_input_hook(app, &ctx, &mut input);
        ctx.run(input, |ctx| {
            app.handle_global_shortcuts(ctx);
            egui::CentralPanel::default().show(ctx, |ui| editor_area::show(&mut app.state, ui));
            app.input.finish(ctx, &mut app.state);
        })
    };
    let first = frame(&mut app, input);
    let viewport = &first.viewport_output[&egui::ViewportId::ROOT];
    assert!(viewport.commands.contains(&egui::ViewportCommand::CancelClose));
    assert!(viewport.repaint_delay.is_zero());
    assert!(matches!(app.state.overlay, Overlay::None));
    // Newly arriving text follows the previously queued select-all and edit.
    frame(&mut app, egui::RawInput { events: vec![Event::Text("!".into())], ..Default::default() });
    assert!(matches!(app.state.overlay, Overlay::None));
    frame(&mut app, egui::RawInput::default());
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "draft!");
    assert!(matches!(app.state.overlay, Overlay::ConfirmQuit));
    assert!(!app.state.should_quit);
    Ok(())
}

#[test]
fn native_confirmation_without_overlay_keeps_global_shortcuts_out() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    let count = app.state.tabs.len();
    let modal = |ctx: &egui::Context| {
        egui::Modal::new(egui::Id::new("sidebar-confirm")).show(ctx, |ui| {
            ui.label("Review workspace changes");
        });
    };
    let _ = ctx.run(Default::default(), modal);
    let input =
        egui::RawInput { events: vec![shortcut(Key::P), shortcut(Key::N)], ..Default::default() };
    let _ = ctx.run(input, |ctx| {
        app.handle_global_shortcuts(ctx);
        modal(ctx);
    });
    assert_eq!(app.state.tabs.len(), count);
    assert_eq!(app.state.overlay, Overlay::None);
    Ok(())
}

#[test]
fn modal_shortcuts_preserve_pending_closes_and_file_dialogs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    let first = app.state.new_untitled_tab();
    let second = app.state.new_untitled_tab();
    let count = app.state.tabs.len();
    let path = dir.path().join("entry");
    for overlay in [
        Overlay::ConfirmQuit,
        Overlay::ExtensionTrust,
        Overlay::ExtensionQuickPick,
        Overlay::ConfirmCloseTab { tab_id: second, remaining: vec![first], bulk: true },
        Overlay::ConfirmDelete { path: path.clone(), is_dir: false },
        Overlay::CreateEntry { parent_dir: dir.path().to_owned(), is_dir: true },
        Overlay::RenameEntry { path: path.clone() },
        Overlay::RenameWorkspaceFolder { path },
    ] {
        app.state.overlay = overlay.clone();
        let input = egui::RawInput {
            events: [Key::P, Key::N, Key::W, Key::Q].into_iter().map(shortcut).collect(),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.handle_global_shortcuts(ctx));
        assert_eq!(app.state.overlay, overlay);
        assert_eq!(app.state.tabs.len(), count);
        assert_eq!(app.state.active_tab, Some(second));
        assert!(!app.state.should_quit);
    }
    Ok(())
}

#[test]
fn opening_modal_stops_same_batch_and_escape_restores_shortcuts() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    let tab_id = app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().insert_text("draft");
    let count = app.state.tabs.len();
    let input = egui::RawInput {
        events: vec![shortcut(Key::W), shortcut(Key::P), shortcut(Key::N)],
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| app.handle_global_shortcuts(ctx));
    assert_eq!(
        app.state.overlay,
        Overlay::ConfirmCloseTab { tab_id, remaining: vec![], bulk: false }
    );
    assert_eq!(app.state.tabs.len(), count);
    run_batch(&mut app, &ctx, vec![key_event(Key::Escape, true), shortcut(Key::N)]);
    assert_eq!(app.state.overlay, Overlay::None);
    assert_eq!(app.state.tabs.len(), count + 1);
    Ok(())
}

#[test]
fn command_amend_requires_confirmation_and_rechecks_selection() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(dir.path())?;
    let root = dir.path().to_owned();
    app.state.git.current.root = Some(root.clone());
    app.state.git.current.amend = true;
    for message in [None, Some("updated message".to_owned())] {
        app.state.git.current.commit_message = message.clone().unwrap_or_default();
        crate::actions::execute_command(&mut app.state, &ctx, "git.commit");
        let pending = Overlay::ConfirmAmend { root: root.clone(), message };
        assert_eq!(app.state.overlay, pending);
        let _ = ctx.run(Default::default(), |ctx| crate::ui::overlays::show(&mut app.state, ctx));
        assert_eq!(app.state.overlay, pending);
        run_batch(&mut app, &ctx, vec![shortcut(Key::P)]);
        assert_eq!(app.state.overlay, pending);
        run_batch(
            &mut app,
            &ctx,
            vec![key_event(Key::Escape, true), key_event(Key::Escape, false)],
        );
        assert_eq!(app.state.overlay, Overlay::None);
        assert!(app.state.git.current.amend);
    }
    crate::actions::execute_command(&mut app.state, &ctx, "git.commit");
    app.state.git.current.root = Some(root.join("other"));
    let _ = ctx.run(Default::default(), |ctx| crate::ui::overlays::show(&mut app.state, ctx));
    assert_eq!(app.state.overlay, Overlay::None);
    assert_eq!(app.state.git.current.commit_message, "updated message");
    Ok(())
}
