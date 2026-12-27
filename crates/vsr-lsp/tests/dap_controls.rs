//! DAP control integration tests: live debugging controls (continue, step over/in/out,
//! pause, disconnect/shutdown) and conditional breakpoints, driven by an in-process
//! mock debug adapter speaking the DAP `Content-Length` framing over stdio.

use std::path::PathBuf;
use std::time::Duration;

use vsr_lsp::{DapBreakpointSpec, DapLaunchConfig, DapSession, DapState};

const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

const MOCK_DAP_PY: &str = r#"
import json, sys

def read_msg():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b'\r\n', b'\n'):
            break
        k, v = line.decode('utf-8').split(':', 1)
        headers[k.strip().lower()] = v.strip()
    length = int(headers['content-length'])
    body = sys.stdin.buffer.read(length)
    if len(body) < length:
        return None
    return json.loads(body.decode('utf-8'))

def send_msg(obj):
    data = json.dumps(obj).encode('utf-8')
    sys.stdout.buffer.write(f'Content-Length: {len(data)}\r\n\r\n'.encode('ascii'))
    sys.stdout.buffer.write(data)
    sys.stdout.buffer.flush()

seq = 1
while True:
    msg = read_msg()
    if msg is None:
        break
    cmd = msg.get('command')
    req_seq = msg.get('seq')
    args = msg.get('arguments') or {}
    body = {}
    if cmd in ('continue', 'next', 'stepIn', 'stepOut') and args.get('threadId') in (2, 3):
        event = 'stopped' if args['threadId'] == 2 else 'terminated'
        send_msg({'seq': seq, 'type': 'event', 'event': event, 'body': {'threadId': args['threadId']}})
        seq += 1
    if cmd == 'setBreakpoints':
        bps = []
        for i, b in enumerate(args['breakpoints']):
            bp = {'id': i + 1, 'verified': True, 'line': b['line']}
            if b.get('condition'):
                bp['message'] = 'condition:' + b['condition']
            if b.get('logMessage'):
                bp['message'] = 'log:' + b['logMessage']
            bps.append(bp)
        body = {'breakpoints': bps}
    elif cmd == 'threads':
        body = {'threads': [{'id': 1, 'name': 'main'}]}
    send_msg({'seq': seq, 'type': 'response', 'request_seq': req_seq, 'success': True, 'command': cmd, 'body': body})
    seq += 1
    if cmd == 'launch':
        send_msg({'seq': seq, 'type': 'event', 'event': 'stopped', 'body': {'reason': 'entry'}})
        seq += 1
    elif cmd == 'continue' and args.get('threadId') == 1:
        send_msg({'seq': seq, 'type': 'event', 'event': 'continued', 'body': {'allThreadsContinued': True}})
        seq += 1
    elif cmd == 'pause':
        send_msg({'seq': seq, 'type': 'event', 'event': 'stopped', 'body': {'reason': 'pause'}})
        seq += 1
    elif cmd == 'disconnect':
        break
"#;

async fn next_event_of(session: &DapSession, expected: &str) {
    let event = tokio::time::timeout(Duration::from_secs(3), session.next_event())
        .await
        .expect("event timeout")
        .expect("event missing");
    assert_eq!(event.event, expected, "unexpected event body: {}", event.body);
}

#[tokio::test]
async fn dap_live_controls_and_conditional_breakpoints() {
    let session =
        DapSession::spawn(PYTHON, &["-I", "-S", "-u", "-c", MOCK_DAP_PY]).expect("spawn mock dap");
    session.initialize().await.expect("initialize");
    assert_eq!(session.state().await, DapState::Ready);

    // Conditional + logpoint breakpoints round-trip through setBreakpoints.
    let specs = vec![
        DapBreakpointSpec::new(3).with_condition("x > 1"),
        DapBreakpointSpec::new(7).with_hit_condition(">= 3"),
        DapBreakpointSpec::new(9).with_log_message("hit {x}"),
    ];
    let bps = session
        .set_breakpoints_spec(&PathBuf::from("/tmp/main.rs"), &specs)
        .await
        .expect("setBreakpoints with conditions");
    assert_eq!(bps.len(), 3);
    assert!(bps.iter().all(|bp| bp.verified));
    assert_eq!(bps[0].line, 3);
    assert_eq!(bps[0].message.as_deref(), Some("condition:x > 1"));
    assert_eq!(bps[2].message.as_deref(), Some("log:hit {x}"));

    // Legacy line-only callers keep working unchanged.
    let plain = session
        .set_breakpoints(&PathBuf::from("/tmp/main.rs"), &[3, 7])
        .await
        .expect("legacy setBreakpoints");
    assert_eq!(plain.len(), 2);
    assert_eq!(plain[1].line, 7);
    assert_eq!(plain[0].message, None);

    session
        .launch(&DapLaunchConfig {
            name: "Run".into(),
            program: PathBuf::from("/tmp/bin"),
            args: vec![],
            cwd: None,
            stop_on_entry: true,
            env: vec![],
        })
        .await
        .expect("launch");
    // The adapter sends the launch response and entry stop back to back.
    // The reader can dispatch both before the launch future resumes.
    next_event_of(&session, "stopped").await;
    assert_eq!(session.state().await, DapState::Stopped);

    let threads = session.threads().await.expect("threads");
    assert_eq!(threads.len(), 1);
    let thread_id = threads[0].id;

    // Continue resumes and flips state to Running via response + event.
    session.continue_exec(thread_id).await.expect("continue");
    assert_eq!(session.state().await, DapState::Running);
    next_event_of(&session, "continued").await;
    assert_eq!(session.state().await, DapState::Running);

    // Step controls issue their DAP requests successfully.
    session.step_over(thread_id).await.expect("stepOver");
    session.next(thread_id).await.expect("next alias");
    session.step_in(thread_id).await.expect("stepIn");
    session.step_out(thread_id).await.expect("stepOut");

    // Pause stops the debuggee; the adapter's stopped event drives state.
    session.pause(thread_id).await.expect("pause");
    next_event_of(&session, "stopped").await;
    assert_eq!(session.state().await, DapState::Stopped);

    session.shutdown().await.expect("shutdown");
    assert_eq!(session.state().await, DapState::Terminated);
}

#[tokio::test]
async fn resume_responses_preserve_newer_events_and_handle_missing_continued() {
    let session = DapSession::spawn(PYTHON, &["-I", "-S", "-u", "-c", MOCK_DAP_PY]).expect("spawn");
    session.initialize().await.expect("initialize");
    session.pause(1).await.expect("pause");
    next_event_of(&session, "stopped").await;

    // A second stop can arrive before the request returns. Its state equals
    // the original state, so comparing only the enum would miss this change.
    session.continue_exec(2).await.expect("continue");
    next_event_of(&session, "stopped").await;
    assert_eq!(session.state().await, DapState::Stopped);

    // Some adapters omit continued when the request itself implies a resume.
    session.step_over(1).await.expect("step over");
    assert_eq!(session.state().await, DapState::Running);
    session.step_in(2).await.expect("step in");
    next_event_of(&session, "stopped").await;
    assert_eq!(session.state().await, DapState::Stopped);
    session.step_out(1).await.expect("step out");
    assert_eq!(session.state().await, DapState::Running);

    session.continue_exec(3).await.expect("continue");
    next_event_of(&session, "terminated").await;
    assert_eq!(session.state().await, DapState::Terminated);
    session.shutdown().await.expect("shutdown");
}
