//! Exercise the real PTY and task runner with fixed commands in disposable
//! folders. No user's shell profile, project config or network is required.

use super::*;
use egui::Context;
use serde_json::json;
use std::{
    fs,
    time::{Duration, Instant},
};
use vsr_terminal::TerminalId;

mod background;
mod parallel;
mod problems;

struct Fixture {
    state: VsrAppState,
    root: PathBuf,
    ctx: Context,
    _temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let root = base.join("task project");
        fs::create_dir_all(root.join(".vscode")).unwrap();
        let paths = vsr_core::AppPaths::from_root_dirs(
            base.join("config"),
            base.join("data"),
            base.join("cache"),
        );
        let mut state =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
        state.workspace_root = Some(root.clone());
        state.folders = vec![(root.clone(), "Tools".into())];
        Self { state, root, ctx: Context::default(), _temp: temp }
    }

    fn write(&self, first: Value) {
        let mut last = marker("last", 0);
        last["dependsOn"] = first["label"].clone();
        last["group"] = json!("build");
        fs::write(
            self.root.join(".vscode/tasks.json"),
            json!({
                "version":"2.0.0", "tasks":[first, last]
            })
            .to_string(),
        )
        .unwrap();
    }

    fn start(&mut self) -> TerminalId {
        let workspace = Arc::new(Workspace::snapshot(&self.state).unwrap());
        let mut picker = Picker::load(&workspace, Group::Build, || false).unwrap();
        assert!(picker.approved().is_none());
        picker.trusted = true;
        let plan = picker.approved().unwrap();
        assert_eq!(plan.steps.len(), 2);
        let checked = self.state.runtime.block_on(picker::checked(plan, 0)).unwrap();
        runner::start(&mut self.state, workspace, checked).unwrap();
        self.state.terminal_manager.active_id().unwrap()
    }

    fn drain(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while self.state.task_runner.busy() {
            assert!(Instant::now() < deadline, "Task did not finish");
            let _ = self.ctx.run(Default::default(), |ctx| poll(&mut self.state, ctx));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn trace(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("trace.txt"))
            .unwrap()
            .lines()
            .map(|line| line.trim().to_owned())
            .collect()
    }

    fn unrelated_terminal(&mut self) -> TerminalId {
        let opts = TerminalSpawnOptions::default().with_cwd(self.root.clone());
        #[cfg(unix)]
        let opts = opts.with_shell("/bin/cat");
        #[cfg(windows)]
        let opts = opts.with_shell("cmd.exe").with_args(["/d", "/q"]);
        self.state.try_start_terminal(opts, Some("User terminal".into()), true).unwrap()
    }
}

fn marker(name: &str, status: u8) -> Value {
    assert!(name.bytes().all(|b| b.is_ascii_alphabetic()));
    #[cfg(unix)]
    let (program, args) =
        ("/bin/sh", json!(["-c", format!("echo {name} >> trace.txt; exit {status}")]));
    #[cfg(windows)]
    let (program, args) = (
        "cmd.exe",
        json!(["/d", "/q", "/c", format!("echo {name}>>trace.txt & exit /b {status}")]),
    );
    json!({"label":name,"type":"process","command":program,"args":args})
}

fn waiting() -> Value {
    #[cfg(unix)]
    {
        json!({"label":"wait","type":"process","command":"/bin/cat"})
    }
    #[cfg(windows)]
    {
        json!({"label":"wait","type":"process","command":"cmd.exe","args":["/d","/q"]})
    }
}

#[test]
fn moving_a_folder_waits_until_the_whole_task_plan_finishes() {
    let mut f = Fixture::new();
    let second = f.root.parent().unwrap().join("second");
    fs::create_dir(&second).unwrap();
    f.state.folders.push((second.clone(), "Second".into()));
    f.state.file_tree = Some(vsr_workspace::FileTree::from_folders(&f.state.folders, &[]).unwrap());
    f.write(marker("first", 0));
    let id = f.start();
    let error = f.state.move_workspace_folder(&second, crate::multi::FolderMove::Up).unwrap_err();
    assert!(error.to_string().contains("running task"));
    assert_eq!(f.state.workspace_root.as_ref(), Some(&f.root));
    assert_eq!(f.state.file_tree.as_ref().unwrap().root().children[0].path, f.root);
    assert_eq!(f.state.terminal_manager.active_id(), Some(id));
    f.drain();
    assert_eq!(f.trace(), ["first", "last"]);
    f.state.move_workspace_folder(&second, crate::multi::FolderMove::Up).unwrap();
    assert_eq!(f.state.workspace_root.as_ref(), Some(&second));
    f.state.terminal_manager.close_all();
}

#[test]
fn success_advances_only_the_owned_pty_and_rerun_reads_a_new_plan_without_trust() {
    let mut f = Fixture::new();
    f.write(marker("first", 0));
    let first = f.start();
    let unrelated = f.unrelated_terminal();
    f.drain();
    assert_eq!(f.trace(), ["first", "last"]);
    assert_eq!(f.state.terminal_manager.len(), 3);
    assert_eq!(f.state.terminal_manager.active_id(), Some(unrelated));
    assert!(f.state.terminal_manager.get(first).unwrap().session.exit_status().unwrap().success());
    assert!(f.state.terminal_manager.get(unrelated).unwrap().session.is_alive());

    f.write(marker("edited", 0));
    let workspace = Workspace::snapshot(&f.state).unwrap();
    let mut picker = Picker::load(&workspace, Group::All, || false).unwrap();
    let last = f.state.task_runner.last.as_ref().unwrap();
    last.select(&mut picker, &workspace).unwrap();
    assert_eq!(picker.preview.as_ref().unwrap().label, "last");
    assert_eq!(picker.preview.as_ref().unwrap().steps[0].label, "edited");
    assert!(!picker.trusted && picker.approved().is_none());
    crate::actions::execute_command(&mut f.state, &f.ctx, "workbench.action.tasks.reRunTask");
    assert!(is_open(&f.ctx));
    assert_eq!(f.trace(), ["first", "last"]);
    assert!(!f.state.task_runner.busy());
    f.state.terminal_manager.close_all();
}

#[test]
fn nonzero_exit_or_changed_definition_stops_before_the_next_command() {
    let mut f = Fixture::new();
    f.write(marker("failed", 7));
    let id = f.start();
    f.drain();
    assert_eq!(f.trace(), ["failed"]);
    let status = f.state.terminal_manager.get(id).unwrap().session.exit_status().unwrap();
    assert_eq!(status.exit_code, 7);
    assert_eq!(f.state.terminal_manager.len(), 1);
    assert!(f.state.status_toast.as_ref().unwrap().message.contains("failed"));

    f.write(marker("first", 0));
    f.start();
    f.write(marker("changed", 0));
    f.drain();
    assert_eq!(f.trace(), ["failed", "first"]);
    assert_eq!(f.state.terminal_manager.len(), 2);
    assert!(f.state.status_toast.as_ref().unwrap().message.contains("changed"));
    f.state.terminal_manager.close_all();
}

#[test]
fn cancelling_a_pending_step_discards_the_check_even_if_a_new_plan_starts() {
    let mut f = Fixture::new();
    f.write(marker("first", 0));
    let id = f.start();
    let deadline = Instant::now() + Duration::from_secs(15);
    let session = &f.state.terminal_manager.get(id).unwrap().session;
    while session.exit_status().is_none() {
        assert!(Instant::now() < deadline, "First step did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
    // A single poll after the process exits starts the async check. Whether
    // the worker has already answered or not, cancelling must discard it.
    let _ = f.ctx.run(Default::default(), |ctx| {
        if f.state.task_runner.busy() {
            poll(&mut f.state, ctx);
            assert!(f.state.task_runner.busy());
            terminate(&mut f.state);
        }
    });
    assert!(!f.state.task_runner.busy());
    assert_eq!(f.state.terminal_manager.len(), 1);
    f.write(marker("fresh", 0));
    f.start();
    f.drain();
    assert_eq!(f.trace(), ["first", "fresh", "last"]);
    assert_eq!(f.state.terminal_manager.len(), 3);
    f.state.terminal_manager.close_all();
}

#[test]
fn terminate_closed_terminal_and_changed_workspace_cancel_only_the_owned_plan() {
    let mut f = Fixture::new();
    f.write(waiting());
    let task = f.start();
    let unrelated = f.unrelated_terminal();
    crate::actions::execute_command(&mut f.state, &f.ctx, "workbench.action.tasks.terminate");
    assert!(!f.state.task_runner.busy());
    assert!(f.state.terminal_manager.get(task).is_none());
    assert_eq!(f.state.terminal_manager.active_id(), Some(unrelated));

    let task = f.start();
    f.state.terminal_manager.close(task);
    f.drain();
    assert!(f.state.status_toast.as_ref().unwrap().message.contains("closed"));
    let task = f.start();
    f.state.folders[0].1 = "Renamed".into();
    f.drain();
    assert!(f.state.terminal_manager.get(task).is_none());
    assert!(f.state.terminal_manager.get(unrelated).unwrap().session.is_alive());
    assert_eq!(f.state.terminal_manager.len(), 1);
    assert!(!f.root.join("trace.txt").exists());
    f.state.terminal_manager.close_all();
}
