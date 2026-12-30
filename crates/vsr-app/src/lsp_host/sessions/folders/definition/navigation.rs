use super::*;
use crate::actions::execute_command;
use vsr_lsp::client::Navigation;

const GO_IMPL: &str = "editor.action.goToImplementation";
const PEEK_IMPL: &str = "editor.action.peekImplementation";
const GO_TYPE: &str = "editor.action.goToTypeDefinition";
const PEEK_TYPE: &str = "editor.action.peekTypeDefinition";

#[test]
fn live_rust_analyzer_navigation_finds_two_impls_and_the_variable_type() {
    if std::env::var("VSRUSTIUM_TEST_RUST_ANALYZER").as_deref() != Ok("1") {
        return;
    }
    let (_temp, mut state, a, _) = workspace();
    fs::create_dir(a.join("src")).unwrap();
    fs::write(
        a.join("Cargo.toml"),
        "[package]\nname='navigation'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    let source = a.join("src/lib.rs");
    let probe = "pub fn probe(planet: Planet) { let _ = planet; }";
    fs::write(&source, format!("pub trait Orbit {{}}\r\npub struct Planet;\r\npub struct Star;\r\nimpl Orbit for Planet {{}}\r\nimpl Orbit for Star {{}}\r\n{probe}\r\n")).unwrap();
    let origin = state.open_file(&source).unwrap();
    state.active_doc_mut().unwrap().set_cursor_position(Position::new(0, 11));
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    trust::approve(&mut state);
    wait_for(&mut state, |s| s.lsp_host.document_client(&source, LanguageId::Rust).is_some());
    let client = state.lsp_host.document_client(&source, LanguageId::Rust).unwrap();
    assert!(client.supports_navigation(Navigation::Implementation));
    assert!(client.supports_navigation(Navigation::TypeDefinition));
    // The local trait index can be usable before rust-analyzer finishes
    // loading Cargo metadata. Type inference needs the completed workspace.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let busy = client.has_background_work();
        execute_command(&mut state, &ctx, PEEK_IMPL);
        wait(&mut state, &ctx, |s| preview(s) || !s.lsp_picker_open());
        if !busy
            && !client.has_background_work()
            && state.definition_picker.as_ref().is_some_and(|p| p.targets.len() == 2)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "No pair of trait implementations on an idle server: {:?}, busy={}",
            client.status(),
            client.has_background_work()
        );
        frame(&mut state, &ctx, Some(Key::Escape));
        std::thread::sleep(Duration::from_millis(250));
    }
    let mut lines = state
        .definition_picker
        .as_ref()
        .unwrap()
        .targets
        .iter()
        .map(|t| t.range.start.line)
        .collect::<Vec<_>>();
    lines.sort_unstable();
    assert_eq!(lines, [3, 4]);
    frame(&mut state, &ctx, Some(Key::Escape));
    assert_eq!(state.active_tab, Some(origin));
    state
        .active_doc_mut()
        .unwrap()
        .set_cursor_position(Position::new(5, probe.rfind("planet").unwrap() + 1));
    state.status_toast = None;
    execute_command(&mut state, &ctx, GO_TYPE);
    wait(&mut state, &ctx, |s| !s.lsp_picker_open());
    assert_eq!(
        state.active_doc().unwrap().cursor_position(),
        Position::new(1, 11),
        "Type navigation on {:?}, busy={}, message={:?}",
        client.status(),
        client.has_background_work(),
        state.status_toast.as_ref().map(|t| &t.message)
    );
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}

#[test]
fn navigation_stdio_orders_dirty_utf16_requests_and_previews_link_targets() {
    let (_temp, mut state, a, b) = workspace();
    let source = a.join("test.txt");
    let other = b.join("test.txt");
    let first = a.join("one.txt");
    fs::write(&first, "\u{feff}title\r\n😀first").unwrap();
    let dest = state.open_file(&other).unwrap();
    state.active_doc_mut().unwrap().replace_all_text("draft\r\n😀other");
    let origin = state.open_file(&source).unwrap();
    let (_, client) = recorder(&mut state, 0, "navigation");
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let range = json!({"start":{"line":1,"character":2},"end":{"line":1,"character":7}});
    let one = json!({"uri":path_to_file_uri(&first),"range":range});
    let two = json!({"targetUri":path_to_file_uri(&other),"targetSelectionRange":range,
        "targetRange":{"start":{"line":0,"character":0},"end":{"line":1,"character":7}}});
    configure(&state, &client, &source, json!([one, two]));
    let doc = state.active_doc_mut().unwrap();
    doc.replace_all_text("😀call");
    doc.set_cursor_position(Position::new(0, 1));
    execute_command(&mut state, &ctx, GO_IMPL);
    wait(&mut state, &ctx, preview);
    let picker = state.definition_picker.as_ref().unwrap();
    assert_eq!(picker.kind, Navigation::Implementation);
    assert_eq!(picker.targets.len(), 2);
    assert_eq!(picker.preview.as_ref().unwrap().position, Position::new(1, 1));
    frame(&mut state, &ctx, Some(Key::ArrowDown));
    wait(&mut state, &ctx, preview);
    assert!(state.definition_picker.as_ref().unwrap().preview.as_ref().unwrap().dirty);
    frame(&mut state, &ctx, Some(Key::Enter));
    wait(&mut state, &ctx, |s| !s.lsp_picker_open());
    assert_eq!(state.active_tab, Some(dest));
    assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(1, 1));
    assert_eq!(fs::read_to_string(&other).unwrap(), "hello");
    state.select_tab(origin);
    configure(&state, &client, &source, json!([two]));
    for (command, kind) in
        [(PEEK_IMPL, Navigation::Implementation), (PEEK_TYPE, Navigation::TypeDefinition)]
    {
        execute_command(&mut state, &ctx, command);
        wait(&mut state, &ctx, preview);
        assert_eq!(state.definition_picker.as_ref().unwrap().kind, kind);
        frame(&mut state, &ctx, Some(Key::Escape));
        assert_eq!(state.active_tab, Some(origin));
        assert!(!state.lsp_picker_open());
    }
    configure(&state, &client, &source, one);
    execute_command(&mut state, &ctx, GO_TYPE);
    wait(&mut state, &ctx, |s| !s.lsp_picker_open());
    assert_eq!(state.active_doc().unwrap().path.as_ref(), Some(&first));
    assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(1, 1));
    let record = dump(&state, &client);
    let events = record[1].as_array().unwrap();
    let change = events.iter().position(|e| e[0] == "didChange" && e[2] == "😀call").unwrap();
    let methods = events
        .iter()
        .skip(change + 1)
        .filter_map(|e| e[0].as_str().filter(|s| s.starts_with("textDocument/")))
        .collect::<Vec<_>>();
    assert_eq!(
        methods,
        [
            "textDocument/implementation",
            "textDocument/implementation",
            "textDocument/typeDefinition",
            "textDocument/typeDefinition"
        ]
    );
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}

#[test]
fn navigation_stdio_distinguishes_an_incomplete_search_from_no_matching_target() {
    let (_temp, mut state, a, _) = workspace();
    let source = a.join("test.txt");
    fs::write(&source, "😀type").unwrap();
    state.open_file(&source).unwrap();
    state.active_doc_mut().unwrap().set_cursor_position(Position::new(0, 1));
    let (_, client) = recorder(&mut state, 0, "navigation");
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    configure(&state, &client, &source, json!([]));
    for ready in [false, true] {
        state
            .runtime
            .block_on(client.request(
                "test/serverStatus",
                json!({"health":"ok","quiescent": ready}),
                Duration::from_secs(3),
            ))
            .unwrap();
        assert_eq!(client.has_background_work(), !ready);
        for (command, label) in [
            ("editor.action.revealDefinition", "definition"),
            (PEEK_TYPE, "type definition"),
            (GO_IMPL, "implementation"),
        ] {
            state.status_toast = None;
            execute_command(&mut state, &ctx, command);
            wait(&mut state, &ctx, |s| !s.lsp_picker_open());
            let message = &state.status_toast.as_ref().unwrap().message;
            if ready {
                assert_eq!(message, &format!("No {label} found"));
            } else {
                assert!(message.contains("busy") && message.contains(label), "{message}");
            }
            assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(0, 1));
        }
    }
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}

#[test]
fn navigation_stdio_no_request_without_matching_utf16_provider() {
    for mode in ["multi", "navigation8"] {
        let (_temp, mut state, a, _) = workspace();
        let source = a.join("test.txt");
        state.open_file(&source).unwrap();
        let (_, client) = recorder(&mut state, 0, mode);
        for command in [GO_IMPL, PEEK_IMPL, GO_TYPE, PEEK_TYPE] {
            execute_command(&mut state, &Context::default(), command);
            assert!(!state.lsp_picker_open());
            assert!(state.status_toast.as_ref().unwrap().message.contains("provider"));
        }
        for kind in [Navigation::TypeDefinition, Navigation::Implementation] {
            assert!(state
                .runtime
                .block_on(client.goto_target(kind, &path_to_file_uri(&source), Position::zero()))
                .is_err());
        }
        assert!(dump(&state, &client)[1].as_array().unwrap().iter().all(|e| e[0] == "didOpen"));
        state.lsp_host.shutdown_all();
        wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
    }
}

#[test]
fn navigation_stdio_refuses_invalid_paths_positions_and_stale_replies() {
    let (_temp, mut state, a, _) = workspace();
    let source = a.join("test.txt");
    let origin = state.open_file(&source).unwrap();
    let target = a.join("target.txt");
    fs::write(&target, "😀ok").unwrap();
    state.active_doc_mut().unwrap().set_cursor_position(Position::new(0, 2));
    let (_, client) = recorder(&mut state, 0, "navigation");
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let range = json!({"start":{"line":0,"character":1},"end":{"line":0,"character":2}});
    for uri in ["https://example.test/x", "file://untrusted/src.rs", "file:///a/%2e%2e/b.rs"] {
        configure(&state, &client, &source, json!({"uri":uri,"range":range}));
        execute_command(&mut state, &ctx, GO_IMPL);
        wait(&mut state, &ctx, |s| !s.lsp_picker_open());
        assert_eq!(state.active_tab, Some(origin));
        assert!(state.status_toast.as_ref().unwrap().message.contains("No local implementation"));
    }
    configure(&state, &client, &source, json!({"uri":path_to_file_uri(&target),"range":range}));
    execute_command(&mut state, &ctx, GO_TYPE);
    wait(&mut state, &ctx, |s| s.definition_picker.as_ref().is_some_and(|p| p.error.is_some()));
    frame(&mut state, &ctx, Some(Key::Escape));
    let valid = json!({"uri":path_to_file_uri(&target),"range":{"start":{"line":0,"character":2},"end":{"line":0,"character":4}}});
    configure(&state, &client, &source, valid);
    execute_command(&mut state, &ctx, GO_IMPL);
    // Supersede an automatic jump with a preview before any response is handled.
    execute_command(&mut state, &ctx, PEEK_TYPE);
    wait(&mut state, &ctx, preview);
    assert_eq!(state.definition_picker.as_ref().unwrap().kind, Navigation::TypeDefinition);
    assert_eq!(state.active_tab, Some(origin));
    frame(&mut state, &ctx, Some(Key::Escape));
    execute_command(&mut state, &ctx, GO_TYPE);
    state.active_doc_mut().unwrap().insert_text("x");
    frame(&mut state, &ctx, None);
    assert!(!state.lsp_picker_open());
    assert_eq!(state.active_tab, Some(origin));
    assert_eq!(state.tabs.len(), 1);
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}
