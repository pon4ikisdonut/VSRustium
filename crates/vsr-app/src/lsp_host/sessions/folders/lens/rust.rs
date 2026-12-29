use super::*;

fn target(path: &Path, line: usize, column: usize) -> Value {
    json!({"uri":path_to_file_uri(path), "range":range(line,column)})
}

fn lens(path: &Path, locations: Value) -> Value {
    json!({
        "range":{"start":{"line":0,"character":0},"end":{"line":1,"character":1}},
        "command":{"title":"implementations","command":"rust-analyzer.showReferences",
          "arguments":[path_to_file_uri(path),{"line":0,"character":6},locations]}
    })
}

fn until(state: &mut VsrAppState, ctx: &Context, done: impl Fn(&VsrAppState) -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    while !done(state) {
        frame(state, ctx, None);
        assert!(
            Instant::now() < end,
            "{:?}",
            state.definition_picker.as_ref().and_then(|p| p.error.as_ref())
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn rust_reference_lens_stdio_checks_scope_and_peeks_unsaved_and_new_files() {
    let (_temp, mut state, a, b) = workspace();
    let source = a.join("lib.rs");
    let draft = a.join("dirty.rs");
    let disk = a.join("other impl.rs");
    fs::write(&source, "trait Orbit {\n}\n").unwrap();
    fs::write(&draft, "saved").unwrap();
    fs::write(&disk, "// comment\r\nimpl Orbit for () {}\r\n").unwrap();
    let dirty = state.open_file(&draft).unwrap();
    state.active_doc_mut().unwrap().replace_all_text("draft\n😀impl Orbit for A {}");
    let origin = state.open_file(&source).unwrap();
    let (_, client) = recorder(&mut state, 0, "rust-lens");
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    run(&mut state, &ctx);
    assert!(!state.lsp_picker_open(), "untrusted Rust session");
    state.lsp_host.local_trusted = true;
    let resolved = lens(
        &source,
        json!([
            target(&draft,1,2),target(&draft,1,2),target(&disk,1,0),
            target(&b.join("foreign.rs"),0,0),target(&a.join("another.py"),0,0),
            {"uri":"https://example.invalid/", "range":range(0,0)},
            {"uri":"file://server/path/", "range":range(0,0)}
        ]),
    );
    configure(
        &state,
        &client,
        json!({"items":[{"range":resolved["range"],"data":0}],"replies":[resolved]}),
    );
    run(&mut state, &ctx);
    wait(&mut state, &ctx);
    let picker = state.lens_picker.as_ref().unwrap();
    let items = &picker.rows.as_ref().unwrap().as_ref().unwrap().items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].2.as_ref().unwrap().len(), 2);
    frame(&mut state, &ctx, Some(Key::Enter));
    until(&mut state, &ctx, |s| s.definition_picker.as_ref().is_some_and(|p| p.preview.is_some()));
    let picker = state.definition_picker.as_ref().unwrap();
    assert_eq!(picker.targets.len(), 2);
    assert_eq!(picker.rust_root.as_ref(), Some(&a));
    let preview = picker.preview.as_ref().unwrap();
    assert!(preview.dirty);
    assert_eq!(preview.position, Position::new(1, 1));
    assert_eq!(state.active_tab, Some(origin));
    frame(&mut state, &ctx, Some(Key::Enter));
    until(&mut state, &ctx, |s| !s.lsp_picker_open());
    assert_eq!(state.active_tab, Some(dirty));
    assert!(state.active_doc().unwrap().is_dirty());
    assert_eq!(fs::read_to_string(&draft).unwrap(), "saved");
    state.navigate_history("workbench.action.navigateBack", &ctx);
    assert_eq!(state.active_tab, Some(origin));
    run(&mut state, &ctx);
    wait(&mut state, &ctx);
    state.go_to_lens(0);
    frame(&mut state, &ctx, Some(Key::ArrowDown));
    until(&mut state, &ctx, |s| {
        s.definition_picker.as_ref().is_some_and(|p| p.selected == 1 && p.preview.is_some())
    });
    frame(&mut state, &ctx, Some(Key::Enter));
    until(&mut state, &ctx, |s| !s.lsp_picker_open());
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.path.as_ref(), Some(&disk));
    assert_eq!(doc.cursor_position(), Position::new(1, 0));
    assert_eq!(state.lsp_host.clients.len(), 1);
    assert!(dump(&state, &client)[1]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e[0] == "codeLens/resolve"));
}

#[test]
fn rust_reference_lens_refuses_changed_preview_and_invalid_utf16() {
    let (_temp, mut state, a, _) = workspace();
    let source = a.join("lib.rs");
    let disk = a.join("other.rs");
    fs::write(&source, "trait Orbit {\n}\n").unwrap();
    fs::write(&disk, "😀impl Orbit for () {}\n").unwrap();
    let origin = state.open_file(&source).unwrap();
    let (_, client) = recorder(&mut state, 0, "rust-lens");
    state.lsp_host.local_trusted = true;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let item = lens(&source, json!([target(&disk, 0, 1), target(&disk, 0, 2)]));
    configure(&state, &client, json!({"items":[item]}));
    run(&mut state, &ctx);
    wait(&mut state, &ctx);
    state.go_to_lens(0);
    until(&mut state, &ctx, |s| s.definition_picker.as_ref().is_some_and(|p| p.error.is_some()));
    assert_eq!(state.active_tab, Some(origin));
    frame(&mut state, &ctx, Some(Key::ArrowDown));
    until(&mut state, &ctx, |s| s.definition_picker.as_ref().is_some_and(|p| p.preview.is_some()));
    fs::write(&disk, "😀a replacement\n").unwrap();
    frame(&mut state, &ctx, Some(Key::Enter));
    until(&mut state, &ctx, |s| s.definition_picker.as_ref().is_some_and(|p| p.error.is_some()));
    assert_eq!(state.active_tab, Some(origin));
    assert_eq!(state.tabs.len(), 1);
    frame(&mut state, &ctx, Some(Key::Escape));
    assert!(!state.lsp_picker_open());
}

const TRAIT: &str = "mod satellite;\r\npub trait Orbit {}\r\n";
const IMPLEMENTATIONS: &str =
    "impl crate::Orbit for u8 {}\r\n\r\nimpl crate::Orbit for bool {}\r\n";

fn orbit(a: &Path) -> (PathBuf, PathBuf) {
    fs::create_dir(a.join("src")).unwrap();
    let name = "Орбита (Orbit)!'.rs";
    fs::write(
        a.join("Cargo.toml"),
        format!("[package]\nname='orbit'\nversion='0.1.0'\nedition='2021'\n[lib]\npath=\"src/{name}\"\n"),
    )
    .unwrap();
    let source = a.join("src").join(name);
    let target = a.join("src/satellite.rs");
    fs::write(&source, TRAIT).unwrap();
    fs::write(&target, IMPLEMENTATIONS).unwrap();
    (source, target)
}

#[test]
fn rust_reference_lens_requeries_the_open_uri_after_an_empty_resolution() {
    let (_temp, mut state, a, _) = workspace();
    let (source, disk) = orbit(&a);
    state.open_file(&source).unwrap();
    let (_, client) = recorder(&mut state, 0, "rust-lens");
    state.lsp_host.local_trusted = true;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let uri = path_to_file_uri(&source);
    // rust-analyzer may encode punctuation differently from didOpen.
    let alternate = uri.replace("%28Orbit%29%21%27", "(Orbit)!'");
    assert_ne!(alternate, uri);
    for (count, locations) in
        [(0, json!([])), (2, json!([target(&disk, 2, 0), target(&disk, 0, 0)]))]
    {
        let mut reply = lens(&source, locations);
        reply["range"] = range(1, 10);
        reply["command"]["arguments"][0] = json!(alternate);
        reply["command"]["arguments"][1] = json!({"line":1, "character":10});
        configure(
            &state,
            &client,
            json!({
                "items":[{"range":reply["range"],"data":0}], "replies":[reply]
            }),
        );
        run(&mut state, &ctx);
        wait(&mut state, &ctx);
        let rows = state.lens_picker.as_ref().unwrap().rows.as_ref().unwrap().as_ref().unwrap();
        assert_eq!((rows.items.len(), rows.skipped), (1, 0));
        assert_eq!(rows.items[0].2.as_ref().unwrap().len(), count);
        if count == 0 {
            frame(&mut state, &ctx, Some(Key::Escape));
            assert!(!state.lsp_picker_open());
        }
    }
    let record = dump(&state, &client);
    let events = record[1].as_array().unwrap();
    assert_eq!(events.len(), 5);
    assert_eq!(events[0], json!(["didOpen", uri, TRAIT]));
    for i in [1, 3] {
        assert_eq!(events[i][0], "textDocument/codeLens");
        assert_eq!(events[i][1]["textDocument"]["uri"], uri);
        assert_eq!(events[i + 1][0], "codeLens/resolve");
    }
    state.go_to_lens(0);
    let picker = state.definition_picker.as_ref().unwrap();
    assert_eq!(picker.targets.len(), 2);
    assert_eq!(picker.targets[0].range.start, Position::zero());
    assert_eq!(picker.targets[1].range.start, Position::new(2, 0));
    until(&mut state, &ctx, |s| s.definition_picker.as_ref().is_some_and(|p| p.preview.is_some()));
    frame(&mut state, &ctx, Some(Key::Escape));
    assert!(!state.lsp_picker_open());
}

#[test]
fn live_rust_reference_lens_round_trips_local_paths_and_orders_implementations() {
    if std::env::var("VSRUSTIUM_TEST_RUST_ANALYZER").as_deref() != Ok("1") {
        return;
    }
    let (_temp, mut state, a, _) = workspace();
    let (source, target) = orbit(&a);
    let tab = state.open_file(&source).unwrap();
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    crate::lsp_host::trust::approve(&mut state);
    wait_for(&mut state, |app| app.lsp_host.document_client(&source, LanguageId::Rust).is_some());
    let client = state.lsp_host.document_client(&source, LanguageId::Rust).unwrap();
    assert!(client.supports_rust_reference_lenses());
    // A cold server can answer with zero locations before indexing the crate.
    let started = Instant::now();
    let mut previous = None;
    let mut attempts = 0;
    let diagnostics = client.diagnostics_receiver();
    let index = loop {
        attempts += 1;
        let before = client.has_background_work();
        run(&mut state, &ctx);
        wait(&mut state, &ctx);
        let rows = state.lens_picker.as_ref().unwrap().rows.as_ref().unwrap();
        // Distinguish RPC errors, empty lists, skipped lenses and genuinely
        // empty local targets without logging server text, URIs or arguments.
        let result = match rows {
            Ok(rows) => Ok((
                rows.items.len(),
                rows.skipped,
                rows.items
                    .iter()
                    .filter_map(|row| row.2.as_ref().map(|t| t.len()))
                    .collect::<Vec<_>>(),
            )),
            Err(message) => Err(*message),
        };
        let after = client.has_background_work();
        let revision = client.inlay_revision();
        let issues = diagnostics.borrow().values().map(Vec::len).sum::<usize>();
        let sample = (before, after, revision, issues, result);
        if previous.as_ref() != Some(&sample) {
            eprintln!(
                "Rust lens attempt {attempts} at {:?}: status={:?}, busy={before}->{after}, \
                 inlay revision={revision}, diagnostics={issues}, result(rows, skipped, local counts)={:?}",
                started.elapsed(), client.status(), sample.4
            );
            previous = Some(sample);
        }
        if let Ok(rows) = rows {
            if let Some(i) =
                rows.items.iter().position(|row| row.2.as_ref().is_some_and(|r| r.len() == 2))
            {
                break i;
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "No pair of Rust implementations after {attempts} requests, status={:?}, last={previous:?}",
            client.status()
        );
        frame(&mut state, &ctx, Some(Key::Escape));
        std::thread::sleep(Duration::from_millis(250));
    };
    state.go_to_lens(index);
    until(&mut state, &ctx, |s| s.definition_picker.as_ref().is_some_and(|p| p.preview.is_some()));
    assert_eq!(state.active_tab, Some(tab));
    let picker = state.definition_picker.as_ref().unwrap();
    assert_eq!(picker.preview.as_ref().unwrap().position, Position::zero());
    frame(&mut state, &ctx, Some(Key::ArrowDown));
    until(&mut state, &ctx, |s| {
        s.definition_picker.as_ref().is_some_and(|p| p.selected == 1 && p.preview.is_some())
    });
    frame(&mut state, &ctx, Some(Key::Enter));
    until(&mut state, &ctx, |s| !s.lsp_picker_open());
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.path.as_ref(), Some(&target));
    assert_eq!(doc.cursor_position(), Position::new(2, 0));
    assert_eq!(fs::read_to_string(&target).unwrap(), IMPLEMENTATIONS);
    state.lsp_host.shutdown_all();
    wait_for(&mut state, |_| client.status() == vsr_lsp::LspStatus::Stopped);
}

#[test]
fn rust_reference_lens_requires_the_exact_anchor_and_live_trust() {
    let (_temp, mut state, a, b) = workspace();
    let source = a.join("lib.rs");
    fs::write(&source, "trait Orbit {\n}\n").unwrap();
    let id = state.open_file(&source).unwrap();
    let (_, client) = recorder(&mut state, 0, "rust-lens");
    state.lsp_host.local_trusted = true;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let good = lens(&source, json!([target(&source, 0, 6)]));
    let mut wrong_uri = good.clone();
    wrong_uri["command"]["arguments"][0] = json!(path_to_file_uri(&b.join("lib.rs")));
    let mut wrong_pos = good.clone();
    wrong_pos["command"]["arguments"][1] = json!({"line":1,"character":1});
    let mut malformed = good.clone();
    malformed["command"]["arguments"].as_array_mut().unwrap().push(json!("extra"));
    configure(&state, &client, json!({"items":[wrong_uri,wrong_pos,malformed,good]}));
    run(&mut state, &ctx);
    wait(&mut state, &ctx);
    let rows = state.lens_picker.as_ref().unwrap().rows.as_ref().unwrap().as_ref().unwrap();
    assert_eq!((rows.items.len(), rows.skipped), (1, 3));
    state.go_to_lens(0);
    assert!(state.definition_picker.is_some());
    state.lsp_host.local_trusted = false;
    frame(&mut state, &ctx, Some(Key::Enter));
    assert!(!state.lsp_picker_open());
    assert_eq!(state.active_tab, Some(id));
    assert_eq!(state.active_doc().unwrap().cursor_position(), Position::zero());
    state.lsp_host.local_trusted = true;
    run(&mut state, &ctx);
    wait(&mut state, &ctx);
    state.active_doc_mut().unwrap().insert_text("x");
    state.go_to_lens(0);
    assert!(!state.lsp_picker_open());
}
