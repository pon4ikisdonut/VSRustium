//! Real PTYs and a small DAP recorder. Only the opt-in case needs debugpy.

use super::*;
use crate::{actions, tasks, LogBuffer};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use vsr_lsp::DebugAdapterSpec;

const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };
const RECORDER: &str = r#"
import json, sys
from pathlib import Path
def accept(command):
    n = int(sys.stdin.buffer.readline().split(b':')[1])
    assert not sys.stdin.buffer.readline().strip()
    request = json.loads(sys.stdin.buffer.read(n))
    assert request['command'] == command
    data = json.dumps(dict(type='response', success=True, request_seq=request['seq'], body={})).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n' % len(data) + data)
    sys.stdout.buffer.flush()
    return request.get('arguments')
accept('initialize')
args = accept('launch')
assert Path(args['program']).is_file()
assert Path(args['program']).parent == Path(args['cwd'])
assert args['args'] == ['two words'] and args['env']['TAG'] == 'reviewed'
Path(args['cwd'], 'received').touch()
accept('disconnect')
"#;

const MOCK: DebugAdapterSpec = DebugAdapterSpec {
    id: "recorder",
    display_name: "Test adapter",
    command: PYTHON,
    args: &["-I", "-S", "-u", "-c", RECORDER],
    languages: &[],
};

const PRODUCE: &str = r#"
import os
from pathlib import Path
assert Path('prepared').is_file() and os.environ['BUILD_TAG'] == 'confirmed'
Path('target dir').mkdir(exist_ok=True)
Path('target dir/entry.py').write_text('''from pathlib import Path
import os, sys
assert sys.argv[1:] == ['two words'] and os.environ['TAG'] == 'reviewed'
assert Path.cwd() == Path(__file__).parent
Path('received').touch()
''', encoding='utf-8')
"#;

fn task(label: &str, code: &str) -> Value {
    json!({
        "label":label, "type":"process", "command":vsr_lsp::find_in_path(PYTHON).unwrap(),
        "args":["-I", "-S", "-c", code],
    })
}

fn build_plan() -> Value {
    let mut compile = task("compile", PRODUCE);
    compile["dependsOn"] = json!("prepare");
    compile["options"] = json!({"env":{"BUILD_TAG":"confirmed"}});
    json!({"version":"2.0.0", "tasks":[
        task("prepare", "from pathlib import Path\nPath('prepared').touch()"), compile
    ]})
}

fn launch(label: Value) -> Value {
    json!({"configurations":[{
        "name":"Run","type":"debugpy","request":"launch","program":"target dir/entry.py",
        "cwd":"target dir", "args":["two words"], "env":{"TAG":"reviewed"},
        "preLaunchTask":label
    }]})
}

fn write(path: &Path, value: &Value) {
    fs::write(path, value.to_string()).unwrap();
}

struct Fixture {
    state: VsrAppState,
    ctx: egui::Context,
    root: PathBuf,
    sibling: PathBuf,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("client app");
        let sibling = base.join("server");
        for folder in [&sibling, &root] {
            fs::create_dir_all(folder.join(".vscode")).unwrap();
            write(&folder.join(".vscode/launch.json"), &launch(json!("compile")));
            write(&folder.join(".vscode/tasks.json"), &build_plan());
        }
        let paths = vsr_core::AppPaths::from_root_dirs(
            base.join("config"),
            base.join("data"),
            base.join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, LogBuffer::default(), paths).unwrap();
        state.workspace_root = Some(sibling.clone());
        state.folders = vec![(sibling.clone(), "Server".into()), (root.clone(), "Client".into())];
        state.reload_launch_profiles();
        let mut fixture = Self { state, ctx: Default::default(), root, sibling, _dir: dir };
        fixture.wait(|state| !state.debug.launch.loading());
        let (choice, _) =
            fixture.state.debug.launch.choices().find(|(_, name)| *name == "Run (Client)").unwrap();
        fixture.state.debug.launch.selection = choice;
        fixture
    }

    fn wait(&mut self, done: impl Fn(&VsrAppState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(&self.state) {
            assert!(Instant::now() < deadline, "Timed out: {:?}", self.state.debug.console_lines);
            self.state.debug.launch.poll();
            self.state.drain_dap_messages();
            let _ = self.ctx.run(Default::default(), |ctx| tasks::poll(&mut self.state, ctx));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn preview(&mut self, live: bool) -> Result<(), String> {
        if live {
            self.state.start_debug_session();
        } else {
            // Replace only the adapter before preparing the review. No global
            // PATH mutation or test hooks in the production resolver.
            let file = self.state.active_doc().and_then(|doc| doc.path.clone());
            self.state.debug.launch.request(file.as_deref())?;
            let mut review = self.state.debug.launch.review.take().unwrap();
            review.launch.0 = &MOCK;
            review.task.as_mut().unwrap().prepare(&self.state, &review.target, &review.launch)?;
            self.state.debug.launch.review = Some(review);
        }
        self.wait(|state| {
            !matches!(
                state
                    .debug
                    .launch
                    .review
                    .as_ref()
                    .and_then(|r| r.task.as_ref())
                    .map(|task| &task.phase),
                Some(Phase::Loading(_))
            )
        });
        let review = self.state.debug.launch.review.as_ref().unwrap();
        let Phase::Ready(result) = &review.task.as_ref().unwrap().phase else {
            panic!("no preview")
        };
        result.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    fn approve(&mut self) {
        self.state.debug.launch.approve();
        self.state.start_debug_session();
        assert!(!self.state.debug.launch.reviewing());
    }

    fn start(&mut self) {
        self.preview(false).unwrap();
        self.approve();
        assert!(self.state.task_runner.prelaunch(), "{}", self.state.debug.status_message);
        assert!(!self.state.dap_host.has_session());
    }

    fn failed(&mut self) {
        self.wait(|state| !state.task_runner.prelaunch());
        assert_eq!(self.state.dap_host.generation(), 0, "{:?}", self.state.debug.console_lines);
        assert!(!self.state.dap_host.has_session());
        assert!(!self.root.join("target dir/received").exists());
    }
}

fn successful_build(live: bool) {
    let mut f = Fixture::new();
    assert!(f.state.terminal_manager.is_empty());
    f.preview(live).unwrap();
    assert!(!f.root.join("target dir").exists());
    let output = f.ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            assert_eq!(f.state.debug.launch.task_review(ui), Some(true));
        });
    });
    for value in ["prepare (Client)", "compile (Client)", "BUILD_TAG", "confirmed", "tasks.json"] {
        assert!(
            output.shapes.iter().any(|s| {
                matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(value))
            }),
            "missing {value}"
        );
    }
    assert!(f.state.terminal_manager.is_empty());
    f.approve();
    assert!(f.state.task_runner.prelaunch());
    assert!(!f.state.terminal_focused);
    let error = f.state.move_workspace_folder(&f.root, crate::multi::FolderMove::Up).unwrap_err();
    assert!(error.to_string().contains("running task"));
    assert_eq!(f.state.folders[0].0, f.sibling);
    assert!(f.state.task_runner.prelaunch());
    f.state.start_debug_session(); // F5 while building cannot start another run.
    let received = f.root.join("target dir/received");
    f.wait(|state| received.exists() && !state.task_runner.prelaunch());
    assert_eq!(f.state.terminal_manager.len(), 2);
    assert!(!f.sibling.join("prepared").exists());
    assert!(f.state.dap_host.generation() > 0);
    if live {
        f.wait(|state| !state.dap_host.has_session());
    } else {
        f.state.stop_debug_session();
    }
    f.state.start_debug_session();
    assert!(f.state.debug.launch.reviewing());
    assert!(!f.state.task_runner.prelaunch());
    f.state.terminal_manager.close_all();
}

#[test]
fn selected_folder_builds_a_new_program_before_one_reviewed_launch() {
    successful_build(false);
}

#[test]
fn live_debugpy_runs_the_program_created_by_the_last_step() {
    if std::env::var("VSRUSTIUM_TEST_DEBUGPY").as_deref() == Ok("1") {
        successful_build(true);
    }
}

#[test]
fn default_build_requires_one_host_default_in_the_launch_folder_and_explicit_approval() {
    let mut f = Fixture::new();
    write(&f.root.join(".vscode/launch.json"), &launch(json!(DEFAULT_BUILD)));
    let tasks = f.root.join(".vscode/tasks.json");
    let default = json!({"kind":"build","isDefault":true});
    let mut plan = build_plan();
    plan["tasks"][1]["group"] = default.clone();
    write(&f.sibling.join(".vscode/tasks.json"), &plan);
    assert!(f.preview(false).unwrap_err().contains("Set a default"));
    f.state.debug.launch.cancel_review();

    plan["tasks"][0]["group"] = default;
    write(&tasks, &plan);
    assert!(f.preview(false).unwrap_err().contains("Multiple default"));
    f.state.debug.launch.cancel_review();

    plan["tasks"][0][crate::launch::PLATFORM] = json!({"group":"test"});
    write(&tasks, &plan);
    f.preview(false).unwrap();
    assert!(f.state.terminal_manager.is_empty());
    f.approve();
    let received = f.root.join("target dir/received");
    f.wait(|state| received.exists() && !state.task_runner.prelaunch());
    assert!(!f.sibling.join("prepared").exists());
    f.state.stop_debug_session();
    f.state.terminal_manager.close_all();
}

#[test]
fn malformed_labels_missing_commands_and_unsupported_tasks_never_start() {
    let mut f = Fixture::new();
    let path = f.root.join(".vscode/launch.json");
    for label in
        [json!(""), json!("prefix ${defaultBuildTask}"), json!({"task":"compile"}), Value::Null]
    {
        write(&path, &launch(label));
        f.state.start_debug_session();
        assert!(!f.state.debug.launch.reviewing());
        assert!(f.state.debug.status_message.contains("preLaunchTask"));
    }
    write(&path, &launch(json!("compile")));
    for bad in [
        json!({"label":"other","type":"process","command":"never"}),
        json!({"label":"compile","type":"process","command":"never","isBackground":true}),
        json!({"label":"compile","type":"npm","command":"never"}),
        json!({"label":"compile","dependsOn":"compile"}),
        json!({"label":"compile","dependsOn":["other","more"],"dependsOrder":"parallel"}),
    ] {
        write(&f.root.join(".vscode/tasks.json"), &json!({"version":"2.0.0","tasks":[bad]}));
        assert!(f.preview(false).is_err());
        f.approve();
        assert!(f.state.terminal_manager.is_empty());
    }
    f.failed();
}

#[test]
fn cancelling_approval_or_changing_either_input_cannot_run_a_command() {
    let mut f = Fixture::new();
    f.state.start_debug_session();
    f.state.debug.launch.cancel_review();
    f.state.debug.launch.poll();
    assert!(!f.state.debug.launch.reviewing());
    for name in ["launch.json", "tasks.json"] {
        f.preview(false).unwrap();
        let path = f.root.join(".vscode").join(name);
        // Even a semantically equivalent revision invalidates this approval.
        fs::write(&path, format!("{}\n", fs::read_to_string(&path).unwrap())).unwrap();
        f.approve();
        assert!(f.state.debug.status_message.contains("changed"));
        assert!(f.state.terminal_manager.is_empty());
    }
    f.failed();
}

#[test]
fn unsaved_configuration_edits_and_switching_files_invalidate_the_review() {
    for edit in [true, false] {
        let mut f = Fixture::new();
        f.state.open_file(&f.root.join(".vscode/tasks.json")).unwrap();
        f.preview(false).unwrap();
        if edit {
            f.state.active_doc_mut().unwrap().insert_text("// unsaved\n");
        } else {
            f.state.open_file(&f.sibling.join(".vscode/tasks.json")).unwrap();
        }
        f.approve();
        assert!(f.state.terminal_manager.is_empty());
        f.failed();
    }
}

#[test]
fn a_prerequisite_cannot_rewrite_the_launch_then_run_another_step() {
    let mut f = Fixture::new();
    let mut tasks = build_plan();
    tasks["tasks"][0] = task(
        "prepare",
        r#"
from pathlib import Path
Path('prepared').touch()
Path('.vscode/launch.json').write_text('{}', encoding='utf-8')
"#,
    );
    write(&f.root.join(".vscode/tasks.json"), &tasks);
    f.start();
    f.failed();
    assert!(f.root.join("prepared").is_file());
    assert!(!f.root.join("target dir").exists());
    assert_eq!(f.state.terminal_manager.len(), 1);
    assert!(f.state.debug.status_message.contains("changed"));
}

#[cfg(unix)]
#[test]
fn a_new_output_directory_cannot_redirect_the_reviewed_program_or_cwd() {
    let mut f = Fixture::new();
    fs::write(f.sibling.join("entry.py"), "pass").unwrap();
    let redirect = task(
        "compile",
        r#"
from pathlib import Path
Path('target dir').symlink_to(Path.cwd().parent / 'server', target_is_directory=True)
"#,
    );
    write(&f.root.join(".vscode/tasks.json"), &json!({"version":"2.0.0","tasks":[redirect]}));
    f.start();
    f.failed();
    assert!(f.root.join("target dir/entry.py").is_file());
    assert!(f.state.debug.status_message.contains("Directory changed"));
}

#[test]
fn debug_stop_terminate_task_and_closed_pty_discard_the_continuation() {
    for action in ["workbench.action.debug.stop", "workbench.action.tasks.terminate", "close"] {
        let mut f = Fixture::new();
        let wait = task("compile", "import time\ntime.sleep(30)");
        write(&f.root.join(".vscode/tasks.json"), &json!({"version":"2.0.0","tasks":[wait]}));
        f.start();
        let terminal = f.state.terminal_manager.active_id().unwrap();
        if action == "close" {
            f.state.terminal_manager.close(terminal);
        } else {
            actions::execute_command(&mut f.state, &f.ctx, action);
        }
        f.failed();
        assert!(f.state.terminal_manager.get(terminal).is_none());
    }
}

#[test]
fn failed_prerequisite_and_missing_build_output_block_debugging() {
    for code in ["raise SystemExit(7)", "pass"] {
        let mut f = Fixture::new();
        let mut tasks = build_plan();
        if code == "pass" {
            tasks["tasks"] = json!([task("compile", code)]);
        } else {
            tasks["tasks"][0] = task("prepare", code);
        }
        write(&f.root.join(".vscode/tasks.json"), &tasks);
        f.start();
        f.failed();
        assert_eq!(f.state.terminal_manager.len(), 1);
        assert!(!f.root.join("target dir").exists());
    }
}

#[test]
fn even_a_successful_last_exit_cannot_override_a_late_change_or_stop() {
    for change in
        ["launch.json", "tasks.json", "project", "profile", "session", "reload", "cwd", "stop"]
    {
        let mut f = Fixture::new();
        let single = task("compile", "pass");
        write(&f.root.join(".vscode/tasks.json"), &json!({"version":"2.0.0","tasks":[single]}));
        fs::create_dir(f.root.join("target dir")).unwrap();
        fs::write(f.root.join("target dir/entry.py"), "pass").unwrap();
        f.start();
        let id = f.state.terminal_manager.active_id().unwrap();
        let session = &f.state.terminal_manager.get(id).unwrap().session;
        let deadline = Instant::now() + Duration::from_secs(15);
        while session.exit_status().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(session.exit_status().unwrap().success());
        match change {
            "project" => f.state.folders[1].1 = "Renamed".into(),
            "profile" => f.state.paths.data_dir.push("another-profile"),
            "session" => f.state.dap_host.shutdown_session(),
            "reload" => f.state.reload_launch_profiles(),
            "cwd" => fs::rename(f.root.join("target dir"), f.root.join("moved")).unwrap(),
            "stop" => f.state.stop_debug_session(),
            name => fs::write(f.root.join(".vscode").join(name), "{}").unwrap(),
        }
        let generation = f.state.dap_host.generation();
        f.wait(|state| !state.task_runner.prelaunch());
        assert_eq!(f.state.dap_host.generation(), generation, "{change}");
        assert!(!f.state.dap_host.has_session());
    }
}
