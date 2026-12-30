//! Exercise races through the application's real UI queue using temporary workspaces.
use super::*;
pub(super) mod folders;
mod hints;
use crate::LogBuffer;
use std::fs;
use std::time::{Duration, Instant};
use vsr_core::{AppPaths, DiagnosticSeverity};

pub(super) fn workspace() -> (tempfile::TempDir, VsrAppState, PathBuf, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let a = root.join("alpha");
    let b = root.join("beta");
    for project in [&a, &b] {
        fs::create_dir(project).unwrap();
        fs::write(project.join("test.txt"), "hello").unwrap();
    }
    let file = root.join("sample.code-workspace");
    fs::write(&file, r#"{"folders":[{"path":"alpha"},{"path":"beta"}]}"#).unwrap();
    let paths =
        AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"));
    let state = VsrAppState::new_with_paths(Some(file), LogBuffer::default(), paths).unwrap();
    (temp, state, a, b)
}

fn launch(state: &mut VsrAppState, language: LanguageId) -> LspSession {
    state.lsp_host.sessions.insert((language, 0), Arc::new(()));
    state.lsp_host.session(language).unwrap()
}

fn diagnostic(source: &str) -> Diagnostic {
    Diagnostic::new(Range::empty_at(Position::zero()), DiagnosticSeverity::Warning, "changed")
        .with_source(source)
}

fn send(state: &VsrAppState, message: AsyncMessage) {
    state.async_tx.send(message).unwrap();
}

fn formatting(state: &VsrAppState, session: &LspSession) -> AsyncMessage {
    let doc = state.active_doc().unwrap();
    AsyncMessage::LspFormattingReady {
        session: session.clone(),
        path: doc.path.clone().unwrap(),
        document_id: doc.id,
        document_version: doc.version,
        edits: vec![TextEdit::insert(Position::zero(), "formatted ")],
    }
}

#[test]
fn renamed_root_rejects_queued_messages_and_keeps_other_diagnostics() {
    let (_temp, mut state, a, b) = workspace();
    let path = b.join("test.txt");
    state.open_file(&path).unwrap();
    let lang = LanguageId::PlainText;
    let old = launch(&mut state, lang);
    state.workspace_diagnostics.insert(path.clone(), vec![diagnostic("VSRustium Test Explorer")]);
    let updates = vec![(path.clone(), vec![diagnostic("server")])];
    send(
        &state,
        AsyncMessage::LspDiagnosticsBatch { session: old.clone(), updates: updates.clone() },
    );
    state.drain_async_messages();
    assert_eq!(state.active_doc().unwrap().diagnostics.len(), 2);
    state.request_document_symbols().unwrap();
    assert!(!state.pending_lsp_requests.is_empty());
    for message in [
        AsyncMessage::LspStateChanged {
            session: old.clone(),
            state: LspServerState::Failed { error: "old exit".to_owned() },
        },
        AsyncMessage::LspDiagnosticsBatch { session: old.clone(), updates },
        AsyncMessage::LspHoverReady {
            session: old.clone(),
            path: path.clone(),
            pos: Position::zero(),
            text: "old".to_owned(),
        },
        AsyncMessage::LspCompletionReady {
            pos: Position::zero(),
            version: 0,
            session: old.clone(),
            path: path.clone(),
            items: vec![],
        },
        AsyncMessage::LspGotoDefReady {
            session: old.clone(),
            request_id: 1,
            path: path.clone(),
            result: Ok(vec![LspLocation {
                uri: path_to_file_uri(&a.join("test.txt")),
                range: Range::empty_at(Position::zero()),
            }]),
        },
        formatting(&state, &old),
    ] {
        send(&state, message);
    }

    state.reset_lsp_folders();
    assert!(old.token.upgrade().is_some(), "same folders must preserve the live session");
    state.rename_workspace_folder(&b, "Backend").unwrap();
    assert!(old.token.upgrade().is_none());
    let current = launch(&mut state, lang);
    state.drain_async_messages();
    assert!(state.lsp_host.tracks(&path, lang));
    assert_eq!(state.lsp_host.folders[1].1, "Backend");
    assert!(current.token.upgrade().is_some());
    assert!(!state.lsp_picker_open());
    assert!(state.pending_lsp_requests.is_empty());
    assert!(state.hover_popup.is_none());
    assert!(!state.completion_popup.open);
    assert_eq!(state.active_doc().unwrap().path.as_ref(), Some(&path));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "hello");
    assert_eq!(state.active_doc().unwrap().diagnostics, [diagnostic("VSRustium Test Explorer")]);
}

#[test]
fn late_ready_shuts_down_the_old_process_instead_of_registering_it() {
    let (_temp, mut state, a, b) = workspace();
    let lang = LanguageId::PlainText;
    let session = launch(&mut state, lang);
    // The mock exits as soon as it sees the shutdown request header.
    let client = {
        let _guard = state.runtime.enter();
        let python = if cfg!(windows) { "python" } else { "python3" };
        Arc::new(
            LspClient::spawn(
                python,
                &["-I", "-S", "-u", "-c", "import sys; sys.stdin.buffer.readline()"],
                path_to_file_uri(&a),
            )
            .unwrap(),
        )
    };
    send(
        &state,
        AsyncMessage::LspClientReady {
            session,
            server_name: "late".to_owned(),
            client: Arc::clone(&client),
        },
    );
    state.rename_workspace_folder(&b, "Backend").unwrap();
    let replacement = launch(&mut state, lang);
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
    assert!(state.lsp_host.client(lang).is_none());
    assert!(replacement.token.upgrade().is_some());
}

#[test]
fn removed_roots_are_not_replayed_to_the_new_server() {
    let (_temp, mut state, a, b) = workspace();
    let first = a.join("test.txt");
    let second = b.join("test.txt");
    state.open_file(&first).unwrap();
    state.open_file(&second).unwrap();
    let lang = LanguageId::PlainText;
    let old = launch(&mut state, lang);
    state.remove_folder(&a);
    assert!(old.token.upgrade().is_none());
    assert_eq!(state.lsp_host.root_path.as_ref(), Some(&b));
    assert!(state.lsp_host.tracks(&second, lang));
    assert!(!state.lsp_host.tracks(&first, lang));
    state.open_folder(&a);
    assert!(state.lsp_host.tracks(&first, lang));
    assert!(!state.lsp_host.tracks(&second, lang));
    state.lsp_host.shutdown_all();
    assert!(!state.lsp_host.tracks(&first, lang));
}

#[test]
fn disconnect_only_drops_the_failed_server_and_allows_another_launch() {
    let (_temp, mut state, a, b) = workspace();
    let first = a.join("test.txt");
    let second = b.join("test.txt");
    state.open_file(&first).unwrap();
    state.open_file(&second).unwrap();
    let rust = launch(&mut state, LanguageId::Rust);
    let go = launch(&mut state, LanguageId::Go);
    for (session, path) in [(&rust, &first), (&go, &second)] {
        send(
            &state,
            AsyncMessage::LspDiagnosticsBatch {
                session: session.clone(),
                updates: vec![(path.clone(), vec![diagnostic("server")])],
            },
        );
    }
    send(
        &state,
        AsyncMessage::LspStateChanged {
            session: rust.clone(),
            state: LspServerState::Failed { error: "server stopped".into() },
        },
    );
    state.drain_async_messages();
    assert!(!state.workspace_diagnostics.contains_key(&first));
    assert_eq!(state.workspace_diagnostics[&second].len(), 1);
    assert!(rust.token.upgrade().is_none());
    assert!(go.token.upgrade().is_some());
    let retry = launch(&mut state, LanguageId::Rust);
    send(
        &state,
        AsyncMessage::LspStateChanged { session: retry.clone(), state: LspServerState::Starting },
    );
    send(&state, AsyncMessage::LspStateChanged { session: rust, state: LspServerState::Stopped });
    state.drain_async_messages();
    assert_eq!(state.lsp_states[&LanguageId::Rust], LspServerState::Starting);
    assert!(retry.token.upgrade().is_some());
}

#[test]
fn formatting_must_match_version_and_tab_identity() {
    let (_temp, mut state, a, _) = workspace();
    let file = a.join("test.txt");
    let id = state.open_file(&file).unwrap();
    let session = launch(&mut state, LanguageId::PlainText);
    let first = formatting(&state, &session);
    send(&state, formatting(&state, &session));
    state.active_doc_mut().unwrap().insert_text("edit ");
    state.drain_async_messages();
    assert_eq!(state.active_doc().unwrap().buffer.text(), "edit hello");
    let request_id = state.request_document_symbols().unwrap();
    state.close_tab(id);
    assert!(!state.pending_lsp_requests.contains_key(&request_id));
    state.open_file(&file).unwrap();
    send(&state, first);
    state.drain_async_messages();
    assert_eq!(state.active_doc().unwrap().buffer.text(), "hello");
    send(&state, formatting(&state, &session));
    state.drain_async_messages();
    assert_eq!(state.active_doc().unwrap().buffer.text(), "formatted hello");
}

#[test]
fn save_as_rebinds_the_document_only_after_a_successful_write() {
    let (_temp, mut state, a, b) = workspace();
    let lang = LanguageId::PlainText;
    let file = a.join("test.txt");
    let id = state.open_file(&file).unwrap();
    assert!(!state.save_tab_as(id, file.join("impossible.txt")));
    assert!(state.lsp_host.tracks(&file, lang));
    let dest = b.join("other.txt");
    assert!(state.save_tab_as(id, dest.clone()));
    assert!(!state.lsp_host.tracks(&file, lang));
    assert!(state.lsp_host.tracks(&dest, lang));
}

fn wait_for(state: &mut VsrAppState, condition: impl Fn(&VsrAppState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        state.drain_async_messages();
        if condition(state) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "server state: {:?}, symbols: {:?}",
            state.active_doc().and_then(|d| state.server_for_document(d)),
            state.document_symbol_picker
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn await_highlights(
    state: &mut VsrAppState,
    palette: &crate::theme::ThemePalette,
) -> semantic::Highlights {
    let deadline = Instant::now() + Duration::from_secs(20);
    let ctx = egui::Context::default();
    let doc = state.active_doc().unwrap().clone();
    let client = state
        .lsp_host
        .document_client(doc.path.as_deref().unwrap(), doc.language)
        .expect("initialized language server");
    assert!(client.semantic_legend().is_some(), "server did not advertise semantic tokens");
    loop {
        state.drain_async_messages();
        let result = state.lsp_host.semantic_tokens(&doc, palette, &ctx);
        if result.request_id != 0 {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "no semantic tokens: {:?}, revision {}",
            client.status(),
            client.semantic_revision()
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn attach_mock_server(state: &mut VsrAppState, root: &Path, mode: &str) -> Arc<LspClient> {
    const SERVER: &str = r#"
import json, sys

def read():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line: sys.exit()
        if not line.strip(): break
        key, value = line.split(b':', 1)
        headers[key.lower()] = value
    return json.loads(sys.stdin.buffer.read(int(headers[b'content-length'])))

def send(**params):
    body = json.dumps(dict(jsonrpc='2.0', **params)).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n' % len(body) + body)
    sys.stdout.buffer.flush()

mode = sys.argv[1]
count = 0
while True:
    msg = read()
    if mode.startswith('inlay') and 'method' not in msg:
        # Echo the response to a server-initiated capability request. didOpen
        # and hint requests may arrive before the client's reply.
        send(id=msg['id'], result=msg)
        continue
    method = msg['method']
    if method == 'initialize':
        caps = msg['params']['capabilities']
        assert caps['general']['positionEncodings'] == ['utf-16']
        assert caps['textDocument']['semanticTokens']['requests']['full'] == dict(delta=True)
        assert caps['textDocument']['semanticTokens']['requests']['range'] is True
        assert caps['workspace']['semanticTokens']['refreshSupport']
        if mode == 'journal':
            changes = []
            send(id=msg['id'], result=dict(capabilities=dict(textDocumentSync=2)))
            continue
        if mode.startswith('inlay'):
            if mode == 'inlay-status':
                assert caps['experimental']['serverStatusNotification'] is True
            assert caps['general']['staleRequestSupport'] == dict(
                cancel=False, retryOnContentModified=['textDocument/inlayHint'])
            assert caps['workspace']['inlayHint']['refreshSupport']
            assert caps['textDocument']['inlayHint'] == dict(dynamicRegistration=True)
            assert caps['textDocument']['filters'] == dict(relativePatternSupport=True)
            provider = dict(textDocumentSync=1)
            if mode != 'inlay-dynamic': provider['inlayHintProvider'] = {}
            if mode == 'inlay-named':
                provider['inlayHintProvider'] = dict(
                    id='initial', documentSelector=[dict(language='plaintext', scheme='file')])
            if mode == 'inlay-utf8': provider['positionEncoding'] = 'utf-8'
            send(id=msg['id'], result=dict(capabilities=provider))
            continue
        legend = dict(tokenTypes=['type','variable'], tokenModifiers=['unsafe','readonly'])
        provider = dict(legend=legend)
        if mode != 'range': provider['full'] = dict(delta=True)
        if mode != 'full': provider['range'] = {}
        send(id=msg['id'], result=dict(capabilities=dict(semanticTokensProvider=provider, textDocumentSync=1)))
    elif method == 'textDocument/didOpen':
        doc = msg['params']['textDocument']
        text, uri = doc['text'], doc['uri']
        assert text == 'hello'
    elif method == 'test/journal':
        send(id=msg['id'], result=changes)
    elif method == 'textDocument/didChange':
        if mode == 'journal':
            assert msg['params']['textDocument']['uri'] == uri
            changes.append(msg['params']['contentChanges'])
            continue
        text = msg['params']['contentChanges'][0]['text']
        assert text.startswith('a\r\n\U0001F600e\u0301foo')
    elif method == 'textDocument/inlayHint':
        assert mode.startswith('inlay')
        lines = text.split('\r\n')
        end = dict(line=len(lines)-1, character=len(lines[-1].encode('utf-16-le'))//2)
        expected = dict(start=dict(line=0, character=0), end=end)
        assert msg['params'] == dict(textDocument=dict(uri=uri), range=expected)
        count += 1
        if (mode == 'inlay-cold' and count == 1) or (mode == 'inlay-mixed' and count == 2):
            import time
            time.sleep(4.3)
            send(id=msg['id'], result=[dict(position=end, kind=1, label=': Late')])
        elif mode == 'inlay-busy' or (mode in ('inlay-reload', 'inlay-mixed') and count <= 3):
            send(id=msg['id'], error=dict(code=-32801, message='content modified'))
        elif mode == 'inlay-empty' or (mode == 'inlay-status' and count == 1):
            send(id=msg['id'], result=[])
        elif mode == 'inlay-invalid':
            send(id=msg['id'], error=dict(code=-32602, message='invalid parameters'))
        elif count == 1:
            delayed = msg['id']
        elif text == 'hello':
            send(id=msg['id'], result=[dict(position=end, kind=1, label=': New')])
        else:
            send(id=msg['id'], result=[
                dict(position=end, kind=1, label=[dict(value=': '),dict(value='u32')]),
                dict(position=dict(line=1,character=1), kind=2, label='split'),
                dict(position=dict(line=0,character=2), kind=2, label='crlf'),
                dict(position=dict(line=1,character=4), kind=2, label='width:'),
            ])
    elif method == 'test/serverStatus':
        send(method='experimental/serverStatus', params=msg['params'])
        send(id=msg['id'], result=count)
    elif method == 'test/inlayCapability':
        send(id=msg['id'], **msg['params'])
    elif method == 'test/inlayRelease':
        send(id=delayed, result=[dict(position=dict(line=0,character=5), kind=1, label=': Old')])
        send(id=msg['id'], result=count)
    elif method == 'test/inlayRefresh':
        send(method='workspace/inlayHint/refresh', id=msg['id'])
        assert read() == dict(jsonrpc='2.0', id=msg['id'], result=None)
        send(id=msg['id'], result=count)
    elif method == 'textDocument/semanticTokens/range':
        assert mode == 'range'
        lines = text.split('\r\n')
        end = dict(line=len(lines)-1, character=len(lines[-1].encode('utf-16-le'))//2)
        expected = dict(start=dict(line=0, character=0), end=end)
        assert msg['params'] == dict(textDocument=dict(uri=uri), range=expected)
        count += 1
        if count == 1:
            assert text == 'hello'
            delayed = msg['id']
        else:
            assert text != 'hello'
            send(id=msg['id'], result=dict(data=[1,4,3,1,2], resultId='range-only'))
    elif method == 'test/release':
        send(id=delayed, result=dict(data=[0,0,1,1,2]))
        send(id=msg['id'], result=count)
    elif method == 'textDocument/semanticTokens/full':
        assert mode != 'range'
        assert msg['params'] == dict(textDocument=dict(uri=uri))
        count += 1
        assert count in (1, 2, 5, 7, 9, 11)
        data = [0,0,5,1,2] if text == 'hello' else [1,4,3,1,2]
        send(id=msg['id'], result=dict(data=data, resultId=str(count)))
    elif method == 'textDocument/semanticTokens/full/delta':
        assert mode != 'range'
        assert msg['params'] == dict(textDocument=dict(uri=uri), previousResultId=str(count))
        count += 1
        if count == 3:
            edits = [dict(start=0, deleteCount=3, data=[1,4,3])]
        elif count == 4:
            edits = [dict(start=6, deleteCount=0)]  # past the previous stream
        elif count == 6:
            edits = [dict(start=1, deleteCount=1, data=[1])]  # inside a surrogate
        elif count == 8:
            send(id=msg['id'], error=dict(code=-32602, message='result expired'))
            continue
        elif count == 10:
            send(id=msg['id'], result=dict(data=[1,4,3,1,2]))  # no new resultId
            continue
        else:
            raise AssertionError(count)
        send(id=msg['id'], result=dict(edits=edits, resultId=str(count)))
    elif method == 'test/refresh':
        send(method='workspace/semanticTokens/refresh', id=msg['id'])
        assert read() == dict(jsonrpc='2.0', id=msg['id'], result=None)
        send(id=msg['id'], result=count)
    elif method == 'test/count':
        send(id=msg['id'], result=count)
    elif method == 'shutdown':
        send(id=msg['id'], result=None)
    elif method == 'exit':
        break
"#;
    state.open_file(&root.join("test.txt")).unwrap();
    let session = launch(state, LanguageId::PlainText);
    let runtime = Arc::clone(&state.runtime);
    let client = {
        let _guard = runtime.enter();
        let python = if cfg!(windows) { "python" } else { "python3" };
        Arc::new(
            LspClient::spawn(
                python,
                &["-I", "-S", "-u", "-c", SERVER, mode],
                path_to_file_uri(root),
            )
            .unwrap(),
        )
    };
    runtime.block_on(client.initialize()).unwrap();
    // An edit can land while initialization is in flight, before the tab paints.
    let doc = state.active_doc_mut().unwrap();
    doc.insert_text("!");
    assert!(doc.undo());
    assert!(doc.has_journal());
    send(
        state,
        AsyncMessage::LspClientReady {
            session,
            server_name: "semantic".into(),
            client: client.clone(),
        },
    );
    state.drain_async_messages();
    let reopened = state.active_doc().unwrap();
    assert!(!reopened.has_journal());
    assert!(reopened.has_pending_syntax_edits());
    client
}

#[test]
fn wire_line_breaks_replay_incremental_then_full_then_incremental_on_the_same_client() {
    use serde_json::json;
    use vsr_editor::{Cursor, EditGroup, EditOp};
    let (_temp, mut state, a, _) = workspace();
    let path = a.join("test.txt");
    let client = attach_mock_server(&mut state, &a, "journal");
    assert_eq!(client.sync_kind(), TextDocumentSyncKind::Incremental);
    let mut submit = |ops: Vec<EditOp>, full: bool| {
        let doc = state.active_doc_mut().unwrap();
        for op in ops {
            doc.apply_ops(vec![op], vec![Cursor::collapsed(0)], EditGroup::Command);
        }
        let version = doc.version as i32;
        let edits = journal_to_wire(doc.take_journal());
        let mut requested = false;
        state.lsp_host.did_change_lazy(&path, LanguageId::PlainText, version, edits, || {
            requested = true;
            state.active_doc().unwrap().buffer.text()
        });
        assert_eq!(requested, full);
    };
    // Two changes before the first frame flush. The emoji is two UTF-16
    // units, the following separator is one, and neither starts a wire row.
    submit(vec![EditOp::new(0, "hello", "😀\u{2028}a\r\nb"), EditOp::new(2, "a", "c")], false);
    // A valid first edit cannot be transmitted alone when the next one
    // splits CRLF. Process the entire frame as one complete snapshot.
    submit(vec![EditOp::new(5, "b", "B"), EditOp::new(4, "", "X")], true);
    submit(vec![EditOp::new(6, "B", "β")], false);
    folders::flush_documents(&state);
    let changes = state
        .runtime
        .block_on(client.request("test/journal", json!({}), Duration::from_secs(5)))
        .unwrap();
    let ranged = |line, start, end, text| json!({"range":{"start":{"line":line,"character":start},"end":{"line":line,"character":end}},"text":text});
    assert_eq!(
        changes,
        json!([
            [ranged(0,0,5,"😀\u{2028}a\r\nb"),ranged(0,3,4,"c")],
            [{"text":"😀\u{2028}c\rX\nB"}],
            [ranged(2,0,1,"β")]
        ])
    );
    assert_eq!(state.active_doc().unwrap().buffer.text(), "😀\u{2028}c\rX\nβ");
}

#[test]
fn semantic_full_observes_notifications_refresh_theme_and_workspace_lifetime() {
    exercise_semantic_full("full");
}

#[test]
fn semantic_full_and_delta_take_precedence_over_range() {
    exercise_semantic_full("both");
}

fn exercise_semantic_full(mode: &str) {
    use crate::theme::ThemePalette;
    use egui::Color32;
    use serde_json::json;
    let (_temp, mut state, a, b) = workspace();
    let path = a.join("test.txt");
    let lang = LanguageId::PlainText;
    let client = attach_mock_server(&mut state, &a, mode);
    let runtime = Arc::clone(&state.runtime);
    let probe = |method| {
        runtime.block_on(client.request(method, json!({}), Duration::from_secs(3))).unwrap()
    };
    let mut theme = vsr_config::ColorTheme::dark_modern();
    let key = "variable.readonly:plaintext";
    theme.raw_semantic_token_colors.insert(key.into(), json!("#FF0000"));
    let palette = ThemePalette::from_theme(&theme);
    let first = await_highlights(&mut state, &palette);
    assert_eq!(first.cursor(0).at(0), Some(&Some(Color32::RED)));
    theme.raw_semantic_token_colors.insert(key.into(), json!("#0000FF"));
    let palette = ThemePalette::from_theme(&theme);
    let recolored = await_highlights(&mut state, &palette);
    assert_eq!(recolored.request_id, first.request_id);
    assert_eq!(recolored.cursor(0).at(0), Some(&Some(Color32::BLUE)));
    assert_eq!(probe("test/refresh"), json!(1));
    let refreshed = await_highlights(&mut state, &palette);
    assert_ne!(refreshed.request_id, first.request_id);
    assert_eq!(probe("test/count"), json!(2));

    let edited = state.active_doc_mut().unwrap();
    edited.set_line_ending(vsr_core::LineEnding::Crlf);
    edited.replace_all_text("a\r\n😀e\u{301}foo");
    let doc = state.active_doc().unwrap().clone();
    state.lsp_host.did_change(&path, lang, doc.version as i32, doc.buffer.text());
    let ctx = egui::Context::default();
    assert_eq!(state.lsp_host.semantic_tokens(&doc, &palette, &ctx).request_id, 0);
    let edited = await_highlights(&mut state, &palette);
    let mut row = edited.cursor(0);
    assert_eq!(row.at(0), None);
    assert_eq!(row.at(9), None);
    assert_eq!(row.at(10), Some(&Some(Color32::BLUE)));
    assert_eq!(row.at(12), Some(&Some(Color32::BLUE)));
    assert_eq!(row.at(13), None);
    for _ in 0..10 {
        assert_eq!(
            state.lsp_host.semantic_tokens(&doc, &palette, &ctx).request_id,
            edited.request_id
        );
    }
    assert_eq!(probe("test/count"), json!(3));
    // One full retry on bad edits, invalid UTF-16 and a rejected delta. A
    // replacement without a result ID forces a full request on the next edit.
    for expected in [5, 7, 9, 10, 11] {
        let current = state.active_doc_mut().unwrap();
        current.replace_all_text(&format!("a\r\n😀e\u{301}foo{expected}"));
        let current = current.clone();
        state.lsp_host.did_change(&path, lang, current.version as i32, current.buffer.text());
        assert_eq!(state.lsp_host.semantic_tokens(&current, &palette, &ctx).request_id, 0);
        let result = await_highlights(&mut state, &palette);
        assert_eq!(result.cursor(0).at(10), Some(&Some(Color32::BLUE)));
        assert_eq!(probe("test/count"), json!(expected));
    }
    let doc = state.active_doc().unwrap().clone();
    state.rename_workspace_folder(&b, "Server").unwrap();
    assert_eq!(state.lsp_host.semantic_tokens(&doc, &palette, &ctx).request_id, 0);
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}

#[test]
fn semantic_range_only_tracks_utf16_eof_refresh_and_late_replies() {
    use egui::Color32;
    use serde_json::json;
    let (_temp, mut state, a, b) = workspace();
    let path = a.join("test.txt");
    let client = attach_mock_server(&mut state, &a, "range");
    let runtime = Arc::clone(&state.runtime);
    let probe = |method| {
        runtime.block_on(client.request(method, json!({}), Duration::from_secs(3))).unwrap()
    };
    assert!(runtime.block_on(client.semantic_tokens_full(&path_to_file_uri(&path))).is_err());
    let mut theme = vsr_config::ColorTheme::dark_modern();
    theme.raw_semantic_token_colors.insert("variable.readonly:plaintext".into(), json!("#FF0000"));
    let palette = crate::theme::ThemePalette::from_theme(&theme);
    let ctx = egui::Context::default();
    let original = state.active_doc().unwrap().clone();
    // Hold the first reply until a newer version is already being painted.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert_eq!(state.lsp_host.semantic_tokens(&original, &palette, &ctx).request_id, 0);
        if probe("test/count") == json!(1) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(15));
    }

    let edit = |state: &mut VsrAppState, text: &str| {
        let doc = state.active_doc_mut().unwrap();
        doc.set_line_ending(vsr_core::LineEnding::Crlf);
        doc.replace_all_text(text);
        let doc = doc.clone();
        state.lsp_host.did_change(&path, doc.language, doc.version as i32, doc.buffer.text());
        assert_eq!(state.lsp_host.semantic_tokens(&doc, &palette, &ctx).request_id, 0);
        doc
    };
    let doc = edit(&mut state, "a\r\n😀e\u{301}foo");
    let current = await_highlights(&mut state, &palette);
    assert_eq!(current.cursor(0).at(0), None);
    assert_eq!(current.cursor(0).at(10), Some(&Some(Color32::RED)));
    assert_eq!(current.cursor(0).at(13), None);
    assert_eq!(probe("test/release"), json!(2));
    for _ in 0..10 {
        let cached = state.lsp_host.semantic_tokens(&doc, &palette, &ctx);
        assert_eq!(cached.request_id, current.request_id);
        assert_eq!(cached.cursor(0).at(0), None);
    }
    assert_eq!(probe("test/refresh"), json!(2));
    let refreshed = await_highlights(&mut state, &palette);
    assert_ne!(refreshed.request_id, current.request_id);
    assert_eq!(probe("test/count"), json!(3));
    let doc = edit(&mut state, "a\r\n😀e\u{301}foo\r\n");
    assert_eq!(await_highlights(&mut state, &palette).cursor(0).at(12), Some(&Some(Color32::RED)));
    assert_eq!(probe("test/count"), json!(4));
    state.rename_workspace_folder(&b, "Server").unwrap();
    assert_eq!(state.lsp_host.semantic_tokens(&doc, &palette, &ctx).request_id, 0);
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}

#[test]
fn live_rust_analyzer_reopens_unsaved_secondary_root_after_label_change() {
    if std::env::var("VSRUSTIUM_TEST_RUST_ANALYZER").as_deref() != Ok("1") {
        return;
    }
    let (_temp, mut state, a, b) = workspace();
    for (name, root) in [("alpha", &a), ("beta", &b)] {
        fs::create_dir(root.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n"),
        )
        .unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn original() {}\n").unwrap();
    }
    let lang = LanguageId::Rust;
    let file = b.join("src/lib.rs");
    state.open_file(&file).unwrap();
    assert!(state.lsp_host.sessions.is_empty());
    assert!(super::trust::needs_review(&state));
    super::trust::approve(&mut state);
    let check_symbol = |state: &mut VsrAppState, symbol: &str| {
        wait_for(state, |app| app.lsp_host.document_client(&file, lang).is_some());
        state.request_document_symbols().unwrap();
        wait_for(state, |app| {
            app.document_symbol_picker.as_ref().is_some_and(|picker| !picker.loading)
        });
        let picker = state.document_symbol_picker.as_ref().unwrap();
        assert!(picker.symbols.iter().any(|entry| entry.name == symbol), "{picker:?}");
    };
    check_symbol(&mut state, "original");
    let first = state.lsp_host.document_client(&file, lang).unwrap();
    let memory = "// unsaved\r\n/* 😀e\u{301} */ pub fn only_in_memory() {}\n";
    let unsaved = state.active_doc_mut().unwrap();
    unsaved.select_all();
    unsaved.insert_text(memory);
    assert_eq!(unsaved.buffer.text(), memory);
    let check_semantic_function = |state: &mut VsrAppState| {
        let mut theme = vsr_config::ColorTheme::dark_modern();
        theme
            .raw_semantic_token_colors
            .insert("function:rust".into(), serde_json::json!("#FF0000"));
        let palette = crate::theme::ThemePalette::from_theme(&theme);
        let semantic = await_highlights(state, &palette);
        let text = state.active_doc().unwrap().buffer.text();
        let start = text.find("only_in_memory").unwrap();
        let end = start + "only_in_memory".len();
        let mut cursor = semantic.cursor(start - 1);
        assert_ne!(cursor.at(start - 1), Some(&Some(egui::Color32::RED)));
        assert_eq!(cursor.at(start), Some(&Some(egui::Color32::RED)));
        assert_eq!(cursor.at(end - 1), Some(&Some(egui::Color32::RED)));
        assert_ne!(cursor.at(end), Some(&Some(egui::Color32::RED)));
    };
    state.rename_workspace_folder(&b, "Server").unwrap();
    assert!(state.lsp_host.document_client(&file, lang).is_none());
    check_symbol(&mut state, "only_in_memory");
    assert!(!state.active_doc().unwrap().has_journal());
    check_semantic_function(&mut state);
    assert_eq!(fs::read_to_string(&file).unwrap(), "pub fn original() {}\n");
    let second = state.lsp_host.document_client(&file, lang).unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    // Simulate the server leaving while its host still expects it to be alive.
    state.runtime.block_on(second.shutdown()).unwrap();
    wait_for(&mut state, |app| {
        matches!(
            app.server_for_document(app.active_doc().unwrap()),
            Some(LspServerState::Failed { .. })
        )
    });
    assert!(state.lsp_host.document_client(&file, lang).is_none());
    state.lsp_host.ensure_for(&file, lang);
    check_symbol(&mut state, "only_in_memory");
    check_semantic_function(&mut state);
    let last = state.lsp_host.document_client(&file, lang).unwrap();
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| last.status() == vsr_lsp::LspStatus::Stopped);
}

#[test]
fn semantic_switch_is_live_for_the_document_folder_and_language() {
    let (_temp, mut state, a, b) = workspace();
    let key = "editor.semanticHighlighting.enabled";
    state.settings.extra.insert(key.into(), serde_json::json!(true));
    fs::create_dir(a.join(".vscode")).unwrap();
    fs::write(a.join(".vscode/settings.json"), r#"{"editor.semanticHighlighting.enabled":false}"#)
        .unwrap();
    let first = state.open_file(&a.join("test.txt")).unwrap();
    let second = state.open_file(&b.join("test.txt")).unwrap();
    let a = state.tabs.iter().position(|tab| tab.id == first).unwrap();
    let b = state.tabs.iter().position(|tab| tab.id == second).unwrap();
    assert_eq!(state.tab_options(a).semantic_highlighting, Some(false));
    assert_eq!(state.tab_options(b).semantic_highlighting, Some(true));
    state.settings.extra.insert(
        "[plaintext]".into(),
        serde_json::json!({"editor.semanticHighlighting.enabled":"configuredByTheme"}),
    );
    assert_eq!(state.tab_options(a).semantic_highlighting, None);
    assert_eq!(state.tab_options(b).semantic_highlighting, None);
}
