//! Make a real stdio client report every buffer it received. A server that
//! declines workspace folders must never receive the other root's text.
use super::*;
use serde_json::json;

mod completions;
mod definition;
mod idle;
mod lens;
mod symbols;

const RECORDER: &str = r#"
import sys, json
def read():
    n = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line: raise SystemExit()
        if not line.strip(): break
        if line.lower().startswith(b'content-length:'): n = int(line.split(b':')[1])
    return json.loads(sys.stdin.buffer.read(n))
def send(i, result):
    write(dict(jsonrpc='2.0', id=i, result=result))
def write(frame):
    body = json.dumps(frame).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n' % len(body) + body)
    sys.stdout.buffer.flush()
events = []
while True:
    msg = read()
    m = msg['method']
    if m == 'initialize':
        p = msg['params']
        assert p['capabilities']['textDocument']['definition']['linkSupport']
        info = [p['rootUri'], [w['uri'] for w in p['workspaceFolders']]]
        commands = p['capabilities']['experimental'].get('commands')
        assert commands == ({'commands':['rust-analyzer.showReferences']} if sys.argv[1] == 'rust-lens' else None)
        folders = {'supported': sys.argv[1] in ('multi', 'lens', 'lens8', 'rust-lens', 'symbols', 'symbols8', 'navigation', 'navigation8')}
        caps = dict(workspace=dict(workspaceFolders=folders), textDocumentSync=1)
        if sys.argv[1] in ('completion', 'completion8'):
            offers = p['capabilities']['textDocument']['completion']
            assert offers['completionItem']['insertReplaceSupport']
            assert not offers['completionItem']['snippetSupport']
            assert offers['insertTextMode'] == 1
            caps['positionEncoding'] = 'utf-8' if sys.argv[1] == 'completion8' else 'utf-16'
            caps['completionProvider'] = {}
        if sys.argv[1] in ('navigation', 'navigation8'):
            for name in ('implementation', 'typeDefinition'):
                assert p['capabilities']['textDocument'][name] == {'linkSupport': True, 'dynamicRegistration': False}
            caps['positionEncoding'] = 'utf-8' if sys.argv[1] == 'navigation8' else 'utf-16'
            caps['implementationProvider'] = {'workDoneProgress': True}
            caps['typeDefinitionProvider'] = True
        if sys.argv[1] in ('lens', 'lens8', 'rust-lens'):
            assert p['capabilities']['textDocument']['codeLens'] == {'dynamicRegistration': False}
            caps['positionEncoding'] = 'utf-8' if sys.argv[1] == 'lens8' else 'utf-16'
            caps['codeLensProvider'] = {'resolveProvider': True}
        elif sys.argv[1] in ('symbols', 'symbols8'):
            assert p['capabilities']['workspace']['symbol'] == {'dynamicRegistration': False}
            caps['positionEncoding'] = 'utf-8' if sys.argv[1] == 'symbols8' else 'utf-16'
            caps['workspaceSymbolProvider'] = {'resolveProvider': True}
        send(msg['id'], dict(capabilities=caps))
    elif m in ['textDocument/didOpen','textDocument/didSave','textDocument/didChange','textDocument/didClose']:
        p = msg['params']
        d = p['textDocument']
        text = d.get('text') if 'contentChanges' not in p else p['contentChanges'][0]['text']
        events.append([m.split('/')[-1], d['uri'], text])
    elif m == 'test/symbols':
        symbols = msg['params']
        send(msg['id'], None)
    elif m == 'workspace/symbol':
        q = msg['params']['query']
        assert msg['params'] == {'query': q}
        events.append([m, q, msg['id']])
        if q != 'hold': send(msg['id'], symbols[q])
    elif m == '$/cancelRequest' and sys.argv[1].startswith('symbols'):
        events.append([m, msg['params']['id']])
        send(msg['params']['id'], symbols.get('hold'))
    elif m == 'test/serverStatus':
        write(dict(jsonrpc='2.0', method='experimental/serverStatus', params=msg['params']))
        send(msg['id'], None)
    elif m == 'test/definitions':
        definitions = msg['params']
        send(msg['id'], None)
    elif m == 'test/completion':
        completion = msg['params']
        send(msg['id'], None)
    elif m == 'textDocument/completion':
        events.append([m, msg['params']])
        if completion.get('hold'): held = (msg['id'], completion['result'])
        else: send(msg['id'], completion['result'])
    elif m == 'test/releaseCompletion':
        send(*held)
        send(msg['id'], None)
    elif m == 'completionItem/resolve': raise AssertionError('unexpected completion resolve')
    elif m == 'textDocument/definition':
        assert msg['params'] == definitions['query']
        send(msg['id'], definitions['result'])
    elif m in ('textDocument/implementation', 'textDocument/typeDefinition'):
        events.append([m, msg['params']])
        assert msg['params'] == definitions['query']
        send(msg['id'], definitions['result'])
    elif m == 'test/lenses':
        lenses = msg['params']
        send(msg['id'], None)
    elif m == 'textDocument/codeLens':
        events.append([m, msg['params'], msg['id']])
        if not lenses.get('hold'): send(msg['id'], lenses.get('items'))
    elif m == 'codeLens/resolve':
        events.append([m, msg['params']])
        send(msg['id'], lenses['replies'][msg['params']['data']])
    elif m == '$/cancelRequest':
        events.append([m, msg['params']['id']])
        send(msg['params']['id'], lenses.get('items'))
    elif m == 'workspace/executeCommand': raise AssertionError('unsafe command')
    elif m == 'test/dump': send(msg['id'], [info, events])
    elif m == 'shutdown': send(msg['id'], None)
    elif m == 'exit': break
"#;

pub(in crate::lsp_host) fn recorder(
    state: &mut VsrAppState,
    slot: usize,
    mode: &str,
) -> (LspSession, Arc<LspClient>) {
    let lang = if mode == "rust-lens" { LanguageId::Rust } else { LanguageId::PlainText };
    let key = (lang, slot);
    let (root, folders) = state.lsp_host.launch_folders(key).unwrap();
    let python = if cfg!(windows) { "python" } else { "python3" };
    let client = {
        let _guard = state.runtime.enter();
        let mut client =
            LspClient::spawn(python, &["-I", "-S", "-u", "-c", RECORDER, mode], root).unwrap();
        client.enable_rust_reference_lenses(lang);
        Arc::new(client)
    };
    state.runtime.block_on(client.initialize_with_folders(&folders)).unwrap();
    state.lsp_host.sessions.insert(key, Arc::new(()));
    let session = state.lsp_host.session_at(key).unwrap();
    send(
        state,
        AsyncMessage::LspClientReady {
            session: session.clone(),
            server_name: "recorder".into(),
            client: client.clone(),
        },
    );
    state.drain_async_messages();
    (session, client)
}

// Direct requests in tests must observe the same didOpen/didChange ordering
// as LspHost::after_notifications, even when a sibling is already ready.
pub(super) fn flush_documents(state: &VsrAppState) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    assert!(state.lsp_host.document_tx.send(DocumentNotification::Flush(tx)).is_ok());
    state.runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), rx).await.unwrap().unwrap();
    });
}

fn dump(state: &VsrAppState, client: &LspClient) -> serde_json::Value {
    flush_documents(state);
    state.runtime.block_on(client.request("test/dump", json!({}), Duration::from_secs(5))).unwrap()
}

#[test]
fn split_sessions_route_unsaved_text_and_survive_independent_failures() {
    let (_temp, mut state, a, b) = workspace();
    let (first, second) = (a.join("test.txt"), b.join("test.txt"));
    let (u1, u2) = (path_to_file_uri(&first), path_to_file_uri(&second));
    let (ra, rb) = (path_to_file_uri(&a), path_to_file_uri(&b));
    let lang = LanguageId::PlainText;
    state.open_file(&first).unwrap();
    state.open_file(&second).unwrap();
    state.active_doc_mut().unwrap().insert_text("мой 😀");
    let draft = state.active_doc().unwrap().buffer.text();
    let (one, left) = recorder(&mut state, 0, "single");
    assert!(state.lsp_host.document_client(&second, lang).is_none());
    assert!(state.active_doc().unwrap().has_journal());
    let (two, right) = recorder(&mut state, 1, "single");
    assert!(!state.active_doc().unwrap().has_journal());
    assert_eq!(dump(&state, &left), json!([[ra, [ra, rb]], [["didOpen", u1, "hello"]]]));
    assert_eq!(dump(&state, &right), json!([[rb, [rb]], [["didOpen", u2, draft]]]));
    state.lsp_host.did_change(&second, lang, 3, "next".into());
    state.lsp_host.did_save(&first, lang);
    assert_eq!(dump(&state, &left)[1], json!([["didOpen", u1, "hello"], ["didSave", u1, null]]));
    assert_eq!(dump(&state, &right)[1], json!([["didOpen", u2, draft], ["didChange", u2, "next"]]));
    send(
        &state,
        AsyncMessage::LspDiagnosticsBatch {
            session: one.clone(),
            updates: vec![
                (first.clone(), vec![diagnostic("left")]),
                (second.clone(), vec![diagnostic("wrong")]),
            ],
        },
    );
    state.drain_async_messages();
    assert!(!state.workspace_diagnostics.contains_key(&second));
    send(
        &state,
        AsyncMessage::LspDiagnosticsBatch {
            session: two.clone(),
            updates: vec![(second.clone(), vec![diagnostic("right")])],
        },
    );
    state.drain_async_messages();
    assert!(state.workspace_diagnostics.contains_key(&second));
    send(
        &state,
        AsyncMessage::LspStateChanged {
            session: two.clone(),
            state: LspServerState::Failed { error: "second stopped".into() },
        },
    );
    state.drain_async_messages();
    assert!(state.workspace_diagnostics.contains_key(&first));
    assert!(!state.workspace_diagnostics.contains_key(&second));
    assert!(state.lsp_host.document_client(&second, lang).is_none());
    assert!(state.lsp_host.document_client(&first, lang).is_some());
    assert!(matches!(
        state.server_for_document(state.active_doc().unwrap()),
        Some(LspServerState::Failed { .. })
    ));
    let (_, restarted) = recorder(&mut state, 1, "multi");
    assert_eq!(dump(&state, &restarted), json!([[rb, [rb]], [["didOpen", u2, draft]]]));
    send(
        &state,
        AsyncMessage::LspDiagnosticsBatch {
            session: two,
            updates: vec![(second.clone(), vec![diagnostic("stale")])],
        },
    );
    state.drain_async_messages();
    assert!(!state.workspace_diagnostics.contains_key(&second));
    state.lsp_host.did_close(&second, lang);
    assert_eq!(dump(&state, &restarted)[1][1], json!(["didClose", u2, null]));
    assert_eq!(dump(&state, &left)[1].as_array().unwrap().len(), 2);
    assert_eq!(fs::read_to_string(&second).unwrap(), "hello");
}

#[test]
fn capable_server_keeps_both_folders_on_one_session() {
    let (_temp, mut state, a, b) = workspace();
    let first = a.join("test.txt");
    let second = b.join("test.txt");
    state.open_file(&first).unwrap();
    state.open_file(&second).unwrap();
    let (session, shared) = recorder(&mut state, 0, "multi");
    assert_eq!(state.lsp_host.sessions.len(), 1);
    for path in [&first, &second] {
        assert!(state.lsp_host.owns(&session, path));
        assert!(Arc::ptr_eq(
            &shared,
            &state.lsp_host.document_client(path, LanguageId::PlainText).unwrap()
        ));
    }
    assert_eq!(
        dump(&state, &shared)[1],
        json!([
            ["didOpen", path_to_file_uri(&first), "hello"],
            ["didOpen", path_to_file_uri(&second), "hello"]
        ])
    );
    state.rename_workspace_folder(&b, "new name").unwrap();
    assert_eq!(session.token.strong_count(), 0);
    assert!(state.lsp_host.clients.is_empty());
}

#[test]
fn excess_folders_never_fall_back_to_the_primary_server() {
    let (_temp, mut state, a, b) = workspace();
    let mut folders = vec![(a.clone(), "primary".to_owned())];
    for i in 1..=7 {
        fs::create_dir(a.join(i.to_string())).unwrap();
        folders.push((a.join(i.to_string()), i.to_string()));
    }
    folders.push((b.clone(), "ninth".to_owned()));
    let lang = LanguageId::PlainText;
    state.folders = folders;
    state.reset_lsp_folders();
    trust::approve(&mut state);
    let (_, left) = recorder(&mut state, 0, "single");
    for slot in 1..=7 {
        state.lsp_host.sessions.insert((lang, slot), Arc::new(()));
    }
    let path = b.join("test.txt");
    state.open_file(&path).unwrap();
    assert!(state.lsp_host.document_client(&path, lang).is_none());
    assert!(matches!(
        state.server_for_document(state.active_doc().unwrap()),
        Some(LspServerState::Failed { error }) if error.contains("8 language servers")
    ));
    assert_eq!(dump(&state, &left)[1], json!([]));
    let root = state.lsp_host.session(lang).unwrap();
    assert!(!state.lsp_host.owns(&root, &a.join("1").join("nested.txt")));
    assert!(!state.lsp_host.owns(&root, &b.parent().unwrap().join("outside.txt")));
    let generation = state.lsp_host.review_generation;
    assert!(lifecycle::stop_idle(&mut state, generation, &root));
    state.lsp_host.ensure_for(&path, lang);
    assert!(state.server_for_document(state.active_doc().unwrap()).is_none());
    let (_, ninth) = recorder(&mut state, 8, "single");
    assert_eq!(dump(&state, &ninth)[1], json!([["didOpen", path_to_file_uri(&path), "hello"]]));
    state.open_file(&a.join("test.txt")).unwrap();
    assert!(matches!(
        state.server_for_document(state.active_doc().unwrap()),
        Some(LspServerState::Failed { error }) if error.contains("8 language servers")
    ));
    assert_eq!(state.lsp_host.sessions.len(), 8);
    assert!(state.lsp_host.session(lang).is_none());
}

#[test]
fn live_single_root_clangd_keeps_its_own_header_and_unsaved_buffer_after_restart() {
    if std::env::var("VSRUSTIUM_TEST_SINGLE_ROOT_CLANGD").as_deref() != Ok("1") {
        return;
    }
    let (_temp, mut state, a, b) = workspace();
    let (first, second) = (a.join("main.cpp"), b.join("main.cpp"));
    for (dir, function) in [(&a, "alpha"), (&b, "beta")] {
        fs::write(dir.join("source.hpp"), format!("int {function}();\n")).unwrap();
        fs::write(
            dir.join("main.cpp"),
            format!("#include \"source.hpp\"\nint run() {{ return {function}(); }}\n"),
        )
        .unwrap();
    }
    let saved = fs::read(&second).unwrap();
    let lang = LanguageId::Cpp;
    let first_id = state.open_file(&first).unwrap();
    state.open_file(&second).unwrap();
    let doc = state.active_doc_mut().unwrap();
    doc.select_all();
    doc.insert_text(
        "#include \"source.hpp\"\n// 😀\nint run() { return beta() + ONLY_IN_BETA; }\n",
    );
    assert!(state.lsp_host.sessions.is_empty());
    crate::lsp_host::trust::approve(&mut state);
    let ready = |app: &VsrAppState| {
        app.lsp_host.document_client(&first, lang).is_some()
            && app.lsp_host.document_client(&second, lang).is_some()
            && app
                .workspace_diagnostics
                .get(&second)
                .is_some_and(|list| list.iter().any(|d| d.message.contains("ONLY_IN_BETA")))
    };
    wait_for(&mut state, ready);
    let left = state.lsp_host.document_client(&first, lang).unwrap();
    let right = state.lsp_host.document_client(&second, lang).unwrap();
    assert!(!left.supports_workspace_folders(), "This test needs a single-root clangd");
    assert!(!Arc::ptr_eq(&left, &right));
    flush_documents(&state);
    for (path, client, line, root) in [(&first, &left, 1, &a), (&second, &right, 2, &b)] {
        let locations = state
            .runtime
            .block_on(client.goto_definition(&path_to_file_uri(path), Position::new(line, 20)))
            .unwrap();
        assert_eq!(locations.len(), 1);
        assert_eq!(file_uri_to_path(&locations[0].uri), Some(root.join("source.hpp")));
    }
    state.runtime.block_on(right.shutdown()).unwrap();
    wait_for(&mut state, |app| app.lsp_host.document_client(&second, lang).is_none());
    assert!(!state.workspace_diagnostics.contains_key(&second));
    assert!(Arc::ptr_eq(&left, &state.lsp_host.document_client(&first, lang).unwrap()));
    state.lsp_host.ensure_for(&second, lang);
    wait_for(&mut state, ready);
    assert!(!Arc::ptr_eq(&right, &state.lsp_host.document_client(&second, lang).unwrap()));
    assert!(Arc::ptr_eq(&left, &state.lsp_host.document_client(&first, lang).unwrap()));
    let generation = state.lsp_host.review_generation;
    let primary = state.lsp_host.session(lang).unwrap();
    let secondary = state.lsp_host.session_at((lang, 1)).unwrap();
    let survivor = state.lsp_host.document_client(&second, lang).unwrap();
    state.close_tab(first_id);
    assert!(!lifecycle::stop_idle(&mut state, generation, &secondary));
    assert!(lifecycle::stop_idle(&mut state, generation, &primary));
    wait_for(&mut state, |_| left.status() == vsr_lsp::LspStatus::Stopped);
    assert!(state.lsp_host.session(lang).is_none());
    assert!(state.active_doc().unwrap().buffer.text().contains("ONLY_IN_BETA"));
    state.open_file(&first).unwrap();
    wait_for(&mut state, ready);
    let restarted = state.lsp_host.document_client(&first, lang).unwrap();
    assert!(!Arc::ptr_eq(&left, &restarted));
    assert!(Arc::ptr_eq(&survivor, &state.lsp_host.document_client(&second, lang).unwrap()));
    flush_documents(&state);
    let locations = state
        .runtime
        .block_on(restarted.goto_definition(&path_to_file_uri(&first), Position::new(1, 20)))
        .unwrap();
    assert_eq!(locations.len(), 1);
    assert_eq!(file_uri_to_path(&locations[0].uri), Some(a.join("source.hpp")));
    assert_eq!(fs::read(&second).unwrap(), saved);
    state.lsp_host.shutdown_all();
}
