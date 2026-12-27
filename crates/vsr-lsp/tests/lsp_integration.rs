use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;
use tracing::{Event, Instrument, Subscriber};
use tracing_subscriber::{
    layer::{Context, SubscriberExt},
    registry::LookupSpan,
    Layer, Registry,
};
use vsr_core::{DiagnosticSeverity, LanguageId, Position};
use vsr_lsp::{DapLaunchConfig, DapSession, DapState, LspClient, LspStatus, ShutdownOutcome};

const MOCK_LSP_PY: &str = r#"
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

mode = sys.argv[1] if len(sys.argv) > 1 else 'normal'

while True:
    msg = read_msg()
    if msg is None:
        # Exits cleanly on stdin EOF in normal mode.
        break
    method = msg.get('method')
    msg_id = msg.get('id')
    if method == 'initialize':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': {'capabilities': {'hoverProvider': True}}})
    elif method == 'textDocument/didOpen':
        uri = msg['params']['textDocument']['uri']
        send_msg({
            'jsonrpc': '2.0',
            'method': 'textDocument/publishDiagnostics',
            'params': {
                'uri': uri,
                'diagnostics': [{
                    'range': {'start': {'line': 0, 'character': 0}, 'end': {'line': 0, 'character': 5}},
                    'severity': 2,
                    'code': 'W001',
                    'source': 'mock-lsp',
                    'message': 'mock warning'
                }]
            }
        })
    elif method == 'textDocument/hover':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': {'contents': {'kind': 'markdown', 'value': 'mock hover docs'}}})
    elif method == 'textDocument/completion':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': {'isIncomplete': False, 'items': [{'label': 'mock_fn'}]}})
    elif method == 'textDocument/definition':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': [{'uri': 'file:///tmp/def.rs', 'range': {'start': {'line': 2, 'character': 0}, 'end': {'line': 2, 'character': 4}}}]})
    elif method == 'shutdown':
        if mode == 'hang':
            import time
            time.sleep(30)
        else:
            send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': None})
    elif method == 'exit':
        break
"#;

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
    body = {}
    if cmd == 'setBreakpoints':
        bps = [{'id': i + 1, 'verified': True, 'line': b['line']} for i, b in enumerate(msg['arguments']['breakpoints'])]
        body = {'breakpoints': bps}
    elif cmd == 'threads':
        body = {'threads': [{'id': 1, 'name': 'main'}]}
    elif cmd == 'stackTrace':
        body = {'stackFrames': [{'id': 10, 'name': 'main', 'line': 3, 'column': 1}]}
    send_msg({'seq': seq, 'type': 'response', 'request_seq': req_seq, 'success': True, 'command': cmd, 'body': body})
    seq += 1
    if cmd == 'launch':
        send_msg({'seq': seq, 'type': 'event', 'event': 'stopped', 'body': {'reason': 'entry'}})
        seq += 1
    if cmd == 'disconnect':
        break
"#;

#[tokio::test]
async fn lsp_roundtrip_diagnostics_and_graceful_eof_shutdown() {
    let client = LspClient::spawn("python3", &["-u", "-c", MOCK_LSP_PY, "normal"], "file:///tmp")
        .expect("spawn mock lsp");
    let caps = client.initialize().await.expect("initialize");
    assert_eq!(caps["capabilities"]["hoverProvider"], true);
    assert_eq!(client.status(), LspStatus::Ready);

    let mut diag_rx = client.diagnostics_receiver();
    let uri = "file:///tmp/main.rs";
    client.did_open(uri, LanguageId::Rust, 1, "fn main() {}").await.expect("did_open");

    tokio::time::timeout(Duration::from_secs(3), diag_rx.changed())
        .await
        .expect("diag timeout")
        .expect("diag changed");
    let diags = client.diagnostics_for(uri);
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].severity, DiagnosticSeverity::Warning);
    assert_eq!(diags[0].message, "mock warning");

    let hover = client.hover(uri, Position::new(0, 1)).await.expect("hover").expect("some hover");
    assert_eq!(hover.contents, "mock hover docs");

    let items = client.completion(uri, Position::new(0, 2)).await.expect("completion");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, "mock_fn");

    let locs = client.goto_definition(uri, Position::new(0, 0)).await.expect("definition");
    assert_eq!(locs.len(), 1);
    assert_eq!(locs[0].uri, "file:///tmp/def.rs");

    let outcome = client.shutdown().await.expect("shutdown");
    assert_eq!(outcome, ShutdownOutcome::ExitedGracefully { exit_code: Some(0) });
    assert_eq!(client.status(), LspStatus::Stopped);
}

#[tokio::test]
async fn lsp_shutdown_escalates_to_kill_and_reaps_hanging_child() {
    let client = LspClient::spawn("python3", &["-u", "-c", MOCK_LSP_PY, "hang"], "file:///tmp")
        .expect("spawn hanging mock lsp");
    let _ = client.initialize().await.expect("initialize");

    let outcome = client
        .shutdown_with_timeout(Duration::from_millis(120), Duration::from_secs(3))
        .await
        .expect("shutdown timeout cleanup");
    assert!(matches!(outcome, ShutdownOutcome::KilledAfterTimeout { .. }), "got {outcome:?}");
    assert_eq!(client.status(), LspStatus::Stopped);
}

#[tokio::test]
async fn dap_session_roundtrip_reuses_framing_codec() {
    let session = DapSession::spawn("python3", &["-u", "-c", MOCK_DAP_PY]).expect("spawn mock dap");
    session.initialize().await.expect("dap init");
    assert_eq!(session.state().await, DapState::Ready);

    let bps = session
        .set_breakpoints(&PathBuf::from("/tmp/main.rs"), &[3, 7])
        .await
        .expect("setBreakpoints");
    assert_eq!(bps.len(), 2);
    assert!(bps[0].verified);
    assert_eq!(bps[1].line, 7);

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

    let event = tokio::time::timeout(Duration::from_secs(3), session.next_event())
        .await
        .expect("event timeout")
        .expect("stopped event");
    assert_eq!(event.event, "stopped");

    let threads = session.threads().await.expect("threads");
    assert_eq!(threads.len(), 1);
    let frames = session.stack_trace(1).await.expect("stackTrace");
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].name, "main");

    session.shutdown().await.expect("dap shutdown");
    assert_eq!(session.state().await, DapState::Terminated);
}

type SpanEvents = Arc<Mutex<Vec<(&'static str, Option<&'static str>)>>>;

struct CaptureLayer(SpanEvents);

impl<S> Layer<S> for CaptureLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let target = event.metadata().target();
        if target.starts_with("vsr_span_test.") {
            let parent = ctx.event_span(event).map(|s| s.metadata().name());
            self.0.lock().expect("lock").push((target, parent));
        }
    }
}

#[test]
fn instrumented_async_span_does_not_leak_across_await() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let subscriber = Registry::default().with(CaptureLayer(Arc::clone(&events)));
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("rt");

    tracing::subscriber::with_default(subscriber, || {
        runtime.block_on(async {
            let req_span = tracing::info_span!(parent: None, "lsp_request_test");
            let (release, wait) = oneshot::channel::<()>();

            let req_fut = async {
                tracing::info!(target: "vsr_span_test.begin", "begin");
                let _ = wait.await;
                tracing::info!(target: "vsr_span_test.end", "end");
            }
            .instrument(req_span);

            let other_fut = async {
                tracing::info!(target: "vsr_span_test.other", "other");
                let _ = release.send(());
            };

            tokio::join!(biased; req_fut, other_fut);
        });
    });

    let recorded = events.lock().expect("lock").clone();
    assert_eq!(
        recorded,
        vec![
            ("vsr_span_test.begin", Some("lsp_request_test")),
            ("vsr_span_test.other", None),
            ("vsr_span_test.end", Some("lsp_request_test")),
        ]
    );
}
