use super::*;
use crate::actions::execute_command;
use egui::{Event, Modifiers, PointerButton, Pos2};
use std::time::{Duration, Instant};
use vsr_terminal::TerminalSpawnOptions;

const NEXT: &str = "workbench.action.terminal.focusNext";
const PREVIOUS: &str = "workbench.action.terminal.focusPrevious";
const RENAME: &str = "workbench.action.terminal.rename";

fn app(dir: &tempfile::TempDir) -> (VsrAppState, Context) {
    let base = dir.path();
    let paths = vsr_core::AppPaths::from_root_dirs(
        base.join("config"),
        base.join("data"),
        base.join("cache"),
    );
    let state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    ctx.style_mut(|style| style.animation_time = 0.);
    (state, ctx)
}

fn stopped(state: &mut VsrAppState, name: Option<&str>) -> TerminalId {
    #[cfg(unix)]
    let opts = TerminalSpawnOptions::default().with_shell("/bin/sh").with_args(["-c", "exit 0"]);
    #[cfg(windows)]
    let opts = TerminalSpawnOptions::default()
        .with_shell(
            std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                .join("System32/cmd.exe")
                .to_string_lossy(),
        )
        .with_args(["/d", "/q", "/c", "exit", "0"]);
    let id = state.try_start_terminal(opts, name.map(str::to_owned), true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while state.terminal_manager.get(id).unwrap().session.exit_status().is_none() {
        assert!(Instant::now() < deadline, "terminal fixture did not exit");
        std::thread::sleep(Duration::from_millis(15));
    }
    id
}

fn frame(
    state: &mut VsrAppState,
    ctx: &Context,
    width: f32,
    events: Vec<Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 420.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| crate::ui::panel::show(state, ui));
        crate::ui::overlays::show(state, ctx);
    })
}

fn key(key: Key) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
}

#[test]
fn terminal_find_follows_only_the_opened_tab_and_releases_focus() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, ctx) = app(&dir);
    let find = "workbench.action.terminal.focusFind";
    assert_eq!(vsr_core::find_command(find).unwrap().category, Some("Terminal"));
    state.hide_panel();
    execute_command(&mut state, &ctx, find);
    assert!(!state.panel_visible && state.terminal_manager.is_empty());
    let first = stopped(&mut state, None);
    let second = stopped(&mut state, None);
    frame(&mut state, &ctx, 650., vec![]);
    let size = state.terminal_last_size;
    state.hide_panel();
    execute_command(&mut state, &ctx, find);
    frame(&mut state, &ctx, 650., vec![Event::Text("secret".into())]);
    assert!(state.panel_visible && crate::app::editing_text_field(&ctx));
    assert_eq!(state.terminal_last_size, size);
    assert_eq!(state.terminal_find.as_ref().unwrap().terminal, second);
    execute_command(&mut state, &ctx, NEXT);
    frame(&mut state, &ctx, 650., vec![key(Key::Enter)]);
    assert_eq!(state.terminal_manager.active_id(), Some(first));
    assert!(state.terminal_find.is_none() && !crate::app::editing_text_field(&ctx));
    execute_command(&mut state, &ctx, find);
    frame(&mut state, &ctx, 240., vec![Event::Paste("界".repeat(10_000))]);
    let output = frame(&mut state, &ctx, 240., vec![]);
    assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
        if t.galley.text() == "界".repeat(256))));
    state.terminal_manager.close(first);
    frame(&mut state, &ctx, 240., vec![Event::Text("pending".into())]);
    assert!(state.terminal_find.is_none() && !crate::app::editing_text_field(&ctx));
    execute_command(&mut state, &ctx, find);
    frame(&mut state, &ctx, 240., vec![]);
    state.hide_panel();
    assert!(state.terminal_find.is_none());
    state.terminal_manager.close_all();
}

fn click(state: &mut VsrAppState, ctx: &Context, width: f32, target: &str, button: PointerButton) {
    let _ = frame(state, ctx, width, vec![]);
    let output = frame(state, ctx, width, vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == target => {
                let pos = t.visual_bounding_rect().center();
                assert!(s.clip_rect.contains(pos), "{target} is clipped");
                Some(pos)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {target}"));
    let _ = frame(state, ctx, width, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        let _ = frame(
            state,
            ctx,
            width,
            vec![Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }],
        );
    }
}

#[test]
fn terminal_navigation_wraps_reveals_and_never_creates_a_shell() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, ctx) = app(&dir);
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("pending");
    state.hide_panel();
    for command in [NEXT, PREVIOUS, RENAME] {
        let entry = vsr_core::find_command(command).expect("palette command");
        assert_eq!(entry.category, Some("Terminal"));
        assert!(entry.keybinding_hint.is_none());
        assert!(!state.keybindings.rules().iter().any(|rule| rule.command.as_str() == command));
        execute_command(&mut state, &ctx, command);
        assert!(state.terminal_manager.is_empty() && !state.panel_visible);
        assert_eq!(state.overlay, Overlay::None);
    }
    let first = stopped(&mut state, None);
    execute_command(&mut state, &ctx, PREVIOUS);
    assert_eq!(state.terminal_manager.active_id(), Some(first));
    let second = stopped(&mut state, Some("Terminal task"));
    state.hide_panel();
    state.active_panel_tab = PanelTab::DebugConsole;
    state.terminal_selection =
        Some(crate::state::TerminalSelection { anchor: (0, 0), head: (0, 1) });
    state.terminal_selecting = true;
    for (command, expected) in [(NEXT, first), (PREVIOUS, second), (PREVIOUS, first)] {
        execute_command(&mut state, &ctx, command);
        assert_eq!(state.terminal_manager.active_id(), Some(expected));
        assert_eq!(state.terminal_manager.len(), 2);
        assert_eq!(state.active_panel_tab, PanelTab::Terminal);
        assert!(state.panel_visible && state.terminal_focused && !state.editor_focused);
        assert!(!state.terminal_selecting && state.terminal_selection.is_none());
    }
    assert_eq!(state.active_doc().unwrap().buffer.text(), "pending");
    assert_eq!(state.terminal_manager.get(second).unwrap().display_title(), "Terminal task");
    let shell = state.terminal_manager.get(first).unwrap().display_title().to_owned();
    assert!(state.terminal_manager.rename(first, "Terminal 1"));
    assert_eq!(state.terminal_manager.get(first).unwrap().display_title(), "Terminal 1");
    assert!(state.terminal_manager.reset_title(first));
    assert_eq!(state.terminal_manager.get(first).unwrap().display_title(), shell);
    assert!(state.terminal_manager.rename(second, "Task: a\u{202e}b"));
    let task = state.terminal_manager.get(second).unwrap();
    assert_eq!(super::super::name(task), "Task: a\\u{202e}b");
    assert_eq!(task.title, "Task: a\u{202e}b");
    state.terminal_manager.close_all();
}

#[test]
fn terminal_navigation_rename_from_palette_reset_cancel_and_closed_target() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, ctx) = app(&dir);
    let id = stopped(&mut state, Some("Task: build"));
    execute_command(&mut state, &ctx, "workbench.action.showCommands");
    frame(&mut state, &ctx, 800., vec![]);
    state.overlay_query = format!(">{RENAME}");
    frame(&mut state, &ctx, 800., vec![key(Key::Enter)]);
    assert_eq!(state.overlay, Overlay::RenameTerminal(id));
    frame(&mut state, &ctx, 300., vec![]);
    frame(&mut state, &ctx, 300., vec![Event::Paste("Terminal 倉庫".into())]);
    assert_eq!(state.overlay_query, "Terminal 倉庫");
    frame(&mut state, &ctx, 300., vec![key(Key::Enter)]);
    assert_eq!(state.overlay, Overlay::None);
    assert!(state.terminal_focused && !crate::app::editing_text_field(&ctx));
    assert_eq!(state.terminal_manager.get(id).unwrap().display_title(), "Terminal 倉庫");
    execute_command(&mut state, &ctx, RENAME);
    click(&mut state, &ctx, 300., "Reset Name", PointerButton::Primary);
    assert_eq!(state.terminal_manager.get(id).unwrap().display_title(), "Task: build");
    execute_command(&mut state, &ctx, RENAME);
    frame(&mut state, &ctx, 300., vec![]);
    frame(&mut state, &ctx, 300., vec![Event::Text("bad\u{202e}".into())]);
    execute_command(&mut state, &ctx, RENAME);
    assert_eq!(state.overlay_query, "bad\u{202e}");
    frame(&mut state, &ctx, 300., vec![key(Key::Enter)]);
    assert_eq!(state.overlay, Overlay::RenameTerminal(id));
    frame(&mut state, &ctx, 300., vec![key(Key::Escape)]);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.terminal_manager.get(id).unwrap().title, "Task: build");
    let other = stopped(&mut state, Some("Other"));
    click(&mut state, &ctx, 800., "Task: build", PointerButton::Secondary);
    click(&mut state, &ctx, 800., "Rename Terminal…", PointerButton::Primary);
    assert_eq!(state.overlay, Overlay::RenameTerminal(id));
    assert_eq!(state.terminal_manager.active_id(), Some(other));
    assert!(state.terminal_manager.close(id));
    frame(&mut state, &ctx, 800., vec![key(Key::Enter)]);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.terminal_manager.get(other).unwrap().title, "Other");
    state.terminal_manager.close_all();
}

#[test]
fn terminal_navigation_rejects_invisible_or_oversized_names() {
    assert!(valid("Terminal α · 代码"));
    for bad in ["", "  ", "\u{200b}", "bad\u{202e}name", "a\nb", "\u{061c}", &"a".repeat(65)] {
        assert!(!valid(bad));
    }
}

#[cfg(unix)]
#[test]
fn terminal_navigation_rename_keeps_input_and_enter_out_of_the_live_pty() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, ctx) = app(&dir);
    let opts = TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", r#"read -r line && printf 'received:[%s]\n' "$line""#]);
    let id = state.try_start_terminal(opts, Some("Listening".into()), true).unwrap();
    execute_command(&mut state, &ctx, RENAME);
    frame(&mut state, &ctx, 800., vec![]);
    frame(&mut state, &ctx, 800., vec![Event::Paste("private draft".into())]);
    frame(&mut state, &ctx, 800., vec![key(Key::Enter)]);
    let tab = state.terminal_manager.get(id).unwrap();
    assert_eq!(tab.title, "private draft");
    tab.session.write_bytes(b"probe\r").unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let output = tab.session.plain_text();
        assert!(!output.contains("private draft"), "{output}");
        if output.contains("received:[probe]") {
            break;
        }
        assert!(Instant::now() < deadline, "{output}");
        std::thread::sleep(Duration::from_millis(15));
    }
    state.terminal_manager.close_all();
}
