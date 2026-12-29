use super::*;
use egui::{Context, Event, Key, Modifiers};
use serde_json::Value;

fn configure(state: &VsrAppState, client: &LspClient, payload: Value) {
    state
        .runtime
        .block_on(client.request("test/symbols", payload, Duration::from_secs(5)))
        .unwrap();
}

fn symbol(name: &str, path: &Path, line: usize, col: usize) -> Value {
    let point = json!({"line":line,"character":col});
    json!({"name":name, "kind":12, "location":{"uri":path_to_file_uri(path),
        "range":{"start":point,"end":point}}, "data":{"command":"do-not-run"}})
}

fn frame(state: &mut VsrAppState, ctx: &Context, events: Vec<Event>) -> Vec<String> {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(298., 342.));
    let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
    state.drain_async_messages();
    let output = ctx.run(input, |ctx| crate::ui::overlays::show(state, ctx));
    assert!(output.platform_output.commands.is_empty());
    output
        .shapes
        .iter()
        .filter_map(|s| {
            let egui::Shape::Text(t) = &s.shape else { return None };
            let text = t.galley.text();
            assert!(!text.contains("do-not-run"));
            screen
                .intersect(s.clip_rect)
                .contains(t.visual_bounding_rect().center())
                .then(|| text.to_owned())
        })
        .collect()
}

fn press(state: &mut VsrAppState, ctx: &Context, key: Key) {
    frame(
        state,
        ctx,
        [true, false]
            .into_iter()
            .map(|pressed| Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            })
            .collect(),
    );
}

fn open(state: &mut VsrAppState, ctx: &Context, query: &str) {
    crate::actions::execute_command(state, ctx, "workbench.action.showAllSymbols");
    frame(state, ctx, vec![]);
    frame(state, ctx, vec![]);
    frame(state, ctx, vec![Event::Text(query.into())]);
    assert_eq!(state.workspace_symbols.as_ref().unwrap().input, query);
}

fn wait(state: &mut VsrAppState, ctx: &Context, done: impl Fn(&VsrAppState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        frame(state, ctx, vec![]);
        if done(state) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{:?}",
            state.workspace_symbols.as_ref().map(|p| p.status)
        );
        std::thread::sleep(Duration::from_millis(12));
    }
}

fn ready(s: &VsrAppState) -> bool {
    s.workspace_symbols.as_ref().is_some_and(|p| !p.rows.is_empty())
}

#[test]
fn workspace_symbols_stdio_scopes_and_navigates_unsaved_and_new_targets() {
    let (_temp, mut state, a, b) = workspace();
    let source = a.join("test.txt");
    let draft = a.join("other.txt");
    let disk = a.join("space and 😀.txt");
    fs::write(&draft, "saved").unwrap();
    fs::write(&disk, "\u{feff}row\r\n😀disk").unwrap();
    let dirty_id = state.open_file(&draft).unwrap();
    state.active_doc_mut().unwrap().replace_all_text("draft\n😀hello");
    let origin = state.open_file(&source).unwrap();
    let ctx = Context::default();
    let (_, client) = recorder(&mut state, 0, "symbols");
    crate::actions::execute_command(&mut state, &ctx, "workbench.action.showAllSymbols");
    assert!(!state.lsp_picker_open(), "a registered client alone is not trust");
    state.lsp_host.local_trusted = true;
    state.active_doc_mut().unwrap().insert_text("😀");
    let mut invalid = symbol("outside", &source, 0, 0);
    invalid["location"]["uri"] = json!("https://example.invalid/");
    let mut partial = symbol("partial", &source, 0, 0);
    partial["location"].as_object_mut().unwrap().remove("range");
    configure(
        &state,
        &client,
        json!({
            "test":[invalid,partial,symbol("foreign",&b.join("test.txt"),0,0),
                symbol("different language",&a.join("x.py"),0,0),
                symbol("one",&source,0,0), symbol("two\u{202e}",&draft,1,2),symbol("one",&source,0,0)],
            "disk":[symbol("disk",&disk,1,2)]
        }),
    );
    open(&mut state, &ctx, "test");
    wait(&mut state, &ctx, ready);
    let picker = state.workspace_symbols.as_ref().unwrap();
    assert_eq!(picker.rows.len(), 2);
    assert_eq!(picker.rows[1].label, "two\\u{202e}");
    assert!(picker.scope.contains("alpha"));
    let record = dump(&state, &client);
    let events = record[1].as_array().unwrap();
    assert_eq!(events[events.len() - 2][0], "didChange");
    assert_eq!(events.last().unwrap()[0], "workspace/symbol");
    frame(&mut state, &ctx, vec![]);
    let labels = frame(&mut state, &ctx, vec![]);
    assert!(labels.iter().any(|s| s.contains("two")), "{labels:?}");
    press(&mut state, &ctx, Key::ArrowDown);
    press(&mut state, &ctx, Key::Enter);
    wait(&mut state, &ctx, |s| !s.lsp_picker_open());
    assert_eq!(state.active_tab, Some(dirty_id));
    let doc = state.active_doc().unwrap();
    assert!(doc.is_dirty());
    assert_eq!(doc.cursor_position(), Position::new(1, 1));
    assert_eq!(fs::read_to_string(&draft).unwrap(), "saved");
    state.navigate_history("workbench.action.navigateBack", &ctx);
    assert_eq!(state.active_tab, Some(origin));
    open(&mut state, &ctx, "disk");
    wait(&mut state, &ctx, ready);
    press(&mut state, &ctx, Key::Enter);
    wait(&mut state, &ctx, |s| !s.lsp_picker_open());
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.path.as_ref(), Some(&disk));
    assert_eq!(doc.cursor_position(), Position::new(1, 1));
    assert_eq!(state.lsp_host.clients.len(), 1);
}

#[test]
fn workspace_symbols_debounce_cancel_late_reply_and_session_change() {
    let (_temp, mut state, a, _) = workspace();
    let source = a.join("test.txt");
    state.open_file(&source).unwrap();
    let (_, client) = recorder(&mut state, 0, "symbols");
    state.lsp_host.local_trusted = true;
    let ctx = Context::default();
    configure(
        &state,
        &client,
        json!({"hold":[symbol("late",&source,0,3)],"holdx":null,
        "holdxy":[symbol("fresh",&source,0,1)]}),
    );
    open(&mut state, &ctx, "ho");
    frame(&mut state, &ctx, vec![Event::Text("ld".into())]);
    wait(&mut state, &ctx, |s| {
        dump(s, &client)[1].as_array().unwrap().iter().any(|e| e[1] == "hold")
    });
    frame(&mut state, &ctx, vec![Event::Text("x".into())]);
    wait(&mut state, &ctx, |s| {
        s.workspace_symbols.as_ref().unwrap().status.starts_with("No matching")
    });
    let record = dump(&state, &client);
    let events = record[1].as_array().unwrap();
    assert!(!events.iter().any(|e| e[1] == "ho"));
    let id = &events.iter().find(|e| e[1] == "hold").unwrap()[2];
    assert!(events.iter().any(|e| e[0] == "$/cancelRequest" && &e[1] == id));
    frame(&mut state, &ctx, vec![Event::Text("y".into())]);
    wait(&mut state, &ctx, ready);
    assert_eq!(state.workspace_symbols.as_ref().unwrap().rows[0].label, "fresh");
    state.lsp_host.sessions.insert((LanguageId::PlainText, 0), Arc::new(()));
    press(&mut state, &ctx, Key::Enter);
    assert!(!state.lsp_picker_open());
    assert_eq!(state.active_doc().unwrap().cursor_position(), Position::zero());
    open(&mut state, &ctx, "hold");
    press(&mut state, &ctx, Key::Escape);
    assert!(!state.lsp_picker_open());
}

#[test]
fn workspace_symbols_do_not_send_queries_to_non_utf16_servers() {
    let (_temp, mut state, a, _) = workspace();
    state.open_file(&a.join("test.txt")).unwrap();
    let (_, client) = recorder(&mut state, 0, "symbols8");
    state.lsp_host.local_trusted = true;
    state.show_workspace_symbols();
    assert!(!state.lsp_picker_open());
    assert!(!client.supports_workspace_symbols());
}

#[test]
fn workspace_symbols_reject_split_surrogates_stale_buffers_and_links() {
    let (_temp, mut state, a, b) = workspace();
    let target = a.join("other.txt");
    fs::write(&target, "😀abc").unwrap();
    state.open_file(&target).unwrap();
    let origin = state.open_file(&a.join("test.txt")).unwrap();
    let (_, client) = recorder(&mut state, 0, "symbols");
    state.lsp_host.local_trusted = true;
    let ctx = Context::default();
    configure(
        &state,
        &client,
        json!({"bad":[symbol("bad",&target,0,1)],
        "valid":[symbol("x",&target,0,2)], "link":[symbol("link",&a.join("link.txt"),0,0)]}),
    );
    open(&mut state, &ctx, "bad");
    wait(&mut state, &ctx, ready);
    press(&mut state, &ctx, Key::Enter);
    wait(&mut state, &ctx, |s| {
        s.workspace_symbols.as_ref().unwrap().status.starts_with("Cannot open")
    });
    press(&mut state, &ctx, Key::Escape);
    open(&mut state, &ctx, "valid");
    wait(&mut state, &ctx, ready);
    let TabContent::Editor(doc) =
        &mut state.tabs.iter_mut().find(|t| t.file_path() == Some(&target)).unwrap().content
    else {
        unreachable!()
    };
    doc.insert_text("stale");
    press(&mut state, &ctx, Key::Enter);
    assert!(state.workspace_symbols.as_ref().unwrap().status.contains("changed"));
    press(&mut state, &ctx, Key::Escape);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(b.join("test.txt"), a.join("link.txt")).unwrap();
        open(&mut state, &ctx, "link");
        wait(&mut state, &ctx, ready);
        press(&mut state, &ctx, Key::Enter);
        wait(&mut state, &ctx, |s| {
            s.workspace_symbols.as_ref().unwrap().status.starts_with("Cannot open")
        });
        press(&mut state, &ctx, Key::Escape);
    }
    let _ = b;
    assert_eq!(state.active_tab, Some(origin));
    assert_eq!(state.tabs.len(), 2);
}
