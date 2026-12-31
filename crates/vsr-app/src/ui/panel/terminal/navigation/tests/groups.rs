use super::*;

fn palette(state: &mut VsrAppState, ctx: &Context, command: &str) {
    execute_command(state, ctx, "workbench.action.showCommands");
    frame(state, ctx, 800., vec![]);
    state.overlay_query = format!(">{command}");
    frame(state, ctx, 800., vec![key(Key::Enter)]);
}

#[test]
fn terminal_pane_commands_wrap_inside_the_group_and_unsplit_without_closing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, ctx) = app(&dir);
    state.hide_panel();
    for command in [
        terminal::SPLIT,
        terminal::UNSPLIT,
        terminal::KILL,
        terminal::SWITCH,
        terminal::NEXT_PANE,
        terminal::PREVIOUS_PANE,
    ] {
        assert_eq!(vsr_core::find_command(command).unwrap().category, Some("Terminal"));
        execute_command(&mut state, &ctx, command);
        assert!(state.terminal_manager.is_empty() && !state.panel_visible);
        assert_eq!(state.overlay, Overlay::None);
    }
    let a = stopped(&mut state, Some("build"));
    let b = stopped(&mut state, Some("other group"));
    let c = stopped(&mut state, Some("test"));
    let d = stopped(&mut state, Some("other group"));
    let e = stopped(&mut state, Some("logs"));
    let manager = &mut state.terminal_manager;
    assert!(manager.split(a, c) && manager.split(b, d) && manager.split(a, e));
    assert!(!manager.split(a, a) && !manager.split(a, d));
    assert_eq!(manager.panes(a), Some([a, e, c].as_slice()));
    assert_eq!(manager.panes(b), Some([b, d].as_slice()));
    state.hide_panel();
    state.active_panel_tab = PanelTab::DebugConsole;
    state.debug_console_focused = true;
    for (command, expected) in [
        (terminal::NEXT_PANE, c),
        (terminal::NEXT_PANE, a),
        (terminal::PREVIOUS_PANE, c),
        (terminal::PREVIOUS_PANE, e),
    ] {
        execute_command(&mut state, &ctx, command);
        assert_eq!(state.terminal_manager.active_id(), Some(expected));
        assert_eq!(state.active_panel_tab, PanelTab::Terminal);
        assert!(state.panel_visible && state.terminal_focused && !state.debug_console_focused);
    }
    palette(&mut state, &ctx, terminal::UNSPLIT);
    assert_eq!(state.terminal_manager.len(), 5);
    assert_eq!(state.terminal_manager.panes(a), Some([a, c].as_slice()));
    assert_eq!(state.terminal_manager.panes(e), None);
    execute_command(&mut state, &ctx, terminal::NEXT_PANE);
    assert_eq!(state.terminal_manager.active_id(), Some(e));
    assert!(state.terminal_manager.switch(a));
    assert!(state.terminal_manager.close(a));
    assert_eq!(state.terminal_manager.active_id(), Some(c));
    assert_eq!(state.terminal_manager.panes(c), None);
    assert_eq!(state.terminal_manager.panes(b), Some([b, d].as_slice()));
    state.terminal_manager.close_all();
    assert_eq!(state.terminal_manager.panes(b), None);
}

#[test]
fn terminal_switch_picker_uses_literal_names_numbers_and_stable_rows() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, ctx) = app(&dir);
    let longer = stopped(&mut state, Some(">Сборка тестов"));
    let first = stopped(&mut state, Some(">Сборка"));
    let other = stopped(&mut state, Some(">Сборка"));
    state.hide_panel();
    palette(&mut state, &ctx, terminal::SWITCH);
    assert!(matches!(state.overlay, Overlay::SwitchTerminal(_)));
    frame(&mut state, &ctx, 340., vec![]);
    assert_eq!(state.overlay_selected_idx, 2);
    frame(&mut state, &ctx, 340., vec![Event::Text(">сборка".into())]);
    frame(&mut state, &ctx, 340., vec![key(Key::Enter)]);
    assert_eq!(state.overlay, Overlay::None);
    assert!(state.panel_visible && state.terminal_focused && !crate::app::editing_text_field(&ctx));
    assert_eq!(state.terminal_manager.active_id(), Some(first));
    execute_command(&mut state, &ctx, terminal::SWITCH);
    frame(&mut state, &ctx, 340., vec![]);
    frame(&mut state, &ctx, 340., vec![Event::Text(format!("#{}", other.as_u64()))]);
    frame(&mut state, &ctx, 340., vec![key(Key::Enter)]);
    assert_eq!(state.terminal_manager.active_id(), Some(other));
    execute_command(&mut state, &ctx, terminal::SWITCH);
    frame(&mut state, &ctx, 550., vec![]);
    frame(&mut state, &ctx, 550., vec![key(Key::ArrowUp)]);
    assert_eq!(state.overlay_selected_idx, 1);
    assert!(state.terminal_manager.close(longer));
    frame(&mut state, &ctx, 550., vec![key(Key::Enter)]);
    assert!(matches!(state.overlay, Overlay::SwitchTerminal(_)));
    assert_eq!(state.terminal_manager.active_id(), Some(other));
    frame(&mut state, &ctx, 550., vec![key(Key::Escape)]);
    assert_eq!(state.overlay, Overlay::None);
    state.terminal_manager.close_all();
}

#[test]
fn terminal_kill_requires_review_of_unchanged_id_title_and_selection() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, ctx) = app(&dir);
    let a = stopped(&mut state, Some("same"));
    let b = stopped(&mut state, Some("same"));
    palette(&mut state, &ctx, terminal::KILL);
    assert!(matches!(state.overlay, Overlay::ConfirmKillTerminal { id, .. } if id == b));
    frame(&mut state, &ctx, 340., vec![]);
    frame(&mut state, &ctx, 340., vec![key(Key::Escape)]);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.terminal_manager.len(), 2);

    execute_command(&mut state, &ctx, terminal::KILL);
    frame(&mut state, &ctx, 340., vec![]);
    assert!(state.terminal_manager.switch(a));
    frame(&mut state, &ctx, 340., vec![key(Key::Enter)]);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.terminal_manager.len(), 2);
    execute_command(&mut state, &ctx, terminal::KILL);
    assert!(state.terminal_manager.rename(a, "another title"));
    frame(&mut state, &ctx, 340., vec![key(Key::Enter)]);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.terminal_manager.len(), 2);

    // A row's close button can target a background tab without selecting it.
    kill(&mut state, b);
    click(&mut state, &ctx, 340., "Close Terminal", PointerButton::Primary);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.terminal_manager.active_id(), Some(a));
    assert!(state.terminal_manager.get(b).is_none());
    execute_command(&mut state, &ctx, terminal::KILL);
    state.terminal_manager.close_all();
    let replacement = stopped(&mut state, Some("another title"));
    frame(&mut state, &ctx, 340., vec![key(Key::Enter)]);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.terminal_manager.active_id(), Some(replacement));
    assert_ne!(replacement, a);
    state.terminal_manager.close_all();
}

#[cfg(target_os = "linux")]
#[test]
fn terminal_kill_reviews_a_running_process_even_after_pty_eof() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, ctx) = app(&dir);
    // The child stays attached to the session but closes all PTY descriptors.
    // Shutdown of the fixture must still terminate the single sleep process.
    let opts = TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", "exec sleep 30 </dev/null >/dev/null 2>&1"]);
    let id = state.try_start_terminal(opts, Some("worker".into()), true).unwrap();
    let child = &state.terminal_manager.get(id).unwrap().session;
    let deadline = Instant::now() + Duration::from_secs(8);
    while child.snapshot().alive {
        assert!(Instant::now() < deadline, "terminal reader did not receive EOF");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(child.exit_status().is_none());
    assert!(child.is_alive());
    execute_command(&mut state, &ctx, terminal::KILL);
    frame(&mut state, &ctx, 540., vec![]);
    let out = frame(&mut state, &ctx, 540., vec![]);
    assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
        if t.galley.text() == "Kill Terminal")));
    frame(&mut state, &ctx, 540., vec![key(Key::Escape)]);
    assert!(state.terminal_manager.get(id).unwrap().session.is_alive());
    state.terminal_manager.close_all();
}

#[test]
fn terminal_kill_live_pane_never_retargets_queued_text_to_the_survivor() {
    let dir = tempfile::tempdir().unwrap();
    let (mut state, ctx) = app(&dir);
    #[cfg(unix)]
    let options = TerminalSpawnOptions::default()
        .with_shell("/bin/sh")
        .with_args(["-c", r#"read -r line && printf 'received:[%s]\n' "$line""#]);
    #[cfg(windows)]
    let options = TerminalSpawnOptions::default()
        .with_shell(
            std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                .join("System32/cmd.exe")
                .to_string_lossy(),
        )
        .with_cwd(dir.path())
        .with_args(["/d", "/q", "/v:on", "/c", "set /p line= & echo received:[!line!]"]);
    let first = state.try_start_terminal(options.clone(), Some("peer".into()), true).unwrap();
    let second = state.try_start_terminal(options, Some("session\u{202e}".into()), true).unwrap();
    assert!(state.terminal_manager.split(first, second));
    execute_command(&mut state, &ctx, terminal::KILL);
    frame(&mut state, &ctx, 540., vec![]);
    let out = frame(&mut state, &ctx, 540., vec![]);
    assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
        if t.galley.text() == r"session\u{202e}")));
    click(&mut state, &ctx, 540., "Cancel", PointerButton::Primary);
    assert_eq!(state.overlay, Overlay::None);
    assert!(state.terminal_manager.get(second).unwrap().session.is_alive());
    execute_command(&mut state, &ctx, terminal::KILL);
    click(&mut state, &ctx, 540., "Kill Terminal", PointerButton::Primary);
    assert_eq!(state.overlay, Overlay::None);
    assert!(!state.terminal_focused);
    assert_eq!(state.terminal_manager.active_id(), Some(first));
    assert_eq!(state.terminal_manager.panes(first), None);
    assert!(state.terminal_manager.get(second).is_none());
    frame(&mut state, &ctx, 540., vec![]);
    frame(&mut state, &ctx, 540., vec![Event::Text("pending".into()), key(Key::Enter)]);
    let peer = &state.terminal_manager.get(first).unwrap().session;
    peer.write_bytes(b"probe\r").unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let output = peer.plain_text();
        assert!(!output.contains("pending"), "{output:?}");
        if output.contains("received:[probe]") {
            break;
        }
        assert!(Instant::now() < deadline, "{output:?}");
        std::thread::sleep(Duration::from_millis(15));
    }
    state.terminal_manager.close_all();
}
