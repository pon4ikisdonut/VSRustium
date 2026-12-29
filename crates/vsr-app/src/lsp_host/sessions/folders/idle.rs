use super::*;
use crate::state::{HoverPopupState, LspRequestKind, PendingLspRequest};
use vsr_lsp::LspStatus;

#[test]
fn shared_process_requires_the_last_document_in_every_folder_to_close() {
    let (temp, mut state, a, b) = workspace();
    let first = a.join("test.txt");
    let second = b.join("test.txt");
    let first_id = state.open_file(&first).unwrap();
    let second_id = state.open_file(&second).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft ");
    state.select_tab(first_id);
    trust::approve(&mut state);
    let generation = state.lsp_host.review_generation;
    let (session, client) = recorder(&mut state, 0, "multi");
    let lang = session.language;
    assert!(!lifecycle::stop_idle(&mut state, generation, &session));
    state.close_tab(first_id);
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, "unrelated").unwrap();
    state.open_file(&outside).unwrap();
    assert!(!lifecycle::stop_idle(&mut state, generation, &session));
    // Both sides of a document rebind must keep the process alive.
    state.lsp_host.did_close(&second, lang);
    assert!(!lifecycle::stop_idle(&mut state, generation, &session));
    state.select_tab(second_id);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft hello");
    state.close_tab(second_id);
    state.lsp_host.did_open(&second, lang, 3, "tracked".into());
    assert!(!lifecycle::stop_idle(&mut state, generation, &session));
    state.lsp_host.did_close(&second, lang);
    assert!(lifecycle::stop_idle(&mut state, generation, &session));
    assert!(state.lsp_host.local_trusted);
    assert_eq!(state.lsp_states[&lang], LspServerState::Stopped);
    wait_for(&mut state, |_| client.status() == LspStatus::Stopped);
    assert_eq!(fs::read_to_string(second).unwrap(), "hello");
}

#[test]
fn stopping_a_secondary_drops_only_its_diagnostics_requests_and_late_results() {
    let (_temp, mut state, a, b) = workspace();
    let first = a.join("test.txt");
    let second = b.join("test.txt");
    state.open_file(&first).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft ");
    let second_id = state.open_file(&second).unwrap();
    trust::approve(&mut state);
    let generation = state.lsp_host.review_generation;
    let (one, left) = recorder(&mut state, 0, "single");
    let (two, right) = recorder(&mut state, 1, "single");
    let test = diagnostic("VSRustium Test Explorer");
    state.workspace_diagnostics.insert(second.clone(), vec![test.clone()]);
    for (session, path) in [(&one, &first), (&two, &second)] {
        send(
            &state,
            AsyncMessage::LspDiagnosticsBatch {
                session: session.clone(),
                updates: vec![(path.clone(), vec![diagnostic("server")])],
            },
        );
    }
    state.drain_async_messages();
    assert_eq!(state.workspace_diagnostics[&second].len(), 2);
    let late = formatting(&state, &two);
    state.close_tab(second_id);
    for (request_id, path) in [(1, &first), (2, &second)] {
        state.pending_lsp_requests.insert(
            request_id,
            PendingLspRequest {
                request_id,
                kind: LspRequestKind::DocumentSymbol,
                path: path.clone(),
                document_version: 0,
                expected_versions: HashMap::new(),
                new_name: None,
            },
        );
    }
    state.hover_popup =
        Some(HoverPopupState { path: first.clone(), pos: Position::zero(), text: "keep".into() });
    state.completion_popup.path = Some(second.clone());
    state.completion_popup.open = true;
    assert!(lifecycle::stop_idle(&mut state, generation, &two));
    assert!(!lifecycle::stop_idle(&mut state, generation, &two));
    assert!(state.lsp_host.local_trusted);
    assert!(two.token.upgrade().is_none());
    assert_eq!(state.server_state(two.key()), Some(&LspServerState::Stopped));
    assert_eq!(state.workspace_diagnostics[&second].as_slice(), std::slice::from_ref(&test));
    assert_eq!(state.workspace_diagnostics[&first], [diagnostic("server")]);
    assert!(state.pending_lsp_requests.contains_key(&1));
    assert!(!state.pending_lsp_requests.contains_key(&2));
    assert!(state.hover_popup.is_some());
    assert!(!state.completion_popup.open);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft hello");
    wait_for(&mut state, |_| right.status() == LspStatus::Stopped);
    state.open_file(&second).unwrap();
    let (fresh, replacement) = recorder(&mut state, 1, "single");
    assert_eq!(
        dump(&state, &replacement)[1],
        json!([["didOpen", path_to_file_uri(&second), "hello"]])
    );
    for msg in [
        late,
        AsyncMessage::LspDiagnosticsBatch {
            session: two.clone(),
            updates: vec![(second.clone(), vec![diagnostic("late")])],
        },
        AsyncMessage::LspGotoDefReady {
            session: two.clone(),
            request_id: 1,
            path: second.clone(),
            result: Ok(vec![LspLocation {
                uri: path_to_file_uri(&first),
                range: Range::empty_at(Position::zero()),
            }]),
        },
        AsyncMessage::LspStateChanged {
            session: two.clone(),
            state: LspServerState::Failed { error: "late".into() },
        },
    ] {
        send(&state, msg);
    }
    state.drain_async_messages();
    assert_eq!(state.active_doc().unwrap().path.as_ref(), Some(&second));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "hello");
    assert_eq!(state.workspace_diagnostics[&second], [test]);
    assert!(fresh.token.upgrade().is_some());
    assert!(Arc::ptr_eq(&left, &state.lsp_host.client(one.language).unwrap()));
    assert_eq!(
        dump(&state, &left)[1],
        json!([["didOpen", path_to_file_uri(&first), "draft hello"]])
    );
    state.close_tab(state.active_tab.unwrap());
    assert!(!lifecycle::stop_idle(&mut state, generation, &two));
    assert!(fresh.token.upgrade().is_some());
}

#[test]
fn refuses_starting_container_untrusted_and_outdated_reviews() {
    let (_temp, mut state, a, b) = workspace();
    let (session, client) = recorder(&mut state, 0, "multi");
    let generation = state.lsp_host.review_generation;
    assert!(!lifecycle::stop_idle(&mut state, generation, &session));
    trust::approve(&mut state);
    assert!(!lifecycle::stop_idle(&mut state, generation, &session));
    let generation = state.lsp_host.review_generation;
    let starting = launch(&mut state, LanguageId::Rust);
    assert!(!lifecycle::stop_idle(&mut state, generation, &starting));
    state.lsp_host.container_languages.insert(a.clone(), session.language);
    assert!(!lifecycle::stop_idle(&mut state, generation, &session));
    assert_eq!(client.status(), LspStatus::Ready);
    state.lsp_host.container_languages.remove(&a);
    state.remove_folder(&b);
    assert!(!lifecycle::stop_idle(&mut state, generation, &session));
    assert!(!state.lsp_host.local_trusted);
}
