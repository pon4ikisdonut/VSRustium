use super::*;
use serde_json::json;

fn poll(
    state: &mut VsrAppState,
    ctx: &egui::Context,
    visible: std::ops::Range<usize>,
    enabled: bool,
) -> inlay::Hints {
    state.drain_async_messages();
    let doc = state.active_doc().unwrap().clone();
    state.lsp_host.inlay_hints(&doc, visible, enabled, ctx)
}

fn wait_until(mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for inlay hints");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn registration(language: &str) -> serde_json::Value {
    json!({"method":"client/registerCapability","params":{"registrations":[{
        "id":language,"method":"textDocument/inlayHint","registerOptions":{
            "documentSelector":[{"scheme":"file","language":language}]
        }
    }]}})
}

#[test]
fn inlay_relative_patterns_use_uri_not_folder_label_and_revoke_the_exact_provider() {
    let (_temp, mut state, a, b) = workspace();
    let client = attach_mock_server(&mut state, &a, "inlay-dynamic");
    let runtime = Arc::clone(&state.runtime);
    let update = |params| {
        runtime
            .block_on(client.request("test/inlayCapability", params, Duration::from_secs(3)))
            .unwrap()
    };
    let register = |base: serde_json::Value| {
        let mut request = registration("plaintext");
        request["params"]["registrations"][0]["registerOptions"]["documentSelector"][0]
            ["pattern"] = json!({"baseUri":base, "pattern":"*.txt"});
        update(request)
    };
    let remove = || {
        let response = update(json!({"method":"client/unregisterCapability","params":{
            "unregisterations":[{"id":"plaintext","method":"textDocument/inlayHint"}]
        }}));
        assert_eq!(response.get("result"), Some(&serde_json::Value::Null));
    };
    let active = |path: &Path| {
        client.supports_inlay_hints_for_uri(&path_to_file_uri(path), LanguageId::PlainText)
    };
    let uri = path_to_file_uri(&a);
    assert_eq!(register(json!(format!("{uri}/%2e%2e")))["error"]["code"], -32602);
    assert_eq!(client.inlay_revision(), 0);
    let reply = register(json!({"uri":uri,"name":"beta"}));
    assert_eq!(reply.get("result"), Some(&serde_json::Value::Null));
    assert!(active(&a.join("test.txt")));
    assert!(!active(&b.join("test.txt")));
    assert!(!active(&a.join("nested/test.txt")));
    assert!(!client.supports_inlay_hints_for_file(LanguageId::PlainText));
    remove();
    assert!(!active(&a.join("test.txt")));
    let base = a.join("日 #100%");
    let reply = register(json!(format!("{}/", path_to_file_uri(&base))));
    assert_eq!(reply.get("result"), Some(&serde_json::Value::Null));
    // Neither registering a folder nor matching a document probes the disk.
    assert!(active(&base.join("test.txt")));
    assert!(!active(&a.join("日 #100%2/test.txt")));
    assert!(!active(&a.join("test.txt")));
    remove();
    assert_eq!(client.inlay_revision(), 4);
    state.lsp_host.shutdown_all();
}

#[test]
fn inlay_pattern_registration_for_an_inactive_document_never_leaks_across_tabs() {
    let (_temp, mut state, a, _) = workspace();
    let client = attach_mock_server(&mut state, &a, "inlay-dynamic");
    let runtime = Arc::clone(&state.runtime);
    let ctx = egui::Context::default();
    let first = a.join("test.txt");
    let second = a.join("pick 日.txt");
    fs::write(&second, "hello").unwrap();
    let first_tab = state.open_file(&first).unwrap();
    let second_tab = state.open_file(&second).unwrap();
    state.select_tab(first_tab);
    let call = |method, params| {
        runtime.block_on(client.request(method, params, Duration::from_secs(3))).unwrap()
    };
    let update = |params| {
        let response = call("test/inlayCapability", params);
        assert_eq!(response.get("result"), Some(&serde_json::Value::Null), "{response}");
    };
    let register = |pattern: serde_json::Value| {
        let mut request = registration("plaintext");
        request["params"]["registrations"][0]["registerOptions"]["documentSelector"] = json!([
            {"language":"rust","pattern":"**/test.txt"},
            {"language":"plaintext","scheme":"file","pattern":pattern}
        ]);
        update(request);
    };
    let remove = || {
        update(json!({"method":"client/unregisterCapability","params":{
            "unregisterations":[{"id":"plaintext","method":"textDocument/inlayHint"}]
        }}))
    };
    let active = |path: &Path| {
        client.supports_inlay_hints_for_uri(&path_to_file_uri(path), LanguageId::PlainText)
    };
    register(json!("**/pick ?.txt"));
    assert!(!active(&first) && active(&second));
    assert!(!client.supports_inlay_hints_for_file(LanguageId::PlainText));
    let range = vsr_lsp::LspRange {
        start: vsr_lsp::LspPosition { line: 0, character: 0 },
        end: vsr_lsp::LspPosition { line: 0, character: 5 },
    };
    for uri in [
        path_to_file_uri(&first),
        "file://host/pick%20a.txt".into(),
        "untitled:pick%20a.txt".into(),
    ] {
        assert!(matches!(
            runtime.block_on(client.inlay_hints_for_file(&uri, LanguageId::PlainText, range)),
            Err(vsr_lsp::LspError::Protocol(_))
        ));
    }
    assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
    std::thread::sleep(Duration::from_millis(320));
    assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
    assert_eq!(call("test/count", json!({})), json!(0));
    state.select_tab(second_tab);
    wait_until(|| {
        assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
        call("test/count", json!({})) == json!(1)
    });
    remove();
    register(json!({"baseUri":path_to_file_uri(&a),"pattern":"test.txt"}));
    assert!(active(&first) && !active(&second));
    assert_eq!(call("test/inlayRelease", json!({})), json!(1));
    assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
    remove();
    register(
        json!({"baseUri":{"name":"alpha","uri":path_to_file_uri(&a)},"pattern":"pick *.{txt,log}"}),
    );
    wait_until(|| {
        let hints = poll(&mut state, &ctx, 0..1, true);
        let Some(row) = hints.at(0) else { return false };
        assert_eq!(row.text, "hello: New");
        true
    });
    remove();
    assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
    assert_eq!(call("test/count", json!({})), json!(2));
    assert_eq!(client.inlay_revision(), 6);
    state.lsp_host.shutdown_all();
}

#[test]
fn inlay_dynamic_registration_filters_files_and_discards_late_results_after_id_reuse() {
    let (_temp, mut state, a, _) = workspace();
    let client = attach_mock_server(&mut state, &a, "inlay-dynamic");
    let runtime = Arc::clone(&state.runtime);
    let ctx = egui::Context::default();
    let call = |method, params| {
        runtime.block_on(client.request(method, params, Duration::from_secs(3))).unwrap()
    };
    let update = |params| {
        let response = call("test/inlayCapability", params);
        assert_eq!(response.get("result"), Some(&serde_json::Value::Null), "{response}");
    };
    let unregister = || {
        json!({"method":"client/unregisterCapability","params":{
            "unregisterations":[{"id":"plaintext","method":"textDocument/inlayHint"}]
        }})
    };
    let mut refresh = client.inlay_refresh_receiver();
    assert!(!client.supports_inlay_hints_for_file(LanguageId::PlainText));
    update(registration("rust"));
    assert!(client.supports_inlay_hints_for_file(LanguageId::Rust));
    assert!(!client.supports_inlay_hints_for_file(LanguageId::PlainText));
    assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
    assert_eq!(call("test/count", json!({})), json!(0));
    assert_eq!(*refresh.borrow_and_update(), 1);

    update(registration("plaintext"));
    assert!(client.supports_inlay_hints_for_file(LanguageId::PlainText));
    let range = vsr_lsp::LspRange {
        start: vsr_lsp::LspPosition { line: 0, character: 0 },
        end: vsr_lsp::LspPosition { line: 0, character: 5 },
    };
    for (uri, language) in
        [("untitled:test.txt", LanguageId::PlainText), ("file:///test.txt", LanguageId::Python)]
    {
        assert!(matches!(
            runtime.block_on(client.inlay_hints_for_file(uri, language, range)),
            Err(vsr_lsp::LspError::Protocol(_))
        ));
    }
    wait_until(|| {
        assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
        call("test/count", json!({})) == json!(1)
    });
    update(unregister());
    assert!(!client.supports_inlay_hints_for_file(LanguageId::PlainText));
    assert!(client.supports_inlay_hints_for_file(LanguageId::Rust));
    // No intervening frame. The old request still has the same document
    // version, server, registration ID and viewport when its response arrives.
    update(registration("plaintext"));
    assert_eq!(*refresh.borrow_and_update(), 4);
    assert_eq!(call("test/inlayRelease", json!({})), json!(1));
    wait_until(|| {
        let hints = poll(&mut state, &ctx, 0..1, true);
        let Some(row) = hints.at(0) else { return false };
        assert_eq!(row.text, "hello: New");
        true
    });
    update(unregister());
    assert!(refresh.has_changed().unwrap());
    assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
    assert_eq!(call("test/count", json!({})), json!(2));
    assert_eq!(client.semantic_revision(), 0);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "hello");
    state.lsp_host.shutdown_all();
}

#[test]
fn inlay_named_static_id_can_be_retired_and_reused_without_reviving_cached_hints() {
    let (_temp, mut state, a, _) = workspace();
    let client = attach_mock_server(&mut state, &a, "inlay-named");
    let runtime = Arc::clone(&state.runtime);
    let ctx = egui::Context::default();
    let call = |method, params| {
        runtime.block_on(client.request(method, params, Duration::from_secs(3))).unwrap()
    };
    let register = |language| {
        let mut request = registration(language);
        let entry = &mut request["params"]["registrations"][0];
        entry["id"] = json!("initial");
        entry["registerOptions"]["id"] = json!("initial");
        call("test/inlayCapability", request)
    };
    let remove = |key: &str| {
        call(
            "test/inlayCapability",
            json!({"method":"client/unregisterCapability","params":{
                (key):[{"id":"initial","method":"textDocument/inlayHint"}]
            }}),
        )
    };
    assert!(client.supports_inlay_hints_for_file(LanguageId::PlainText));
    assert!(!client.supports_inlay_hints_for_file(LanguageId::Rust));
    wait_until(|| {
        poll(&mut state, &ctx, 0..1, true);
        call("test/count", json!({})) == json!(1)
    });
    assert_eq!(call("test/inlayRelease", json!({})), json!(1));
    wait_until(|| poll(&mut state, &ctx, 0..1, true).at(0).is_some());
    assert_eq!(register("rust")["error"]["code"], -32602);
    assert_eq!(client.inlay_revision(), 0);
    assert_eq!(poll(&mut state, &ctx, 0..1, true).at(0).unwrap().text, "hello: Old");

    let accepted = |response: serde_json::Value| {
        assert_eq!(response.get("result"), Some(&serde_json::Value::Null), "{response}");
    };
    accepted(remove("unregisterations"));
    assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
    assert_eq!(remove("unregistrations")["error"]["code"], -32602);
    assert_eq!(client.inlay_revision(), 1);
    accepted(register("rust"));
    assert!(client.supports_inlay_hints_for_file(LanguageId::Rust));
    assert!(!client.supports_inlay_hints_for_file(LanguageId::PlainText));
    assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
    assert_eq!(call("test/count", json!({})), json!(1));

    accepted(remove("unregistrations"));
    accepted(register("plaintext"));
    assert!(!client.supports_inlay_hints_for_file(LanguageId::Rust));
    assert_eq!(client.inlay_revision(), 4);
    wait_until(|| {
        let hints = poll(&mut state, &ctx, 0..1, true);
        let Some(row) = hints.at(0) else { return false };
        assert_eq!(row.text, "hello: New");
        true
    });
    assert_eq!(call("test/count", json!({})), json!(2));
    state.lsp_host.shutdown_all();
}

#[test]
fn inlay_dynamic_capabilities_cannot_override_encoding_or_a_static_provider() {
    for mode in ["inlay", "inlay-utf8"] {
        let (_temp, mut state, a, _) = workspace();
        let client = attach_mock_server(&mut state, &a, mode);
        let update = |params| {
            state
                .runtime
                .block_on(client.request("test/inlayCapability", params, Duration::from_secs(3)))
                .unwrap()
        };
        let mut invalid = registration("plaintext");
        invalid["params"]["registrations"][0]["registerOptions"]["documentSelector"] =
            json!([{"language":"plaintext","pattern":"**/../test.txt"}]);
        assert_eq!(update(invalid)["error"]["code"], -32602);
        assert_eq!(client.inlay_revision(), 0);
        let response = update(registration("plaintext"));
        if mode == "inlay-utf8" {
            assert_eq!(response["error"]["code"], -32602);
            assert!(!client.supports_inlay_hints_for_file(LanguageId::PlainText));
            assert_eq!(client.inlay_revision(), 0);
        } else {
            assert_eq!(response.get("result"), Some(&serde_json::Value::Null));
            let response = update(json!({"method":"client/unregisterCapability","params":{
                "unregistrations":[{"id":"plaintext","method":"textDocument/inlayHint"}]
            }}));
            assert_eq!(response.get("result"), Some(&serde_json::Value::Null));
            assert!(client.supports_inlay_hints_for_file(LanguageId::PlainText));
            assert_eq!(client.inlay_revision(), 2);
        }
        state.lsp_host.shutdown_all();
    }
}

#[test]
fn inlay_retries_index_changes_without_an_edit_but_never_polls_permanent_errors() {
    for (mode, expected, ready) in [
        ("inlay-reload", 4, true),
        ("inlay-busy", 5, false),
        ("inlay-invalid", 1, false),
        ("inlay-empty", 1, false),
    ] {
        let (_temp, mut state, a, _) = workspace();
        let ctx = egui::Context::default();
        let client = attach_mock_server(&mut state, &a, mode);
        let runtime = Arc::clone(&state.runtime);
        let count = || {
            runtime
                .block_on(client.request("test/count", json!({}), Duration::from_secs(3)))
                .unwrap()
        };
        wait_until(|| {
            let hints = poll(&mut state, &ctx, 0..1, true);
            count() == json!(expected) && hints.at(0).is_some() == ready
        });
        for _ in 0..12 {
            let hints = poll(&mut state, &ctx, 0..1, true);
            assert_eq!(hints.at(0).map(|h| h.text.as_str()), ready.then_some("hello: New"));
            std::thread::sleep(Duration::from_millis(45));
        }
        assert_eq!(count(), json!(expected), "{mode}");
        assert_eq!(state.active_doc().unwrap().buffer.text(), "hello");
        state.lsp_host.shutdown_all();
    }
}

#[test]
fn inlay_empty_during_indexing_refreshes_once_when_the_server_becomes_idle() {
    let (_temp, mut state, a, _) = workspace();
    let ctx = egui::Context::default();
    let client = attach_mock_server(&mut state, &a, "inlay-status");
    let runtime = Arc::clone(&state.runtime);
    let notify = |params| {
        runtime
            .block_on(client.request("test/serverStatus", params, Duration::from_secs(3)))
            .unwrap()
    };
    let busy = json!({"health":"ok","quiescent":false});
    let ready = json!({"health":"ok","quiescent":true,"message":null});
    assert_eq!(notify(busy.clone()), json!(0));
    assert!(client.has_background_work());
    wait_until(|| {
        assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
        notify(busy.clone()) == json!(1)
    });
    // Let the response reach the viewport cache. Idle editors must never
    // poll a server merely because an answer had no annotations.
    for _ in 0..12 {
        assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
        std::thread::sleep(Duration::from_millis(40));
    }
    for invalid in [
        json!({"quiescent":true}),
        json!({"health":"invalid","quiescent":true}),
        json!({"health":"ok","quiescent":"false"}),
        json!(["ok", true]),
    ] {
        assert_eq!(notify(invalid), json!(1));
        assert_eq!(client.inlay_revision(), 0);
    }
    assert_eq!(notify(ready.clone()), json!(1));
    assert!(!client.has_background_work());
    assert_eq!(client.inlay_revision(), 1);
    assert_eq!(notify(ready.clone()), json!(1));
    assert_eq!(client.inlay_revision(), 1);
    wait_until(|| {
        poll(&mut state, &ctx, 0..1, true).at(0).is_some_and(|row| row.text == "hello: New")
    });
    assert_eq!(notify(ready), json!(2));
    assert_eq!(client.inlay_revision(), 1);
    assert_eq!(notify(busy), json!(2));
    assert!(client.has_background_work());
    assert_eq!(notify(json!({"health":"error","quiescent":true})), json!(2));
    assert!(!client.has_background_work());
    assert_eq!(client.inlay_revision(), 1);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "hello");
    state.lsp_host.shutdown_all();
}

#[test]
fn inlay_cold_server_ignores_late_reply_and_refreshes_without_an_edit() {
    check_cold_start("inlay-cold", 2);
}

#[test]
fn inlay_index_changes_and_a_timeout_during_one_startup_can_recover() {
    check_cold_start("inlay-mixed", 4);
}

fn check_cold_start(mode: &str, expected: usize) {
    let (_temp, mut state, a, _) = workspace();
    let ctx = egui::Context::default();
    let client = attach_mock_server(&mut state, &a, mode);
    wait_until(|| {
        let hints = poll(&mut state, &ctx, 0..1, true);
        let Some(row) = hints.at(0) else { return false };
        assert_eq!(row.text, "hello: New");
        true
    });
    let count = state
        .runtime
        .block_on(client.request("test/count", json!({}), Duration::from_secs(3)))
        .unwrap();
    assert_eq!(count, json!(expected));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "hello");
    state.lsp_host.shutdown_all();
}

#[test]
fn inlay_disabling_during_indexing_discards_scheduled_retries() {
    let (_temp, mut state, a, _) = workspace();
    let ctx = egui::Context::default();
    let client = attach_mock_server(&mut state, &a, "inlay-busy");
    let runtime = Arc::clone(&state.runtime);
    let count = || {
        runtime.block_on(client.request("test/count", json!({}), Duration::from_secs(3))).unwrap()
    };
    wait_until(|| {
        assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
        count() == json!(1)
    });
    poll(&mut state, &ctx, 0..1, true);
    poll(&mut state, &ctx, 0..1, false);
    std::thread::sleep(Duration::from_millis(550));
    assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
    assert_eq!(count(), json!(1));
    state.lsp_host.shutdown_all();
}

#[test]
fn inlay_stdio_edit_refresh_disable_and_session_reset() {
    let (_temp, mut state, a, b) = workspace();
    let ctx = egui::Context::default();
    let path = a.join("test.txt");
    let client = attach_mock_server(&mut state, &a, "inlay");
    assert!(client.supports_inlay_hints());
    let runtime = Arc::clone(&state.runtime);
    let probe = |method| {
        runtime.block_on(client.request(method, json!({}), Duration::from_secs(3))).unwrap()
    };
    wait_until(|| {
        assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
        probe("test/count") == json!(1)
    });

    let doc = state.active_doc_mut().unwrap();
    doc.set_line_ending(vsr_core::LineEnding::Crlf);
    doc.replace_all_text("a\r\n😀e\u{301}foo), count");
    let doc = doc.clone();
    state.lsp_host.did_change(&path, doc.language, doc.version as i32, doc.buffer.text());
    let loaded = |state: &mut VsrAppState| {
        let hints = poll(state, &ctx, 1..2, true);
        assert!(hints.at(0).is_none());
        let Some(row) = hints.at(1) else { return false };
        assert_eq!(row.text, "width: foo   ·   count: u32");
        assert_eq!(row.detail, "Column 4 · width: foo\nColumn 15 · count: u32");
        true
    };
    wait_until(|| loaded(&mut state));
    assert_eq!(probe("test/inlayRelease"), json!(2));
    for _ in 0..10 {
        assert!(poll(&mut state, &ctx, 0..2, true).at(1).is_some());
        assert!(loaded(&mut state));
    }
    assert_eq!(probe("test/inlayRefresh"), json!(2));
    assert_eq!(client.semantic_revision(), 0);
    assert!(!loaded(&mut state));
    wait_until(|| loaded(&mut state));
    assert_eq!(probe("test/count"), json!(3));
    assert!(poll(&mut state, &ctx, 0..2, false).at(1).is_none());
    assert!(!loaded(&mut state));
    wait_until(|| loaded(&mut state));
    assert_eq!(probe("test/count"), json!(4));
    state.rename_workspace_folder(&b, "Server").unwrap();
    assert!(!loaded(&mut state));
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}

#[test]
fn inlay_switching_files_discards_even_a_reply_to_the_same_version() {
    let (_temp, mut state, a, _) = workspace();
    let ctx = egui::Context::default();
    let client = attach_mock_server(&mut state, &a, "inlay");
    let runtime = Arc::clone(&state.runtime);
    let probe = |method| {
        runtime.block_on(client.request(method, json!({}), Duration::from_secs(3))).unwrap()
    };
    wait_until(|| {
        assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
        probe("test/count") == json!(1)
    });
    // Both files contain the same text. Do not rely on an intervening paint.
    let other = a.join("other.txt");
    fs::write(&other, "hello").unwrap();
    state.open_file(&other).unwrap();
    assert_eq!(probe("test/inlayRelease"), json!(1));
    state.open_file(&a.join("test.txt")).unwrap();
    // The server tracks its most recently opened URI, so request the new file.
    assert!(poll(&mut state, &ctx, 0..1, true).at(0).is_none());
    state.open_file(&other).unwrap();
    wait_until(|| {
        let hints = poll(&mut state, &ctx, 0..1, true);
        let Some(row) = hints.at(0) else { return false };
        assert_eq!(row.text, "hello: New");
        true
    });
    assert_eq!(probe("test/count"), json!(2));
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}

#[test]
fn live_rust_analyzer_inlay_type_and_parameter_hints() {
    if std::env::var("VSRUSTIUM_TEST_RUST_ANALYZER").as_deref() != Ok("1") {
        return;
    }
    let (_temp, mut state, a, _) = workspace();
    fs::create_dir(a.join("src")).unwrap();
    fs::write(a.join("Cargo.toml"), "[package]\nname='alpha'\nversion='0.1.0'\nedition='2021'\n")
        .unwrap();
    let file = a.join("src/lib.rs");
    let source = "fn measure(width: i32) -> i32 { width + 1 }\n\
                  pub fn demo() -> i32 {\n\
                  /* 😀 */ let count = measure(42);\n\
                  count\n}\n";
    fs::write(&file, source).unwrap();
    state.open_file(&file).unwrap();
    let ctx = egui::Context::default();
    assert!(poll(&mut state, &ctx, 0..5, true).at(2).is_none());
    assert!(state.lsp_host.sessions.is_empty());
    crate::lsp_host::trust::approve(&mut state);
    wait_for(&mut state, |app| {
        app.lsp_host
            .document_client(&file, LanguageId::Rust)
            .is_some_and(|client| client.supports_inlay_hints_for_file(LanguageId::Rust))
    });
    let client = state.lsp_host.document_client(&file, LanguageId::Rust).unwrap();
    assert!(client.supports_inlay_hints_for_file(LanguageId::Rust));
    // Loading a cold Rust sysroot can outlast the first inlay request by
    // many seconds. Grant extra time only for observed background work.
    let started = Instant::now();
    let mut loading = false;
    loop {
        let hints = poll(&mut state, &ctx, 0..5, true);
        loading |= client.has_background_work();
        if hints
            .at(2)
            .is_some_and(|row| row.text.contains("count: i32") && row.text.contains("width: 42"))
        {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(if loading { 90 } else { 30 }),
            "rust-analyzer hints: {hints:?}, status: {:?}, revision: {}, busy: {}, saw loading: {loading}",
            client.status(),
            client.inlay_revision(),
            client.has_background_work()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(poll(&mut state, &ctx, 0..5, false).at(2).is_none());
    assert_eq!(state.active_doc().unwrap().buffer.text(), source);
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}
