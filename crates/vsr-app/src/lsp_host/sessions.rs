//! Exercise races through the application's real UI queue using temporary workspaces.
use super::*;
use crate::LogBuffer;
use std::fs;
use std::time::{Duration, Instant};
use vsr_core::{AppPaths, DiagnosticSeverity};

fn workspace() -> (tempfile::TempDir, VsrAppState, PathBuf, PathBuf) {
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
    state.lsp_host.sessions.insert(language, Arc::new(()));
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
            session: old.clone(),
            path: path.clone(),
            items: vec![],
        },
        AsyncMessage::LspGotoDefReady {
            session: old.clone(),
            location: Some(LspLocation {
                uri: path_to_file_uri(&a.join("test.txt")),
                range: Range::empty_at(Position::zero()),
            }),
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
            state.lsp_states.get(&LanguageId::Rust),
            state.document_symbol_picker
        );
        std::thread::sleep(Duration::from_millis(15));
    }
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
    let check_symbol = |state: &mut VsrAppState, symbol: &str| {
        wait_for(state, |app| app.lsp_host.client(lang).is_some());
        state.request_document_symbols().unwrap();
        wait_for(state, |app| {
            app.document_symbol_picker.as_ref().is_some_and(|picker| !picker.loading)
        });
        let picker = state.document_symbol_picker.as_ref().unwrap();
        assert!(picker.symbols.iter().any(|entry| entry.name == symbol), "{picker:?}");
    };
    check_symbol(&mut state, "original");
    let first = state.lsp_host.client(lang).unwrap();
    state.active_doc_mut().unwrap().replace_all_text("pub fn only_in_memory() {}\n");
    state.rename_workspace_folder(&b, "Server").unwrap();
    assert!(state.lsp_host.client(lang).is_none());
    check_symbol(&mut state, "only_in_memory");
    assert_eq!(fs::read_to_string(&file).unwrap(), "pub fn original() {}\n");
    let second = state.lsp_host.client(lang).unwrap();
    assert!(!Arc::ptr_eq(&first, &second));
    // Simulate the server leaving while its host still expects it to be alive.
    state.runtime.block_on(second.shutdown()).unwrap();
    wait_for(&mut state, |app| {
        matches!(app.lsp_states.get(&lang), Some(LspServerState::Failed { .. }))
    });
    assert!(state.lsp_host.client(lang).is_none());
    state.lsp_host.ensure_started(lang);
    check_symbol(&mut state, "only_in_memory");
    let last = state.lsp_host.client(lang).unwrap();
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| last.status() == vsr_lsp::LspStatus::Stopped);
}
