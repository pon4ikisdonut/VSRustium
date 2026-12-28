use super::*;
use crate::dap_host::DapHostMessage;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use vsr_lsp::{DapLaunchConfig, DapStackFrame, DapThread};

fn app(root: &Path) -> VsrAppState {
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap()
}

fn commit(watches: &mut Watches, id: Option<u64>, text: &str) {
    watches.edit(id);
    let mut draft = watches.draft.take().unwrap();
    draft.text = text.into();
    watches.apply(&draft).unwrap();
}

fn result(value: &str) -> DapEvaluateResult {
    DapEvaluateResult { result: value.into(), kind: Some("int".into()), variables_reference: 0 }
}

#[test]
fn reapplying_a_watch_queues_it_but_other_rows_remain_duplicates() {
    let mut watches = Watches::default();
    commit(&mut watches, None, "counter");
    commit(&mut watches, None, "other");
    let id = watches.rows[0].id;
    watches.rows[0].status = Status::Idle;

    watches.edit(Some(id));
    let mut draft = watches.draft.take().unwrap();
    assert!(watches.validate(&draft).is_ok());
    draft.text = " counter ".into();
    watches.apply(&draft).unwrap();
    assert_eq!(watches.rows[0].expression, "counter");
    assert!(matches!(watches.rows[0].status, Status::Queued));
    draft.text = "other".into();
    assert_eq!(watches.validate(&draft), Err("Already watching this expression."));
}

#[test]
fn only_explicit_single_line_expressions_enter_the_bounded_queue() {
    let mut list = Watches::default();
    list.edit(None);
    let mut draft = list.draft.take().unwrap();
    for value in ["", "  ", "\ncall()", "x\0y", "x\u{2028}y", &"字".repeat(342)] {
        draft.text = value.to_owned();
        assert!(list.apply(&draft).is_err());
    }
    draft.text = " call() ".into();
    assert!(list.next().is_none());
    list.apply(&draft).unwrap();
    assert!(list.apply(&draft).is_err());
    assert_eq!(list.rows[0].expression, "call()");
    for i in 1..LIMIT {
        commit(&mut list, None, &format!("v{i}"));
    }
    draft.text = "one_too_many".into();
    assert!(list.apply(&draft).is_err());
    assert_eq!(list.rows.len(), LIMIT);
    let id = list.rows[0].id;
    commit(&mut list, Some(id), "α + 1");
    list.edit(Some(id));
    list.remove(id);
    assert!(list.draft.is_none());
    assert_eq!(list.next().unwrap().0, "v1");
    assert_eq!(bounded(&"字".repeat(700)), format!("{}…", "字".repeat(682)));
}

#[test]
fn editing_removing_and_changing_frames_revoke_in_flight_watches() {
    let mut watches = Watches::default();
    commit(&mut watches, None, "update()");
    let id = watches.rows[0].id;
    let (_, old) = watches.next().unwrap();
    commit(&mut watches, Some(id), "count");
    assert!(old.upgrade().is_none());
    let (_, edited) = watches.next().unwrap();
    watches.receive(&old, Ok(result("1")));
    watches.refresh(id);
    assert!(watches.next().is_none());
    watches.receive(&edited, Ok(result("2")));
    assert!(matches!(&watches.rows[0].status, Status::Value(text) if text == "2  (int)"));
    assert!(watches.next().is_none());
    watches.refresh(id);
    let (_, refresh) = watches.next().unwrap();
    watches.frame_changed();
    let (_, newer) = watches.next().unwrap();
    watches.receive(&refresh, Err("stale".into()));
    assert!(matches!(watches.rows[0].status, Status::Evaluating(_)));
    watches.remove(id);
    watches.receive(&newer, Ok(result("3")));
    assert!(watches.rows.is_empty());
    assert!(newer.upgrade().is_none());
}

fn frame(id: i64) -> DapStackFrame {
    DapStackFrame { id, name: format!("frame {id}"), source_path: None, line: 1, column: 1 }
}

#[test]
fn watch_replies_are_scoped_to_the_current_session_stop_and_selection() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = app(temp.path());
    state.debug.dap_state = Some(DapState::Stopped);
    state.debug.selected_thread = Some(7);
    let generation = state.dap_host.generation();
    let revision = state.dap_host.revision();
    let console = state.debug.console_lines.clone();
    let status = state.debug.status_message.clone();
    state
        .dap_tx
        .send(DapHostMessage::StackTraceReady {
            generation,
            revision: revision + 1,
            thread_id: 7,
            frames: vec![frame(10)],
        })
        .unwrap();
    state.drain_dap_messages();
    assert!(state.debug.selected_frame.is_none());
    state.debug.stack_frames = vec![frame(10), frame(11)];
    state.debug.selected_frame = Some(10);
    commit(&mut state.debug.watches, None, "name");
    let (_, ticket) = state.debug.watches.next().unwrap();
    for (session, stop) in [(generation + 1, revision), (generation, revision + 1)] {
        state
            .dap_tx
            .send(DapHostMessage::WatchReady {
                generation: session,
                revision: stop,
                ticket: ticket.clone(),
                result: Ok(result("0")),
            })
            .unwrap();
    }
    state.drain_dap_messages();
    assert!(matches!(state.debug.watches.rows[0].status, Status::Evaluating(_)));
    state
        .dap_tx
        .send(DapHostMessage::WatchReady {
            generation,
            revision,
            ticket,
            result: Err("NameError".into()),
        })
        .unwrap();
    state.drain_dap_messages();
    assert!(matches!(&state.debug.watches.rows[0].status, Status::Error(e) if e == "NameError"));
    assert_eq!(state.debug.console_lines, console);
    assert_eq!(state.debug.status_message, status);
    state.select_debug_frame(10);
    assert!(state.debug.watches.next().is_none());
    state.select_debug_frame(11);
    let (_, second) = state.debug.watches.next().unwrap();
    state.select_debug_frame(10);
    assert!(second.upgrade().is_none());
    let (_, first) = state.debug.watches.next().unwrap();
    state.debug.threads.push(DapThread { id: 8, name: "worker".to_owned() });
    state.select_debug_thread(8);
    assert!(first.upgrade().is_none());
    assert!(state.debug.selected_frame.is_none());
    assert!(state.debug.watches.next().is_none());
    state.debug.watches.edit(None);
    state.stop_debug_session();
    assert!(state.debug.watches.rows.is_empty() && state.debug.watches.draft.is_none());
}

#[test]
fn resume_acknowledgements_never_clear_a_newer_stop() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = app(temp.path());
    state.debug.dap_state = Some(DapState::Stopped);
    state.debug.resume_pending = true;
    state.debug.selected_thread = Some(7);
    state.debug.selected_frame = Some(10);
    commit(&mut state.debug.watches, None, "x");
    let reply = |revision| DapHostMessage::ControlResult {
        generation: 0,
        revision,
        command: "next".into(),
        result: Ok(()),
    };
    state.dap_tx.send(reply(1)).unwrap();
    state.drain_dap_messages();
    assert_eq!(state.debug.selected_frame, Some(10));
    assert_eq!(state.debug.dap_state, Some(DapState::Stopped));
    state.dap_tx.send(reply(0)).unwrap();
    state.drain_dap_messages();
    assert_eq!(state.debug.dap_state, Some(DapState::Running));
    assert_eq!(state.debug.selected_frame, None);
    assert_eq!(state.debug.watches.rows.len(), 1);
    assert!(state.debug.watches.next().is_none());
}

fn wait(state: &mut VsrAppState, done: impl Fn(&VsrAppState) -> bool) {
    let start = Instant::now();
    loop {
        state.drain_dap_messages();
        if done(state) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{:?}\n{}",
            state.debug.watches,
            state.debug.console_lines.join("\n")
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn check_values(state: &mut VsrAppState, value: &str, count: &str) {
    wait(state, |s| {
        s.debug.watches.rows.iter().all(|r| matches!(r.status, Status::Value(_) | Status::Error(_)))
    });
    assert_eq!(state.debug.dap_state, Some(DapState::Stopped));
    let rows = &state.debug.watches.rows;
    for (index, expected) in [value, count].into_iter().enumerate() {
        assert!(
            matches!(&rows[index].status, Status::Value(text) if text.split_whitespace().next() == Some(expected)),
            "{rows:?}"
        );
    }
}

#[test]
fn delayed_watch_never_blocks_a_step_or_overwrites_a_reused_frame() {
    // Hold evaluate until the client requests scopes at the next stop. The
    // adapter deliberately reuses both IDs and sends stopped before next's
    // reply, without a continued event in between.
    const ADAPTER: &str = r#"
import json, sys
def read():
    n = int(sys.stdin.buffer.readline().split(b':')[1])
    assert not sys.stdin.buffer.readline().strip()
    return json.loads(sys.stdin.buffer.read(n))
def send(**msg):
    data = json.dumps(msg).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n' % len(data) + data)
    sys.stdout.buffer.flush()
def reply(req, **body):
    send(type='response', success=True, request_seq=req['seq'], body=body)
def stop():
    send(type='event', event='stopped', body={'threadId':7})
reply(read())
launch = read()
stop()
reply(launch)
line, held, step = 1, None, None
while True:
    req = read()
    cmd = req['command']
    if cmd == 'threads':
        reply(req, threads=[dict(name='main', id=7)])
    elif cmd == 'stackTrace':
        reply(req, stackFrames=[dict(name='call', id=42, line=line, column=1)])
    elif cmd == 'scopes':
        reply(req, scopes=[])
        if step:
            reply(step)
            reply(held, result='stale')
            step = None
    elif cmd == 'evaluate':
        assert req['arguments'] == dict(expression='inspect()', context='watch', frameId=42)
        if line == 1:
            assert not held
            held = req
            send(type='event', event='output', body={'output':'held'})
        else:
            reply(req, result='fresh')
    elif cmd == 'next':
        assert held and req['arguments']['threadId'] == 7
        line, step = 2, req
        stop()
    elif cmd == 'disconnect':
        reply(req)
        break
    else:
        raise AssertionError(cmd)
"#;
    let temp = tempfile::tempdir().unwrap();
    let mut state = app(temp.path());
    let adapter = vsr_lsp::DebugAdapterSpec {
        id: "mock",
        display_name: "Watch test",
        command: if cfg!(windows) { "python" } else { "python3" },
        args: &["-I", "-S", "-u", "-c", ADAPTER],
        languages: &[],
    };
    state.launch_debug_target(
        &adapter,
        DapLaunchConfig {
            name: "Mock".into(),
            program: "file.py".into(),
            args: vec![],
            cwd: None,
            stop_on_entry: false,
            env: vec![],
        },
        None,
    );
    let session = state.dap_host.session().unwrap();
    commit(&mut state.debug.watches, None, "inspect()");
    wait(&mut state, |s| {
        !s.dap_host.has_session() || s.debug.console_lines.iter().any(|l| l == "held")
    });
    assert!(state.debug_paused(), "{:?}", state.debug.console_lines);
    assert_eq!(state.debug.stack_frames[0].line, 1);
    state.debug_control("next");
    wait(&mut state, |s| {
        !s.dap_host.has_session()
            || matches!(s.debug.watches.rows[0].status, Status::Value(_) | Status::Error(_))
    });
    assert!(state.debug_paused(), "{:?}", state.debug.console_lines);
    assert_eq!(state.debug.stack_frames[0].line, 2);
    assert!(
        matches!(&state.debug.watches.rows[0].status, Status::Value(value) if value == "fresh")
    );
    assert!(!state
        .debug
        .console_lines
        .iter()
        .any(|s| s.contains("stale") || s.contains("inspect()")));
    state.stop_debug_session();
    wait(&mut state, |_| Arc::strong_count(&session) == 1);
}

#[test]
fn real_debugpy_watches_follow_frames_steps_and_explicit_refresh() {
    if std::env::var("VSRUSTIUM_TEST_DEBUGPY").as_deref() != Ok("1") {
        return;
    }
    let temp = tempfile::Builder::new().prefix("debug watches ").tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let source = root.join("main.py");
    fs::write(
        &source,
        r#"from pathlib import Path
value = 70
events = []
def work():
    value = 4
    value += 1
    value += 2
    return value
result = work()
Path("done").write_text(f"{result}:{events}")
"#,
    )
    .unwrap();
    let mut state = app(&root);
    state.open_file(&source).unwrap();
    state.active_doc_mut().unwrap().breakpoints.insert(5);
    state.launch_debug_target(
        crate::launch::adapter("debugpy").unwrap(),
        DapLaunchConfig {
            name: "Watch expressions".into(),
            program: source.clone(),
            cwd: Some(root.clone()),
            args: vec![],
            stop_on_entry: false,
            env: vec![],
        },
        None,
    );
    let session = state.dap_host.session().expect("debugpy-adapter must be on PATH");
    wait(&mut state, |s| !s.dap_host.has_session() || s.debug.stack_frames.len() >= 2);
    assert!(state.debug_paused(), "{}", state.debug.console_lines.join("\n"));
    let local = state.debug.stack_frames[0].id;
    let caller = state.debug.stack_frames[1].id;
    assert_eq!(state.debug.stack_frames[0].line, 6);
    state.debug.watches.edit(None);
    state.debug.watches.draft.as_mut().unwrap().text = "events.append(-1)".into();
    state.drain_dap_messages();
    state.debug.watches.draft = None;
    commit(&mut state.debug.watches, None, "value");
    commit(&mut state.debug.watches, None, "events.append(value) or len(events)");
    commit(&mut state.debug.watches, None, "missing_watch_name");
    check_values(&mut state, "4", "1");
    assert!(matches!(state.debug.watches.rows[2].status, Status::Error(_)));
    assert!(!state.debug.console_lines.iter().any(|line| line.contains("missing_watch_name")));
    let invalid = state.debug.watches.rows[2].id;
    state.debug.watches.remove(invalid);
    state.select_debug_frame(local);
    state.drain_dap_messages();
    state.select_debug_frame(caller);
    check_values(&mut state, "70", "2");
    state.select_debug_frame(local);
    check_values(&mut state, "4", "3");
    state.debug_control("next");
    check_values(&mut state, "5", "4");
    assert_eq!(state.debug.stack_frames[0].line, 7);
    let value = state.debug.watches.rows[0].id;
    commit(&mut state.debug.watches, Some(value), "value * 3");
    check_values(&mut state, "15", "4");
    let counter = state.debug.watches.rows[1].id;
    state.debug.watches.refresh(counter);
    check_values(&mut state, "15", "5");
    state.debug.watches.remove(counter);
    state.debug_control("continue");
    wait(&mut state, |s| !s.dap_host.has_session() && Arc::strong_count(&session) == 1);
    assert_eq!(state.runtime.block_on(session.state()), DapState::Terminated);
    assert!(state.debug.watches.rows.is_empty());
    assert_eq!(fs::read_to_string(root.join("done")).unwrap(), "7:[4, 70, 4, 5, 5]");
}
