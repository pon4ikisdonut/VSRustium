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

#[test]
fn inlay_retries_index_changes_without_an_edit_but_never_polls_permanent_errors() {
    for (mode, expected, ready) in
        [("inlay-reload", 3, true), ("inlay-busy", 3, false), ("inlay-invalid", 1, false)]
    {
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
fn inlay_cold_server_ignores_late_reply_and_refreshes_without_an_edit() {
    let (_temp, mut state, a, _) = workspace();
    let ctx = egui::Context::default();
    let client = attach_mock_server(&mut state, &a, "inlay-cold");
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
    assert_eq!(count, json!(2));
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
    wait_for(&mut state, |app| app.lsp_host.document_client(&file, LanguageId::Rust).is_some());
    let client = state.lsp_host.document_client(&file, LanguageId::Rust).unwrap();
    assert!(client.supports_inlay_hints());
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let hints = poll(&mut state, &ctx, 0..5, true);
        if hints
            .at(2)
            .is_some_and(|row| row.text.contains("count: i32") && row.text.contains("width: 42"))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "rust-analyzer hints: {hints:?}, status: {:?}, revision: {}",
            client.status(),
            client.inlay_revision()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(poll(&mut state, &ctx, 0..5, false).at(2).is_none());
    assert_eq!(state.active_doc().unwrap().buffer.text(), source);
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}
