use super::*;
use egui::{Context, Event, Key, Modifiers, RawInput};
use serde_json::Value;
use vsr_editor::Cursor;

fn configure(state: &VsrAppState, client: &LspClient, payload: Value) {
    rpc(state, client, "test/completion", payload);
}

fn rpc(state: &VsrAppState, client: &LspClient, method: &str, payload: Value) {
    state.runtime.block_on(client.request(method, payload, Duration::from_secs(5))).unwrap();
}

fn trigger(state: &mut VsrAppState, ctx: &Context) {
    state.editor_focused = true;
    crate::actions::execute_command(state, ctx, "editor.action.triggerSuggest");
    assert!(state.completion_popup.source.is_some());
}

fn wait(state: &mut VsrAppState) {
    wait_for(state, |s| s.completion_popup.open || s.completion_popup.source.is_none());
}

fn key_events((key, modifiers): (Key, Modifiers)) -> [Event; 2] {
    [true, false].map(|pressed| Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    })
}

fn frame(state: &mut VsrAppState, ctx: &Context, press: Option<(Key, Modifiers)>) -> Vec<String> {
    frame_events(state, ctx, press.into_iter().flat_map(key_events).collect())
}

fn frame_events(state: &mut VsrAppState, ctx: &Context, events: Vec<Event>) -> Vec<String> {
    let input = RawInput {
        events,
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(520., 380.))),
        ..Default::default()
    };
    let index = state.tabs.iter().position(|t| Some(t.id) == state.active_tab).unwrap();
    let result = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui::code_editor::show(state, ui, index, true);
        });
    });
    result
        .shapes
        .into_iter()
        .filter_map(|s| {
            let egui::Shape::Text(t) = s.shape else { return None };
            s.clip_rect
                .contains(t.visual_bounding_rect().center())
                .then(|| t.galley.text().to_owned())
        })
        .collect()
}

fn range(start: usize, end: usize) -> Value {
    json!({"start":{"line":1,"character":start},"end":{"line":1,"character":end}})
}

#[test]
fn completion_stdio_flushes_the_draft_and_applies_one_valid_edit_by_keyboard() {
    let (_temp, mut state, a, _) = workspace();
    let path = a.join("test.txt");
    let original = "heading\r\n😀a.old!\r\n";
    let edited = "heading\r\n😀a.приTail!\r\n";
    fs::write(&path, original).unwrap();
    state.open_file(&path).unwrap();
    let (_, client) = recorder(&mut state, 0, "completion");
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let doc = state.active_doc_mut().unwrap();
    doc.replace_all_text(edited);
    doc.set_cursor_position(Position::new(1, 6));
    let before = doc.primary_cursor();
    let invalid =
        json!({"label":"bad","filterText":"при","textEdit":{"newText":"bad","range":range(1,7)}});
    let mut items = vec![invalid; 45];
    items.extend([
        json!({"label":"command","command":{"command":"not.allowed"}}),
        json!({"label":"additional","additionalTextEdits":[{"range":range(0,0),"newText":"import"}]}),
        json!({"label":"snippet","insertTextFormat":2,"insertText":"$1"}),
        json!({"label":"wrong","sortText":"a","filterText":"different"}),
        json!({"label":"Public label","filterText":"привет","sortText":"z","insertText":"ignore",
            "textEdit":{"insert":range(4,7),"replace":range(4,11),"newText":"done"}})
    ]);
    configure(&state, &client, json!({"result":{"isIncomplete":false,"items":items}}));
    for (key, modifiers, after) in [
        (Key::Tab, Modifiers::NONE, "heading\r\n😀a.doneTail!\r\n"),
        (Key::Enter, Modifiers::SHIFT, "heading\r\n😀a.done!\r\n"),
    ] {
        trigger(&mut state, &ctx);
        wait(&mut state);
        assert!(state.completion_popup.open);
        assert_eq!(state.completion_popup.items.len(), 2);
        assert_eq!(state.completion_popup.items[0].label, "Public label");
        frame(&mut state, &ctx, None);
        let labels = frame(&mut state, &ctx, None);
        assert!(labels.iter().any(|s| s == "Public label"), "{labels:?}");
        assert!(labels.iter().any(|s| s.contains("Shift+Enter")));
        frame(&mut state, &ctx, Some((key, modifiers)));
        assert!(!state.completion_popup.open);
        let doc = state.active_doc_mut().unwrap();
        assert_eq!(doc.buffer.text(), after);
        assert!(!doc.has_journal());
        assert!(doc.undo());
        assert_eq!(doc.primary_cursor(), before);
        assert_eq!(doc.buffer.text(), edited);
    }
    let wire = dump(&state, &client);
    let events = wire[1].as_array().unwrap();
    let uri = path_to_file_uri(&path);
    assert_eq!(events[0], json!(["didOpen", uri, original]));
    assert_eq!(events[1], json!(["didChange", uri, edited]));
    assert_eq!(
        events[2],
        json!(["textDocument/completion",{
            "textDocument":{"uri":uri},"position":{"line":1,"character":7}
        }])
    );
    assert_eq!(events[3], json!(["didChange", uri, "heading\r\n😀a.doneTail!\r\n"]));
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    state.lsp_host.shutdown_all();
}

#[test]
fn completion_stdio_handles_keys_in_order_and_preserves_editor_shortcuts() {
    let (_temp, mut state, a, _) = workspace();
    let path = a.join("test.txt");
    fs::write(&path, "    hello").unwrap();
    state.open_file(&path).unwrap();
    let (_, client) = recorder(&mut state, 0, "completion");
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    configure(&state, &client, json!({"result":[{"label":"A"},{"label":"B"},{"label":"C"}]}));
    let doc = state.active_doc_mut().unwrap();
    doc.tab_size = 4;
    doc.cursors = vec![Cursor::collapsed(0), Cursor::collapsed(6)];
    let cursors = doc.cursors.clone();
    trigger(&mut state, &ctx);
    wait(&mut state);
    assert!(state.completion_popup.open);
    frame(&mut state, &ctx, Some((Key::Escape, Modifiers::NONE)));
    assert!(state.completion_popup.source.is_none());
    assert_eq!(state.active_doc().unwrap().cursors, cursors);

    state.active_doc_mut().unwrap().cursors = vec![Cursor::collapsed(4)];
    trigger(&mut state, &ctx);
    wait(&mut state);
    assert!(state.completion_popup.open);
    frame(&mut state, &ctx, Some((Key::Tab, Modifiers::SHIFT)));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "hello");
    assert!(!state.completion_popup.open);

    state.active_doc_mut().unwrap().cursors = vec![Cursor::collapsed(0)];
    trigger(&mut state, &ctx);
    wait(&mut state);
    assert!(state.completion_popup.open);
    let events = [Key::ArrowDown, Key::ArrowDown, Key::Enter]
        .into_iter()
        .flat_map(|key| key_events((key, Modifiers::NONE)))
        .collect();
    frame_events(&mut state, &ctx, events);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "Chello");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "hello");

    trigger(&mut state, &ctx);
    wait(&mut state);
    assert!(state.completion_popup.open);
    let mut events = vec![Event::Text("x".into())];
    events.extend(key_events((Key::Enter, Modifiers::NONE)));
    frame_events(&mut state, &ctx, events);
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.buffer.text(), format!("x{}hello", doc.line_ending().as_str()));
    assert!(state.completion_popup.source.is_none());
    state.lsp_host.shutdown_all();
}

#[test]
fn completion_stdio_reveals_the_selected_row_on_navigation_and_reopening() {
    let (_temp, mut state, a, _) = workspace();
    state.open_file(&a.join("test.txt")).unwrap();
    let (_, client) = recorder(&mut state, 0, "completion");
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let items = (0..40).map(|i| json!({"label":format!("option-{i:02}")})).collect::<Vec<_>>();
    configure(&state, &client, json!({"result":items}));
    trigger(&mut state, &ctx);
    wait(&mut state);
    frame(&mut state, &ctx, None);
    frame(&mut state, &ctx, Some((Key::ArrowUp, Modifiers::NONE)));
    let visible = frame(&mut state, &ctx, None);
    assert_eq!(state.completion_popup.selected, 39);
    assert!(visible.iter().any(|s| s == "option-39"), "{visible:?}");
    frame(&mut state, &ctx, Some((Key::Escape, Modifiers::NONE)));
    trigger(&mut state, &ctx);
    wait(&mut state);
    frame(&mut state, &ctx, None);
    let visible = frame(&mut state, &ctx, None);
    assert_eq!(state.completion_popup.selected, 0);
    assert!(visible.iter().any(|s| s == "option-00"), "{visible:?}");
    state.lsp_host.shutdown_all();
}

#[test]
fn completion_stdio_rechecks_the_document_cursors_version_language_and_session() {
    let (_temp, mut state, a, _) = workspace();
    let path = a.join("test.txt");
    state.open_file(&path).unwrap();
    let (_, client) = recorder(&mut state, 0, "completion");
    let ctx = Context::default();
    configure(&state, &client, json!({"result":[{"label":"never"}]}));
    let document = state.active_doc().unwrap().id;
    let version = state.active_doc().unwrap().version;
    let cursors = state.active_doc().unwrap().cursors.clone();
    for before_receive in [true, false] {
        for change in 0..5 {
            trigger(&mut state, &ctx);
            if !before_receive {
                wait(&mut state);
                assert!(state.completion_popup.open);
            }
            let doc = state.active_doc_mut().unwrap();
            match change {
                0 => doc.id = vsr_core::DocumentId::new(document.0 + 1),
                1 => doc.version += 1,
                2 => doc.language = LanguageId::Rust,
                3 => doc.cursors = vec![Cursor::collapsed(1)],
                _ => doc.cursors = vec![Cursor::selection(2, 0)],
            }
            if before_receive {
                wait(&mut state);
                assert!(!state.completion_popup.open);
            }
            assert!(!state.accept_completion(0, false));
            let doc = state.active_doc_mut().unwrap();
            assert_eq!(doc.buffer.text(), "hello");
            doc.id = document;
            doc.version = version;
            doc.language = LanguageId::PlainText;
            doc.cursors.clone_from(&cursors);
        }
    }
    // Returning to exactly the same document, version and position must not
    // bring back either a pending or a visible suggestion.
    for pending in [true, false] {
        trigger(&mut state, &ctx);
        if !pending {
            wait(&mut state);
            assert!(state.completion_popup.open);
        }
        state.new_untitled_tab();
        state.open_file(&path).unwrap();
        assert_eq!(state.active_doc().unwrap().id, document);
        assert!(state.completion_popup.source.is_none());
        assert!(!state.accept_completion(0, false));
    }
    trigger(&mut state, &ctx);
    wait(&mut state);
    assert!(state.completion_popup.open);
    state.lsp_host.shutdown_all();
    assert!(!state.accept_completion(0, false));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "hello");
}

#[test]
fn completion_stdio_rejects_an_older_request_at_the_same_position_and_other_encodings() {
    for mode in ["completion8", "completion"] {
        let (_temp, mut state, a, _) = workspace();
        let path = a.join("test.txt");
        state.open_file(&path).unwrap();
        let (_, client) = recorder(&mut state, 0, mode);
        let ctx = Context::default();
        configure(&state, &client, json!({"hold":mode=="completion","result":[{"label":"old"}]}));
        trigger(&mut state, &ctx);
        if mode == "completion8" {
            wait(&mut state);
            assert!(!state.completion_popup.open);
            assert_eq!(dump(&state, &client)[1].as_array().unwrap().len(), 1);
        } else {
            wait_for(&mut state, |s| dump(s, &client)[1].as_array().unwrap().len() == 2);
            configure(&state, &client, json!({"result":[{"label":"new"}]}));
            trigger(&mut state, &ctx);
            rpc(&state, &client, "test/releaseCompletion", json!({}));
            wait(&mut state);
            assert_eq!(state.completion_popup.items[0].label, "new");
            assert!(state.accept_completion(0, false));
            assert_eq!(state.active_doc().unwrap().buffer.text(), "newhello");
        }
        state.lsp_host.shutdown_all();
    }
}

#[test]
fn live_clangd_completion_replaces_the_requested_prefix_exactly_once() {
    if std::env::var("VSRUSTIUM_TEST_SINGLE_ROOT_CLANGD").as_deref() != Ok("1") {
        return;
    }
    let (_temp, mut state, a, _) = workspace();
    let path = a.join("main.cpp");
    let original = "int main() {\r\n  int orbitRadius = 42;\r\n  return /*😀*/ orbi;\r\n}\r\n";
    fs::write(&path, original).unwrap();
    state.open_file(&path).unwrap();
    let column = "  return /*😀*/ orbi".chars().count();
    state.active_doc_mut().unwrap().set_cursor_position(Position::new(2, column));
    trust::approve(&mut state);
    wait_for(&mut state, |s| {
        s.workspace_diagnostics
            .get(&path)
            .is_some_and(|ds| ds.iter().any(|d| d.message.contains("orbi")))
    });
    let client = state.lsp_host.document_client(&path, LanguageId::Cpp).unwrap();
    trigger(&mut state, &Context::default());
    wait(&mut state);
    let i = state
        .completion_popup
        .items
        .iter()
        .position(|item| item.text_edit.is_some() && item.insertion() == "orbitRadius")
        .expect("clangd should send a plain edit for the local variable");
    assert!(state.accept_completion(i, false));
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), original.replace("orbi;", "orbitRadius;"));
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), original);
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}
