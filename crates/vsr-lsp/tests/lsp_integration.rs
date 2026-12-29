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
use vsr_core::{DiagnosticSeverity, LanguageId, Position, Range, TextEdit};
use vsr_lsp::{
    discover_debug_adapters, extract_hover_text, DapLaunchConfig, DapSession, DapState, LspClient,
    LspStatus, ShutdownOutcome, TextDocumentSyncKind,
};

const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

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
        assert msg['params']['capabilities']['workspace']['workspaceFolders'] is True
        folders = msg['params'].get('workspaceFolders')
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': {'capabilities': {
            'workspace': {'workspaceFolders': {'supported': {'multi':True, 'single':False, 'broken':'true'}.get(mode)}},
            'hoverProvider': True, 'textDocumentSync': 2,
            'signatureHelpProvider': {'triggerCharacters': ['(', 'λ', 'xy', None], 'retriggerCharacters': [',']}
        }}})
    elif method == 'test/folders':
        send_msg({'jsonrpc':'2.0','id':'read-folders','method':'workspace/workspaceFolders'})
        reply = read_msg()
        assert reply == {'jsonrpc':'2.0','id':'read-folders','result':folders}
        send_msg({'jsonrpc':'2.0','id':msg_id,'result':reply['result']})
    elif method == 'test/reverseRequests':
        # The server's request ID may overlap a client request still in flight.
        send_msg([msg_id])
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'params': {'items': [{}] * 4097},
                  'method': 'workspace/configuration'})
        reply = read_msg()
        assert reply['id'] == msg_id and reply['error']['code'] == -32602
        assert 'result' not in reply
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'method': 'workspace/configuration',
                  'params': {'items': [{'section': 'a'}, {'section': 'b'}]}})
        assert read_msg() == {'jsonrpc': '2.0', 'id': msg_id, 'result': [None, None]}
        send_msg({'jsonrpc': '2.0', 'id': 'reverse', 'method': 'unknown/extension'})
        reply = read_msg()
        assert reply['id'] == 'reverse' and reply['error']['code'] == -32601
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': True})
    elif method == 'textDocument/didChange':
        # Echo incremental edit count via publishDiagnostics message
        pass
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
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': {'contents': {'kind': 'markdown', 'value': 'mock hover docs   \r\n\r\n\r\nmore'}}})
    elif method == 'textDocument/completion':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': {'isIncomplete': False, 'items': [{'label': 'mock_fn'}]}})
    elif method == 'textDocument/definition':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': [{'uri': 'file:///tmp/def.rs', 'range': {'start': {'line': 2, 'character': 0}, 'end': {'line': 2, 'character': 4}}}]})
    elif method == 'textDocument/formatting':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': [{'range': {'start': {'line': 0, 'character': 0}, 'end': {'line': 0, 'character': 12}}, 'newText': 'fn main() {}\n'}]})
    elif method == 'textDocument/signatureHelp':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': {'activeSignature': 0, 'activeParameter': 0, 'signatures': [{'label': 'fn greet(name: &str)', 'parameters': [{'label': 'name: &str'}]}]}})
    elif method == 'textDocument/references':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': [{'uri': 'file:///tmp/main.rs', 'range': {'start': {'line': 0, 'character': 3}, 'end': {'line': 0, 'character': 7}}}]})
    elif method == 'textDocument/rename':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': {'changes': {'file:///tmp/main.rs': [{'range': {'start': {'line': 0, 'character': 3}, 'end': {'line': 0, 'character': 7}}, 'newText': 'entry'}]}}})
    elif method == 'textDocument/codeAction':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': [{'title': 'Fix warning', 'kind': 'quickfix', 'isPreferred': True}]})
    elif method == 'textDocument/documentSymbol':
        send_msg({'jsonrpc': '2.0', 'id': msg_id, 'result': [{'name': 'main', 'kind': 12, 'range': {'start': {'line': 0, 'character': 0}, 'end': {'line': 0, 'character': 12}}, 'selectionRange': {'start': {'line': 0, 'character': 3}, 'end': {'line': 0, 'character': 7}}, 'children': []}]})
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
    elif cmd == 'scopes':
        body = {'scopes': [{'name': 'Locals', 'variablesReference': 100, 'expensive': False}]}
    elif cmd == 'variables':
        body = {'variables': [{'name': 'x', 'value': '42', 'type': 'i32', 'variablesReference': 0}]}
    elif cmd == 'evaluate':
        expr = msg['arguments']['expression']
        body = {'result': f'eval:{expr}', 'type': 'str', 'variablesReference': 0}
    send_msg({'seq': seq, 'type': 'response', 'request_seq': req_seq, 'success': True, 'command': cmd, 'body': body})
    seq += 1
    if cmd == 'launch':
        send_msg({'seq': seq, 'type': 'event', 'event': 'stopped', 'body': {'reason': 'entry'}})
        seq += 1
    if cmd == 'disconnect':
        break
"#;

#[tokio::test]
async fn folder_capabilities_and_reverse_request_follow_each_initialize() {
    let roots = [("file:///a%20b".into(), "Файлы".into()), ("file:///z".into(), "Other".into())];
    for (mode, count) in [("multi", 2), ("single", 1), ("broken", 2), ("none", 0)] {
        let client =
            LspClient::spawn(PYTHON, &["-I", "-S", "-u", "-c", MOCK_LSP_PY, mode], "file:///a%20b")
                .expect("spawn");
        assert!(!client.supports_workspace_folders());
        client.initialize_with_folders(&roots[..count]).await.expect("initialize");
        assert_eq!(client.supports_workspace_folders(), mode == "multi");
        let reply = client
            .request("test/folders", serde_json::Value::Null, Duration::from_secs(3))
            .await
            .expect("folders");
        let expected = if count == 0 {
            serde_json::Value::Null
        } else {
            serde_json::Value::Array(
                roots[..count]
                    .iter()
                    .map(|(uri, name)| serde_json::json!({"uri":uri,"name":name}))
                    .collect(),
            )
        };
        assert_eq!(reply, expected);
        client.shutdown().await.expect("shutdown");
    }
}

#[tokio::test]
async fn lsp_replies_to_server_requests_while_waiting_for_a_response() {
    let client = LspClient::spawn(PYTHON, &["-I", "-S", "-u", "-c", MOCK_LSP_PY], "file:///tmp")
        .expect("spawn mock lsp");
    client.initialize().await.expect("initialize");
    let result = client
        .request("test/reverseRequests", serde_json::Value::Null, Duration::from_secs(2))
        .await
        .expect("server received both replies");
    assert_eq!(result, true);
    client.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn lsp_roundtrip_diagnostics_and_graceful_eof_shutdown() {
    let client =
        LspClient::spawn(PYTHON, &["-I", "-S", "-u", "-c", MOCK_LSP_PY, "normal"], "file:///tmp")
            .expect("spawn mock lsp");
    let caps = client.initialize().await.expect("initialize");
    assert_eq!(caps["capabilities"]["hoverProvider"], true);
    assert_eq!(client.status(), LspStatus::Ready);
    assert_eq!(client.sync_kind(), TextDocumentSyncKind::Incremental);

    let mut diag_rx = client.diagnostics_receiver();
    let uri = "file:///tmp/main.rs";
    client.did_open(uri, LanguageId::Rust, 1, "fn main() {}").await.expect("did_open");
    client
        .did_change_incremental(
            uri,
            2,
            &[TextEdit::new(Range::new(Position::new(0, 11), Position::new(0, 11)), " ")],
        )
        .await
        .expect("did_change_incremental");

    tokio::time::timeout(Duration::from_secs(3), diag_rx.changed())
        .await
        .expect("diag timeout")
        .expect("diag changed");
    let diags = client.diagnostics_for(uri);
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].severity, DiagnosticSeverity::Warning);
    assert_eq!(diags[0].message, "mock warning");

    let hover = client.hover(uri, Position::new(0, 1)).await.expect("hover").expect("some hover");
    assert_eq!(extract_hover_text(&hover), "mock hover docs\n\nmore");

    let items = client.completion(uri, Position::new(0, 2)).await.expect("completion");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, "mock_fn");

    let locs = client.goto_definition(uri, Position::new(0, 0)).await.expect("definition");
    assert_eq!(locs.len(), 1);
    assert_eq!(locs[0].uri, "file:///tmp/def.rs");

    let fmt_edits = client.formatting(uri, 4, true).await.expect("formatting");
    assert_eq!(fmt_edits.len(), 1);
    assert_eq!(fmt_edits[0].new_text, "fn main() {}\n");

    assert!(client.triggers_signature_help('(', false));
    assert!(client.triggers_signature_help('λ', true));
    assert!(!client.triggers_signature_help('x', true));
    assert!(!client.triggers_signature_help(',', false));
    assert!(client.triggers_signature_help(',', true));
    let sig = client
        .signature_help(uri, Position::new(0, 8))
        .await
        .expect("signature_help")
        .expect("some sig");
    assert_eq!(sig.signatures[0].label, "fn greet(name: &str)");

    let refs = client.references(uri, Position::new(0, 3), true).await.expect("references");
    assert_eq!(refs.len(), 1);

    let rename = client
        .rename(uri, Position::new(0, 3), "entry")
        .await
        .expect("rename")
        .expect("some workspace edit");
    assert_eq!(rename.changes[uri][0].new_text, "entry");

    let actions = client
        .code_action(uri, Range::new(Position::new(0, 0), Position::new(0, 5)), &diags)
        .await
        .expect("code_action");
    assert_eq!(actions.len(), 1);
    assert!(actions[0].is_preferred);
    assert_eq!(actions[0].title, "Fix warning");

    let symbols = client.document_symbol(uri).await.expect("document_symbol");
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0].name, "main");

    let outcome = client.shutdown().await.expect("shutdown");
    assert_eq!(outcome, ShutdownOutcome::ExitedGracefully { exit_code: Some(0) });
    assert_eq!(client.status(), LspStatus::Stopped);
}

#[tokio::test]
async fn lsp_shutdown_escalates_to_kill_and_reaps_hanging_child() {
    let client =
        LspClient::spawn(PYTHON, &["-I", "-S", "-u", "-c", MOCK_LSP_PY, "hang"], "file:///tmp")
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
    let session =
        DapSession::spawn(PYTHON, &["-I", "-S", "-u", "-c", MOCK_DAP_PY]).expect("spawn mock dap");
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

    let scopes = session.scopes(10).await.expect("scopes");
    assert_eq!(scopes.len(), 1);
    assert_eq!(scopes[0].name, "Locals");

    let vars = session.variables(100).await.expect("variables");
    assert_eq!(vars.len(), 1);
    assert_eq!(vars[0].name, "x");
    assert_eq!(vars[0].value, "42");

    let eval = session.evaluate("x + 1", Some(10), Some("repl")).await.expect("evaluate");
    assert_eq!(eval.result, "eval:x + 1");

    let adapters = discover_debug_adapters();
    assert!(adapters.iter().any(|a| a.spec.id == "codelldb"));
    assert!(adapters.iter().any(|a| a.spec.id == "lldb-dap"));
    assert!(adapters.iter().any(|a| a.spec.id == "debugpy"));
    assert!(adapters.iter().any(|a| a.spec.id == "dlv"));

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
