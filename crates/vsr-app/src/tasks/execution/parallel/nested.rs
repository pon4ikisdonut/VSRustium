//! Real PTYs in the disposable fixture. Gates wait for explicit input.
use super::*;

fn group(name: &str, order: &str, labels: &[&str]) -> Value {
    json!({"label":name,"dependsOrder":order,"dependsOn":labels})
}

fn after(mut task: Value, label: &str) -> Value {
    task["dependsOn"] = json!(label);
    task
}

impl Fixture {
    fn nested(&mut self, deps: Vec<Value>, mut root: Value) -> TerminalId {
        root["group"] = json!("build");
        let mut tasks = deps;
        tasks.push(root);
        fs::write(
            self.root.join(".vscode/tasks.json"),
            json!({"version":"2.0.0","tasks":tasks}).to_string(),
        )
        .unwrap();
        let workspace = Arc::new(Workspace::snapshot(&self.state).unwrap());
        let mut picker = Picker::load(&workspace, Group::Build, || false).unwrap();
        assert!(picker.approved().is_none());
        picker.trusted = true;
        let plan = picker.approved().unwrap();
        assert!(plan.nested());
        let checked = self.state.runtime.block_on(picker::checked(plan, 0)).unwrap();
        runner::start(&mut self.state, workspace, checked).unwrap();
        self.state.terminal_manager.active_id().unwrap()
    }

    fn tick_graph(&mut self) {
        let _ = self.ctx.run(Default::default(), |ctx| poll(&mut self.state, ctx));
        assert!(self.state.task_runner.busy(), "Graph ended while a gate was still closed");
    }

    fn wait_step(&mut self, label: &str, done: bool) -> TerminalId {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            self.tick_graph();
            if let Some(tab) =
                self.state.terminal_manager.tabs().iter().find(|t| t.title.contains(label))
            {
                if !done || tab.session.exit_status().is_some_and(|s| s.success()) {
                    return tab.id;
                }
            }
            assert!(Instant::now() < deadline, "Did not reach {label}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn release_gate(&self, id: TerminalId) {
        let session = &self.state.terminal_manager.get(id).unwrap().session;
        assert!(session.exit_status().is_none());
        session.write_str("ok\r").unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while session.exit_status().is_none() {
            assert!(Instant::now() < deadline, "Gate did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(session.exit_status().unwrap().success());
    }
}

#[test]
fn nested_parallel_runs_ready_branches_once_and_joins_before_resuming_sequence() {
    let mut f = Fixture::new();
    let root = after(marker("last", 0), "release");
    f.nested(
        vec![
            marker("setup", 0),
            after(gate("slow"), "setup"),
            after(marker("quick", 0), "setup"),
            after(marker("next", 0), "quick"),
            group("pair", "parallel", &["slow", "next"]),
            marker("package", 0),
            group("release", "sequence", &["pair", "package"]),
        ],
        root,
    );
    let user = f.unrelated_terminal();
    let slow = f.wait_step("slow", false);
    f.wait_step("next", true);
    assert_eq!(f.trace(), ["setup", "quick", "next"]);
    assert_eq!(f.state.terminal_manager.active_id(), Some(user));
    f.release_gate(slow);
    f.drain();
    assert_eq!(f.trace(), ["setup", "quick", "next", "package", "last"]);
    assert_eq!(f.state.terminal_manager.active_id(), Some(user));
    f.state.terminal_manager.close_all();
}

#[test]
fn nested_parallel_check_stays_with_its_step_if_an_earlier_step_becomes_ready() {
    let mut f = Fixture::new();
    let gate = f.nested(
        vec![gate("first"), after(marker("early", 0), "first"), gate("sibling")],
        group("root", "parallel", &["early", "sibling"]),
    );
    // Queue the check for sibling, then make early ready without polling.
    f.tick_graph();
    assert_eq!(f.state.terminal_manager.len(), 1);
    f.release_gate(gate);
    let sibling = f.wait_step("sibling", false);
    assert_eq!(f.state.terminal_manager.tabs()[1].id, sibling);
    f.wait_step("early", true);
    f.release_gate(sibling);
    f.drain();
    assert_eq!(f.trace(), ["early"]);
    f.state.terminal_manager.close_all();
}

#[test]
fn nested_parallel_limits_live_children_across_groups_and_cancels_the_queue() {
    let mut f = Fixture::new();
    let user = f.unrelated_terminal();
    let first = f.nested(
        vec![
            gate("alpha"),
            gate("bravo"),
            gate("charlie"),
            gate("delta"),
            gate("echo"),
            marker("queued", 0),
            group("left", "parallel", &["alpha", "bravo", "charlie"]),
            group("right", "parallel", &["delta", "echo", "queued"]),
        ],
        group("root", "parallel", &["left", "right"]),
    );
    f.wait_step("delta", false);
    for _ in 0..5 {
        f.tick_graph();
        assert_eq!(f.state.terminal_manager.len(), 5);
        std::thread::sleep(Duration::from_millis(10));
    }
    f.release_gate(first);
    f.wait_step("echo", false);
    assert_eq!(f.state.terminal_manager.len(), 6);
    terminate(&mut f.state);
    assert!(!f.state.task_runner.busy());
    assert_eq!(f.state.terminal_manager.len(), 2); // user and completed alpha
    assert!(f.state.terminal_manager.get(user).unwrap().session.is_alive());
    assert!(!f.root.join("trace.txt").exists());
    f.state.terminal_manager.close_all();
}

#[test]
fn nested_parallel_dirty_source_cancels_pending_launch_and_preserves_draft() {
    let mut f = Fixture::new();
    let first = f.nested(
        vec![gate("first"), after(marker("early", 0), "first"), marker("queued", 0)],
        group("root", "parallel", &["early", "queued"]),
    );
    f.tick_graph();
    let source = f.root.join(".vscode/tasks.json");
    let original = fs::read_to_string(&source).unwrap();
    f.state.open_file(&source).unwrap();
    f.state.active_doc_mut().unwrap().insert_text("// edited\n");
    f.drain();
    assert!(f.state.status_toast.as_ref().unwrap().message.contains("Save tasks.json"));
    assert!(f.state.terminal_manager.get(first).is_none());
    assert!(f.state.active_doc().unwrap().is_dirty());
    assert_eq!(fs::read_to_string(&source).unwrap(), original);
    assert!(!f.root.join("trace.txt").exists());
}

#[test]
fn nested_parallel_failure_or_changed_source_stops_siblings_without_running_the_parent() {
    for changed in [false, true] {
        let mut f = Fixture::new();
        let first = f.nested(
            vec![
                gate("slow"),
                gate("ready"),
                after(marker("bad", 7), "ready"),
                group("pair", "parallel", &["slow", "bad"]),
            ],
            after(marker("last", 0), "pair"),
        );
        let ready = f.wait_step("ready", false);
        if changed {
            f.write(marker("replacement", 0));
        }
        f.release_gate(ready);
        f.drain();
        assert!(f.state.terminal_manager.get(first).is_none());
        let message = &f.state.status_toast.as_ref().unwrap().message;
        if changed {
            assert!(message.contains("changed"), "{message}");
            assert!(!f.root.join("trace.txt").exists());
        } else {
            assert!(message.contains("bad") && message.contains("7"), "{message}");
            assert_eq!(f.trace(), ["bad"]);
        }
        f.state.terminal_manager.close_all();
    }
}
