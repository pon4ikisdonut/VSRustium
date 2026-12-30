use super::*;
use egui::{Context, Key};

mod navigation;

fn configure(state: &VsrAppState, client: &LspClient, source: &Path, result: serde_json::Value) {
    let query = json!({"textDocument":{"uri":path_to_file_uri(source)},"position":{"line":0,"character":2}});
    state
        .runtime
        .block_on(client.request(
            "test/definitions",
            json!({"query":query,"result":result}),
            Duration::from_secs(3),
        ))
        .unwrap();
}

fn frame(state: &mut VsrAppState, ctx: &Context, key: Option<Key>) {
    let events = key
        .into_iter()
        .map(|key| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        })
        .collect();
    state.drain_async_messages();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360., 280.))),
        events,
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| crate::ui::overlays::show(state, ctx));
}

fn wait(state: &mut VsrAppState, ctx: &Context, condition: impl Fn(&VsrAppState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        frame(state, ctx, None);
        if condition(state) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "definition picker error: {:?}",
            state.definition_picker.as_ref().and_then(|p| p.error.as_ref())
        );
        std::thread::sleep(Duration::from_millis(12));
    }
}

fn preview(state: &VsrAppState) -> bool {
    state.definition_picker.as_ref().is_some_and(|p| p.preview.is_some())
}

#[test]
fn peek_definition_stdio_dirty_unicode_targets_escape_and_enter() {
    let (_temp, mut state, a, b) = workspace();
    let source = a.join("test.txt");
    let first = a.join("one.txt");
    let second = b.join("test.txt");
    fs::write(&source, "😀call").unwrap();
    fs::write(&first, "\u{feff}heading\r\n😀first\r\n").unwrap();
    state.open_file(&second).unwrap();
    state.active_doc_mut().unwrap().replace_all_text("draft\r\n😀second");
    let origin = state.open_file(&source).unwrap();
    state.active_doc_mut().unwrap().set_cursor_position(Position::new(0, 1));
    let (session, client) = recorder(&mut state, 0, "multi");
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let range = json!({"start":{"line":1,"character":2},"end":{"line":1,"character":7}});
    let one = json!({"uri":path_to_file_uri(&first),"range":range});
    let two = json!({"targetUri":path_to_file_uri(&second),"targetSelectionRange":range,
        "targetRange":{"start":{"line":0,"character":0},"end":{"line":1,"character":7}}});
    configure(&state, &client, &source, json!([one, two]));
    crate::actions::execute_command(&mut state, &ctx, "editor.action.revealDefinition");
    wait(&mut state, &ctx, preview);
    let picker = state.definition_picker.as_ref().unwrap();
    assert_eq!(picker.targets.len(), 2);
    assert_eq!(picker.preview.as_ref().unwrap().position, Position::new(1, 1));
    frame(&mut state, &ctx, Some(Key::ArrowDown));
    wait(&mut state, &ctx, preview);
    let loaded = state.definition_picker.as_ref().unwrap().preview.as_ref().unwrap();
    assert!(loaded.dirty && loaded.lines.iter().any(|(_, text)| text == "😀second"));
    frame(&mut state, &ctx, Some(Key::Escape));
    assert!(!state.lsp_picker_open());
    assert_eq!(state.active_tab, Some(origin));
    assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(0, 1));
    assert_eq!(state.tabs.len(), 2);

    configure(&state, &client, &source, json!([two]));
    crate::actions::execute_command(&mut state, &ctx, "editor.action.peekDefinition");
    wait(&mut state, &ctx, preview);
    frame(&mut state, &ctx, Some(Key::Enter));
    wait(&mut state, &ctx, |s| !s.lsp_picker_open());
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.path.as_ref(), Some(&second));
    assert!(doc.is_dirty());
    assert_eq!(doc.cursor_position(), Position::new(1, 1));
    assert_eq!(fs::read_to_string(&second).unwrap(), "hello");

    state.select_tab(origin);
    configure(&state, &client, &source, one);
    state.request_definition(true);
    wait(&mut state, &ctx, preview);
    fs::write(&first, "different\n😀first").unwrap();
    frame(&mut state, &ctx, Some(Key::Enter));
    wait(&mut state, &ctx, |s| s.definition_picker.as_ref().is_some_and(|p| p.error.is_some()));
    assert_eq!(state.tabs.len(), 2);
    frame(&mut state, &ctx, Some(Key::Escape));
    state.request_definition(false);
    wait(&mut state, &ctx, |s| !s.lsp_picker_open());
    assert_eq!(state.active_doc().unwrap().path.as_ref(), Some(&first));
    assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(1, 1));
    assert_eq!(state.file_snapshots[&first], vsr_workspace::FileSnapshot::capture(&first).unwrap());
    state.select_tab(origin);
    state.request_definition(true);
    state.detach_lsp_session(&session);
    assert!(!state.lsp_picker_open());
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}

#[test]
fn peek_definition_rejects_late_source_and_target_revisions() {
    let (_temp, mut state, a, _) = workspace();
    let source = a.join("test.txt");
    let target = a.join("target.txt");
    fs::write(&source, "😀call").unwrap();
    fs::write(&target, "value").unwrap();
    let dest = state.open_file(&target).unwrap();
    let origin = state.open_file(&source).unwrap();
    state.active_doc_mut().unwrap().set_cursor_position(Position::new(0, 1));
    let (_, client) = recorder(&mut state, 0, "multi");
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let location = json!({"uri":path_to_file_uri(&target),"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":5}}});
    configure(&state, &client, &source, json!(vec![location; 64]));
    state.request_definition(false);
    wait(&mut state, &ctx, preview);
    let p = state.definition_picker.as_ref().unwrap();
    assert!(p.truncated);
    assert_eq!(p.targets.len(), 1);
    let TabContent::Editor(doc) =
        &mut state.tabs.iter_mut().find(|t| t.id == dest).unwrap().content
    else {
        unreachable!()
    };
    doc.insert_text("changed ");
    frame(&mut state, &ctx, Some(Key::Enter));
    assert!(!state.lsp_picker_open());
    assert_eq!(state.active_tab, Some(origin));
    state.request_definition(true);
    state.select_tab(dest);
    state.select_tab(origin);
    assert!(!state.lsp_picker_open());
    state.request_definition(true);
    state.active_doc_mut().unwrap().insert_text("x");
    frame(&mut state, &ctx, None);
    assert!(!state.lsp_picker_open());
    assert_eq!(state.active_tab, Some(origin));
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}

#[test]
fn live_clangd_peek_definition_previews_the_header_without_opening_it() {
    if std::env::var("VSRUSTIUM_TEST_SINGLE_ROOT_CLANGD").as_deref() != Ok("1") {
        return;
    }
    let (_temp, mut state, a, _) = workspace();
    let source = a.join("main.cpp");
    fs::write(a.join("source.hpp"), "int measure();\n").unwrap();
    fs::write(&source, "#include \"source.hpp\"\nint run() { return measure() + MISSING; }\n")
        .unwrap();
    state.open_file(&source).unwrap();
    state.active_doc_mut().unwrap().set_cursor_position(Position::new(1, 20));
    trust::approve(&mut state);
    wait_for(&mut state, |app| {
        app.workspace_diagnostics
            .get(&source)
            .is_some_and(|list| list.iter().any(|d| d.message.contains("MISSING")))
    });
    let client = state.lsp_host.document_client(&source, LanguageId::Cpp).unwrap();
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    state.request_definition(true);
    wait(&mut state, &ctx, preview);
    let p = state.definition_picker.as_ref().unwrap().preview.as_ref().unwrap();
    assert_eq!(p.position, Position::new(0, 4));
    assert_eq!(p.lines[0].1, "int measure();");
    assert_eq!(state.tabs.len(), 1);
    frame(&mut state, &ctx, Some(Key::Escape));
    assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(1, 20));
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}
