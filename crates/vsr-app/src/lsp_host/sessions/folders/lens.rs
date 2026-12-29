use super::*;
use egui::{Context, Key};
use serde_json::Value;
mod rust;

fn configure(state: &VsrAppState, client: &LspClient, payload: Value) {
    state.runtime.block_on(client.request("test/lenses", payload, Duration::from_secs(4))).unwrap();
}

fn frame(state: &mut VsrAppState, ctx: &Context, key: Option<Key>) -> Vec<String> {
    let events = key
        .into_iter()
        .flat_map(|key| {
            [true, false].map(|pressed| egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
        })
        .collect();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(288., 340.));
    let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
    state.drain_async_messages();
    let output = ctx.run(input, |ctx| crate::ui::overlays::show(state, ctx));
    assert!(output.platform_output.commands.is_empty());
    output
        .shapes
        .iter()
        .filter_map(|s| {
            let egui::Shape::Text(t) = &s.shape else { return None };
            screen
                .intersect(s.clip_rect)
                .contains(t.visual_bounding_rect().center())
                .then(|| t.galley.text().to_owned())
        })
        .collect()
}

fn run(state: &mut VsrAppState, ctx: &Context) {
    crate::actions::execute_command(state, ctx, "editor.action.showCodeLenses");
}

fn wait(state: &mut VsrAppState, ctx: &Context) {
    let end = Instant::now() + Duration::from_secs(12);
    while state.lens_picker.as_ref().unwrap().rows.is_none() {
        frame(state, ctx, None);
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(8));
    }
}

fn range(line: usize, col: usize) -> Value {
    let p = json!({"line":line,"character":col});
    json!({"start":p,"end":p})
}

fn title(line: usize, col: usize, title: &str) -> Value {
    json!({"range":range(line,col),"command":{"title":title,"command":"unsafe.cmd","arguments":["file:///secret"]}})
}

#[test]
fn code_lens_stdio_orders_edits_resolves_only_valid_ranges_and_navigates_locally() {
    let (_temp, mut state, a, _) = workspace();
    let path = a.join("test.txt");
    fs::write(&path, "hello\r\n").unwrap();
    let id = state.open_file(&path).unwrap();
    let ctx = Context::default();
    run(&mut state, &ctx);
    assert!(!state.lsp_picker_open());
    let (_, client) = recorder(&mut state, 0, "lens");
    state.active_doc_mut().unwrap().replace_all_text("draft\r\n😀hello");
    let draft = state.active_doc().unwrap().buffer.text();
    assert_eq!(draft, "draft\r\n😀hello");
    let mut lenses = vec![title(0, 0, "Count\u{202e}\n"), json!({"range": range(1,1), "data": 99})];
    lenses.extend((0..6).map(|id| json!({"range":range(1,2),"data":id,"uri":"file:///secret"})));
    configure(
        &state,
        &client,
        json!({
            "items":lenses,
            "replies":[title(1,2,"2 references"),title(0,2,"moved"),null,title(1,2,"other")],
        }),
    );
    run(&mut state, &ctx);
    wait(&mut state, &ctx);
    let picker = state.lens_picker.as_ref().unwrap();
    let rows = picker.rows.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(rows.items.len(), 3);
    assert_eq!(rows.skipped, 5);
    assert_eq!(rows.items[0].1, "Count\\u{202e}\\u{a}");
    assert_eq!(rows.items[1].0, Position::new(1, 1));
    // Let the modal settle after replacing the spinner with a list.
    frame(&mut state, &ctx, None);
    let labels = frame(&mut state, &ctx, None);
    assert!(labels.iter().any(|s| s.contains("2 references")), "{labels:?}");
    assert!(!labels.iter().any(|s| s.contains("unsafe.cmd") || s.contains("secret")));
    let record = dump(&state, &client);
    let events = record[1].as_array().unwrap();
    assert_eq!(events[1], json!(["didChange", path_to_file_uri(&path), draft]));
    assert_eq!(events[2][0], "textDocument/codeLens");
    assert_eq!(events[2][1], json!({"textDocument":{"uri":path_to_file_uri(&path)}}));
    assert_eq!(events.len(), 7);
    for (i, event) in events[3..].iter().enumerate() {
        assert_eq!(*event, json!(["codeLens/resolve",{"data":i,"range":range(1,2)}]));
    }
    frame(&mut state, &ctx, Some(Key::ArrowDown));
    frame(&mut state, &ctx, Some(Key::Enter));
    assert!(!state.lsp_picker_open());
    assert_eq!(state.active_tab, Some(id));
    assert_eq!(state.tabs.len(), 1);
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.cursor_position(), Position::new(1, 1));
    assert_eq!(doc.buffer.text(), draft);
    assert!(doc.is_dirty());
    assert_eq!(fs::read_to_string(path).unwrap(), "hello\r\n");
    assert_eq!(dump(&state, &client), record);
}

#[test]
fn code_lens_rejects_late_answers_edits_tab_switches_and_server_replacement() {
    let (_temp, mut state, a, b) = workspace();
    let other = state.open_file(&b.join("test.txt")).unwrap();
    let id = state.open_file(&a.join("test.txt")).unwrap();
    let (_, client) = recorder(&mut state, 0, "lens");
    let ctx = Context::default();
    let data = json!([title(0, 3, "late")]);
    configure(&state, &client, json!({"hold":true, "items":data}));
    run(&mut state, &ctx);
    let event = |state: &VsrAppState, method: &str| {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let record = dump(state, &client);
            if let Some(found) = record[1].as_array().unwrap().iter().find(|e| e[0] == method) {
                break found.clone();
            }
            assert!(Instant::now() < end, "{record}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let request = event(&state, "textDocument/codeLens");
    frame(&mut state, &ctx, Some(Key::Escape));
    assert!(!state.lsp_picker_open());
    assert_eq!(event(&state, "$/cancelRequest")[1], request[2]);
    configure(&state, &client, json!({"items":data}));
    run(&mut state, &ctx);
    wait(&mut state, &ctx);
    state.active_doc_mut().unwrap().insert_text("x");
    let original = state.active_doc().unwrap().cursor_position();
    state.go_to_lens(0);
    assert_eq!(state.active_doc().unwrap().cursor_position(), original);
    assert!(!state.lsp_picker_open());
    run(&mut state, &ctx);
    state.select_tab(other);
    state.select_tab(id);
    assert!(!state.lsp_picker_open());
    run(&mut state, &ctx);
    wait(&mut state, &ctx);
    state.lsp_host.sessions.insert((LanguageId::PlainText, 0), Arc::new(()));
    frame(&mut state, &ctx, Some(Key::Enter));
    assert_eq!(state.active_doc().unwrap().cursor_position(), original);
    assert!(!state.lsp_picker_open());
}

#[test]
fn code_lens_invalid_oversized_null_and_utf8_providers() {
    let ctx = Context::default();
    let (_temp, mut state, a, _) = workspace();
    state.open_file(&a.join("test.txt")).unwrap();
    let (_, client) = recorder(&mut state, 0, "lens");
    for items in [
        json!({"bad":"response"}),
        json!(vec![title(0, 0, "x"); 257]),
        json!([title(0, 0, &"x".repeat(265000))]),
    ] {
        configure(&state, &client, json!({"items":items}));
        run(&mut state, &ctx);
        wait(&mut state, &ctx);
        assert!(state.lens_picker.as_ref().unwrap().rows.as_ref().unwrap().is_err());
    }
    configure(&state, &client, json!({"items":null}));
    run(&mut state, &ctx);
    wait(&mut state, &ctx);
    assert!(state
        .lens_picker
        .as_ref()
        .unwrap()
        .rows
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap()
        .items
        .is_empty());
    frame(&mut state, &ctx, Some(Key::Escape));
    let (_temp2, mut second, a, _) = workspace();
    second.open_file(&a.join("test.txt")).unwrap();
    let (_, utf8) = recorder(&mut second, 0, "lens8");
    assert!(!utf8.supports_code_lens());
    run(&mut second, &ctx);
    assert!(!second.lsp_picker_open());
}
