//! Use a real blocked child as a barrier. No timing assumptions about
//! which compiler finishes first or how fast the host starts a PTY.
use super::*;
use crate::state::Overlay;

mod nested;

fn gate(name: &str) -> Value {
    #[cfg(unix)]
    let (program, args) = ("/bin/sh", json!(["-c", "read gate"]));
    #[cfg(windows)]
    let (program, args) = ("cmd.exe", json!(["/d", "/q", "/c", "set /p gate= & exit /b 0"]));
    json!({"label":name,"type":"process","command":program,"args":args})
}

impl Fixture {
    fn parallel(&mut self, peer: Value) -> Result<TerminalId, String> {
        let mut last = marker("last", 0);
        last["group"] = json!("build");
        last["dependsOn"] = json!(["gate", peer["label"]]);
        last["dependsOrder"] = json!("parallel");
        fs::write(
            self.root.join(".vscode/tasks.json"),
            json!({"version":"2.0.0","tasks":[gate("gate"),peer,last]}).to_string(),
        )
        .unwrap();
        let workspace = Arc::new(Workspace::snapshot(&self.state).unwrap());
        let mut picker = Picker::load(&workspace, Group::Build, || false)?;
        assert!(picker.approved().is_none());
        picker.trusted = true;
        let plan = picker.approved().unwrap();
        assert_eq!(plan.parallel, 2);
        let checked = self.state.runtime.block_on(picker::checked(plan, 0))?;
        runner::start(&mut self.state, workspace, checked)?;
        Ok(self.state.terminal_manager.active_id().unwrap())
    }

    fn wait_peer(&mut self, first: TerminalId, done: bool) -> TerminalId {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let _ = self.ctx.run(Default::default(), |ctx| poll(&mut self.state, ctx));
            assert!(self.state.task_runner.busy(), "Plan finished before the gate opened");
            let tabs = self.state.terminal_manager.tabs();
            if let Some(tab) = tabs
                .iter()
                .skip_while(|t| t.id != first)
                .find(|t| t.title.starts_with("Parallel 2/"))
            {
                if !done || tab.session.exit_status().is_some_and(|s| s.success()) {
                    return tab.id;
                }
            }
            assert!(Instant::now() < deadline, "Peer did not run alongside the gate");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn quit_dialog_still_stops_parallel_siblings_on_failure_or_terminal_close() {
    for close in [false, true] {
        let mut f = Fixture::new();
        let user = f.unrelated_terminal();
        let first = f.parallel(if close { gate("peer") } else { marker("failed", 7) }).unwrap();
        let peer = f.wait_peer(first, false);
        f.state.overlay = Overlay::ConfirmQuit;
        if close {
            assert!(f.state.terminal_manager.close(peer));
        }
        f.drain();
        assert!(f.state.terminal_manager.get(first).is_none());
        assert!(f.state.terminal_manager.get(user).unwrap().session.is_alive());
        if close {
            assert!(!f.root.join("trace.txt").exists());
        } else {
            assert_eq!(f.trace(), ["failed"]);
        }
        f.state.terminal_manager.close_all();
    }
}

#[test]
fn quit_dialog_pauses_parallel_launches_and_cancel_resumes_the_parent_once() {
    let mut f = Fixture::new();
    let first = f.parallel(marker("peer", 0)).unwrap();
    f.state.overlay = Overlay::ConfirmQuit;
    let _ = f.ctx.run(Default::default(), |ctx| poll(&mut f.state, ctx));
    assert_eq!(f.state.terminal_manager.len(), 1);
    f.state.overlay = Overlay::None;
    f.wait_peer(first, true);
    let gate = &f.state.terminal_manager.get(first).unwrap().session;
    gate.write_str("ok\r").unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while gate.exit_status().is_none() {
        assert!(Instant::now() < deadline, "Gate did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Both dependencies succeeded. Schedule the final check, then interrupt
    // it with a quit prompt before the next poll can launch the parent.
    let _ = f.ctx.run(Default::default(), |ctx| poll(&mut f.state, ctx));
    f.state.overlay = Overlay::ConfirmQuit;
    for _ in 0..3 {
        let _ = f.ctx.run(Default::default(), |ctx| poll(&mut f.state, ctx));
        assert!(f.state.task_runner.busy());
        assert_eq!(f.state.terminal_manager.len(), 2);
    }
    assert_eq!(f.trace(), ["peer"]);
    f.state.overlay = Overlay::None;
    f.drain();
    assert_eq!(f.trace(), ["peer", "last"]);
    assert_eq!(f.state.terminal_manager.len(), 3);
    f.state.terminal_manager.close_all();
}

#[test]
fn peer_exits_while_gate_is_live_then_parent_runs_once_without_stealing_focus() {
    let mut f = Fixture::new();
    let first = f.parallel(marker("peer", 0)).unwrap();
    let user = f.unrelated_terminal();
    f.wait_peer(first, true);
    assert_eq!(f.trace(), ["peer"]);
    assert_eq!(f.state.terminal_manager.active_id(), Some(user));
    let session = &f.state.terminal_manager.get(first).unwrap().session;
    assert!(session.exit_status().is_none());
    session.write_str("ok\r").unwrap();
    f.drain();
    assert_eq!(f.trace(), ["peer", "last"]);
    assert_eq!(f.state.terminal_manager.active_id(), Some(user));
    f.state.terminal_manager.close_all();
}

#[test]
fn changed_source_after_peer_success_prevents_the_final_command() {
    let mut f = Fixture::new();
    let first = f.parallel(marker("peer", 0)).unwrap();
    f.wait_peer(first, true);
    f.write(marker("replacement", 0));
    f.state.terminal_manager.get(first).unwrap().session.write_str("ok\r").unwrap();
    f.drain();
    assert_eq!(f.trace(), ["peer"]);
    assert!(f.state.status_toast.as_ref().unwrap().message.contains("changed"));
    f.state.terminal_manager.close_all();
}

#[test]
fn missing_directory_fails_preflight_and_failed_spawn_stops_a_live_sibling() {
    let mut f = Fixture::new();
    let mut peer = marker("peer", 0);
    peer["options"] = json!({"cwd":"does not exist"});
    assert!(f.parallel(peer).is_err());
    assert!(f.state.terminal_manager.is_empty());
    let missing = f.root.join("missing-program.exe");
    let first = f.parallel(json!({"label":"missing","type":"process","command":missing})).unwrap();
    let user = f.unrelated_terminal();
    f.drain();
    assert!(f.state.terminal_manager.get(first).is_none());
    assert!(f.state.terminal_manager.get(user).unwrap().session.is_alive());
    assert!(f.state.status_toast.as_ref().unwrap().message.contains("missing"));
    assert!(!f.root.join("trace.txt").exists());
    f.state.terminal_manager.close_all();
}

#[test]
fn terminal_kill_does_not_cancel_a_task_or_its_parallel_peer() {
    let mut f = Fixture::new();
    let user = f.unrelated_terminal();
    let first = f.parallel(gate("peer")).unwrap();
    let peer = f.wait_peer(first, false);
    for id in [first, peer] {
        assert!(f.state.terminal_manager.switch(id));
        crate::actions::execute_command(&mut f.state, &f.ctx, vsr_core::command::terminal::KILL);
        assert_eq!(f.state.overlay, Overlay::None);
        assert!(f.state.status_toast.as_ref().unwrap().message.contains("Terminate Task"));
        assert!(f.state.task_runner.busy());
        for tab in [first, peer, user] {
            assert!(f.state.terminal_manager.get(tab).unwrap().session.is_alive());
        }
    }
    assert!(f.state.terminal_manager.switch(user));
    crate::actions::execute_command(&mut f.state, &f.ctx, vsr_core::command::terminal::KILL);
    assert!(matches!(f.state.overlay, Overlay::ConfirmKillTerminal { id, .. } if id == user));
    f.state.overlay = Overlay::None;
    terminate(&mut f.state);
    f.drain();
    assert!(f.state.terminal_manager.get(user).unwrap().session.is_alive());
    f.state.terminal_manager.close_all();
}

#[test]
fn terminal_workspace_reset_only_stops_task_ids_across_split_panes() {
    let mut f = Fixture::new();
    let mut other = Fixture::new();
    let outside = other.unrelated_terminal();
    let user = f.unrelated_terminal();
    let first = f.parallel(gate("peer")).unwrap();
    let peer = f.wait_peer(first, false);
    let sibling = f.unrelated_terminal();
    // Two windows may issue the same ID. A title, position or group must
    // never substitute for ownership by this window's running task.
    assert_eq!(outside, user);
    let manager = &mut f.state.terminal_manager;
    assert!(manager.split(first, user) && manager.split(user, sibling));
    for id in [first, peer, user, sibling] {
        assert!(manager.rename(id, "check"));
    }
    assert!(manager.switch(first));
    crate::tasks::reset(&mut f.state);
    let manager = &mut f.state.terminal_manager;
    assert!(manager.get(first).is_none() && manager.get(peer).is_none());
    assert_eq!(manager.active_id(), Some(user));
    assert!(!f.state.terminal_focused);
    assert_eq!(manager.panes(user), Some([user, sibling].as_slice()));
    assert!(manager.get(user).unwrap().session.is_alive());
    assert!(manager.get(sibling).unwrap().session.is_alive());
    manager.close_all();
    assert!(other.state.terminal_manager.get(outside).unwrap().session.is_alive());
    other.state.terminal_manager.close_all();
}

#[test]
fn failure_interruption_and_cancellation_stop_all_live_peers_but_leave_user_terminals() {
    let mut f = Fixture::new();
    let user = f.unrelated_terminal();
    for code in [7, 130] {
        let first = f.parallel(marker("failed", code)).unwrap();
        f.drain();
        assert!(f.state.terminal_manager.get(first).is_none());
    }
    assert_eq!(f.trace(), ["failed", "failed"]);
    for mode in ["close", "terminate", "workspace"] {
        let first = f.parallel(gate("peer")).unwrap();
        let peer = f.wait_peer(first, false);
        match mode {
            "close" => assert!(f.state.terminal_manager.close(peer)),
            "terminate" => terminate(&mut f.state),
            _ => f.state.folders[0].1 = "Renamed".into(),
        }
        f.drain();
        assert!(f.state.terminal_manager.get(first).is_none());
        assert!(f.state.terminal_manager.get(peer).is_none());
        assert!(f.state.terminal_manager.get(user).unwrap().session.is_alive());
    }
    assert_eq!(f.trace(), ["failed", "failed"]);
    f.state.terminal_manager.close_all();
}
