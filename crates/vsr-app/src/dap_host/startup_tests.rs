//! Real stdio adapters controlled by files in the individual test directory.
//! An adapter can complete a slow first request or freeze with a live helper.
use super::*;
use crate::{LogBuffer, VsrAppState};
use std::fs;
use std::time::{Duration, Instant};

const ADAPTER: &str = r#"
import json, pathlib, subprocess, sys, time
directory = pathlib.Path(sys.argv[1])
def read():
    length = int(sys.stdin.buffer.readline().split(b':')[1])
    assert not sys.stdin.buffer.readline().strip()
    req = json.loads(sys.stdin.buffer.read(length))
    with (directory / 'requests').open('a') as log:
        print(req['command'], file=log)
    return req
def reply(req, body):
    data = json.dumps(dict(type='response', success=True, request_seq=req['seq'], body=body)).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n' % len(data) + data)
    sys.stdout.buffer.flush()
first = read()
assert first['command'] == 'initialize'
if sys.argv[2] == 'freeze':
    helper = '''
import pathlib, sys, time
directory = pathlib.Path(sys.argv[1])
(directory / 'helper-ready').touch()
for _ in range(1000):
    if (directory / 'probe').exists():
        (directory / 'orphan').touch()
        break
    time.sleep(0.02)
'''
    subprocess.Popen([sys.executable, '-I', '-S', '-u', '-c', helper, str(directory)])
    time.sleep(20)
    sys.exit(1)
while not (directory / 'ready').exists():
    time.sleep(0.02)
reply(first, {})
while True:
    req = read()
    command = req['command']
    assert command in ('launch', 'threads', 'disconnect')
    reply(req, {'threads': []} if command == 'threads' else {})
    if command == 'disconnect':
        break
"#;

fn app(root: &Path) -> VsrAppState {
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    VsrAppState::new_with_paths(None, LogBuffer::default(), paths).expect("editor")
}

fn start(app: &mut VsrAppState, dir: &Path, mode: &str) -> Arc<DapSession> {
    fs::create_dir(dir).expect("fixture directory");
    let python = if cfg!(windows) { "python" } else { "python3" };
    let config = DapLaunchConfig {
        name: "Run".into(),
        program: dir.join("target"),
        cwd: None,
        env: vec![],
        args: vec![],
        stop_on_entry: false,
    };
    let breakpoints = app.prepare_debug_target(&config, python, false);
    app.dap_host.shutdown_session();
    let session = {
        let _entered = app.runtime.enter();
        Arc::new(
            DapSession::spawn(
                python,
                &["-I", "-S", "-u", "-c", ADAPTER, dir.to_str().expect("UTF-8 path"), mode],
            )
            .expect("adapter"),
        )
    };
    app.dap_host.run_session(session.clone(), config, breakpoints, None);
    session
}

fn wait_for_start(app: &mut VsrAppState, until: impl Fn(&VsrAppState) -> bool) {
    // Keep draining UI messages during a cold interpreter start. If initialize fails,
    // report the actual launch error immediately instead of a later fixture timeout.
    wait(app, vsr_lsp::dap::INITIALIZE_TIMEOUT.as_secs() + 2, |app| {
        assert!(
            app.dap_host.has_session(),
            "Adapter startup failed: {:?}",
            app.debug.console_lines
        );
        until(app)
    });
}

fn wait(app: &mut VsrAppState, seconds: u64, until: impl Fn(&VsrAppState) -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    loop {
        app.drain_dap_messages();
        if until(app) {
            return;
        }
        assert!(Instant::now() < end, "DAP wait timed out: {:?}", app.debug.console_lines);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn stop(app: &mut VsrAppState) {
    crate::actions::execute_command(app, &egui::Context::default(), "workbench.action.debug.stop");
    assert!(!app.dap_host.has_session());
    assert_eq!(app.debug.status_message, "Stopping...");
}

#[test]
fn slow_adapter_gets_one_notice_and_one_initialize_then_graceful_stop() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("slow");
    let mut app = app(tmp.path());
    let session = start(&mut app, &dir, "slow");
    wait(&mut app, 15, |app| app.debug.status_message.contains("Shift+F5"));
    wait_for_start(&mut app, |_| dir.join("requests").is_file());
    assert_eq!(app.debug.dap_state, Some(DapState::Initializing));
    fs::write(dir.join("ready"), "")?;
    wait(&mut app, 10, |app| app.debug.dap_state == Some(DapState::Running));
    assert_eq!(app.debug.console_lines.iter().filter(|s| s.contains("Shift+F5")).count(), 1);
    stop(&mut app);
    wait(&mut app, 6, |app| app.debug.status_message == "Debug session stopped.");
    let log = fs::read_to_string(dir.join("requests"))?;
    let commands = log.lines().filter(|s| *s != "threads").collect::<Vec<_>>();
    assert_eq!(commands, ["initialize", "launch", "disconnect"]);
    assert_eq!(app.runtime.block_on(session.state()), DapState::Terminated);
    Ok(())
}

#[test]
fn stop_before_initialize_reaps_only_the_old_adapter_tree() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("frozen");
    let mut app = app(tmp.path());
    let frozen = start(&mut app, &dir, "freeze");
    wait_for_start(&mut app, |_| dir.join("helper-ready").is_file());
    let generation = app.dap_host.generation();
    stop(&mut app);
    let next = tmp.path().join("next");
    let current = start(&mut app, &next, "normal");
    fs::write(next.join("ready"), "")?;
    wait(&mut app, 5, |app| app.runtime.block_on(frozen.state()) == DapState::Terminated);
    fs::write(dir.join("probe"), "")?;
    wait_for_start(&mut app, |app| app.debug.dap_state == Some(DapState::Running));
    assert!(app.dap_host.generation() > generation);
    std::thread::sleep(Duration::from_millis(250));
    app.drain_dap_messages();
    assert_eq!(fs::read_to_string(dir.join("requests"))?.trim(), "initialize");
    assert!(!dir.join("orphan").exists(), "old adapter helper survived Stop");
    assert!(Arc::ptr_eq(&app.dap_host.session().expect("current adapter"), &current));
    assert_eq!(app.debug.status_message, "DAP state: Running");
    stop(&mut app);
    wait(&mut app, 6, |app| app.debug.status_message == "Debug session stopped.");
    Ok(())
}
