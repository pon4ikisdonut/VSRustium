use super::*;
use egui::Key;
use vsr_core::Position;

const SOURCE: &str =
    "fn before() {}\r\nmod planet {\r\n    pub fn орбита() {\r\n        let x = 42;\r\n    }\r\n}\r\n";

fn editor(dir: &Path) -> anyhow::Result<(Context, VsrAppState)> {
    let (ctx, mut state) = window(dir)?;
    let root = dir.canonicalize()?;
    let path = root.join("orbit.rs");
    fs::write(&path, SOURCE)?;
    state.workspace_root = Some(root.clone());
    state.folders = vec![(root, "Orbit".into())];
    state.open_file(&path).unwrap();
    state.active_doc_mut().unwrap().set_cursor_position(Position::new(3, 10));
    // Prime the real highlighter via the editor, not the breadcrumb widget.
    frame(&ctx, &mut state, 900., vec![]);
    Ok((ctx, state))
}

fn bar(ctx: &Context, state: &mut VsrAppState, width: f32, events: Vec<Event>) -> egui::FullOutput {
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 300.))),
        events,
        ..Default::default()
    };
    ctx.run(raw, |ctx| {
        let i = state.tabs.iter().position(|tab| Some(tab.id) == state.active_tab).unwrap();
        egui::CentralPanel::default().show(ctx, |ui| super::super::breadcrumbs(state, ui, i));
        crate::ui::overlays::show(state, ctx);
    })
}

fn click_label(ctx: &Context, state: &mut VsrAppState, label: &str) {
    assert_eq!(state.overlay, Overlay::None);
    assert!(state.document_symbol_picker.is_none());
    let output = bar(ctx, state, 760., vec![]);
    let pos = visible(&output, label).expect("breadcrumb label");
    bar(ctx, state, 760., vec![Event::PointerMoved(pos)]);
    assert_ne!(
        ctx.layer_id_at(pos).map(|id| id.order),
        Some(egui::Order::Tooltip),
        "tooltip intercepted the first press on {label:?} at {pos:?}"
    );
    for pressed in [true, false] {
        bar(ctx, state, 760., vec![press(pos, pressed)]);
    }
}

fn click_symbol(ctx: &Context, state: &mut VsrAppState, label: &str) {
    click_label(ctx, state, label);
    assert_eq!(state.overlay, Overlay::QuickOpen, "failed to open {label:?}");
    assert_eq!(state.overlay_query, "@");
    let picker = state.document_symbol_picker.as_ref().unwrap();
    assert_eq!(picker.symbols[state.overlay_selected_idx].name, label);
}

fn key(ctx: &Context, state: &mut VsrAppState, key: Key) {
    let events = [true, false].map(|pressed| Event::Key {
        key,
        pressed,
        physical_key: None,
        modifiers: Modifiers::NONE,
        repeat: false,
    });
    bar(ctx, state, 760., events.into());
}

#[test]
fn breadcrumbs_follow_current_symbols_and_respect_independent_visibility() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (ctx, mut state) = editor(temp.path())?;
    let labels = |state: &mut VsrAppState, width| {
        let out = bar(&ctx, state, width, vec![]);
        ["orbit.rs", "planet", "орбита"].map(|name| visible(&out, name).is_some())
    };
    assert_eq!(labels(&mut state, 760.), [true, true, true]);
    let narrow = labels(&mut state, 232.);
    assert!(narrow[0] && narrow[2]);
    for (mode, expected) in
        [("last", [true, false, true]), ("off", [true, false, false]), ("on", [true; 3])]
    {
        state.settings.extra.insert("breadcrumbs.symbolPath".into(), mode.into());
        assert_eq!(labels(&mut state, 760.), expected);
    }
    state.settings.extra.insert("breadcrumbs.filePath".into(), "off".into());
    assert_eq!(labels(&mut state, 760.), [false, true, true]);
    state.settings.extra.insert("breadcrumbs.enabled".into(), false.into());
    assert_eq!(labels(&mut state, 760.), [false; 3]);
    state.settings.extra.insert("breadcrumbs.enabled".into(), true.into());
    state.active_doc_mut().unwrap().replace_all_text("fn changed() {}");
    assert_eq!(labels(&mut state, 760.), [false; 3]);
    assert!(visible(&bar(&ctx, &mut state, 760., vec![]), "changed").is_none());
    frame(&ctx, &mut state, 760., vec![]);
    assert!(visible(&bar(&ctx, &mut state, 760., vec![]), "changed").is_some());
    Ok(())
}

#[test]
fn breadcrumbs_choose_exact_draft_symbols_and_keep_folder_navigation() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (ctx, mut state) = editor(temp.path())?;
    let doc = state.active_doc_mut().unwrap();
    let draft = SOURCE.replace("орбита", "черновик");
    doc.replace_all_text(&draft);
    let cursor = Position::new(3, 10);
    doc.set_cursor_position(cursor);
    let version = doc.version;
    frame(&ctx, &mut state, 760., vec![]);
    click_symbol(&ctx, &mut state, "черновик");
    assert_eq!(state.overlay_query, "@");
    assert_eq!(state.overlay_selected_idx, 2);
    assert_eq!(state.document_symbol_picker.as_ref().unwrap().symbols.len(), 3);
    key(&ctx, &mut state, Key::Escape);
    assert_eq!(state.active_doc().unwrap().cursor_position(), cursor);
    click_symbol(&ctx, &mut state, "planet");
    assert_eq!(state.overlay_selected_idx, 1);
    key(&ctx, &mut state, Key::Enter);
    assert_eq!(state.overlay, Overlay::None);
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.cursor_position(), Position::new(1, 4));
    assert_eq!(doc.version, version);
    assert!(doc.is_dirty());
    assert_eq!(doc.buffer.text(), draft);
    assert_eq!(fs::read_to_string(doc.path.as_ref().unwrap())?, SOURCE);
    state.navigate_history("workbench.action.navigateBack", &ctx);
    assert_eq!(state.active_doc().unwrap().cursor_position(), cursor);
    click_label(&ctx, &mut state, "orbit.rs");
    assert!(matches!(state.overlay, Overlay::QuickOpenFolder(_)));
    assert!(state.document_symbol_picker.is_none());
    Ok(())
}

#[test]
fn editor_symbols_use_the_current_draft_without_a_server_and_group_by_kind() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (ctx, mut state) = editor(temp.path())?;
    let draft = SOURCE.replace("орбита", "черновик");
    let doc = state.active_doc_mut().unwrap();
    doc.replace_all_text(&draft);
    doc.set_cursor_position(Position::new(3, 10));
    let version = doc.version;
    state.settings.extra.insert("breadcrumbs.symbolPath".into(), "off".into());
    frame(&ctx, &mut state, 760., vec![]);
    crate::actions::execute_command(&mut state, &ctx, "workbench.action.gotoSymbol");
    bar(&ctx, &mut state, 760., vec![]);
    assert_eq!(state.overlay_query, "@");
    let picker = state.document_symbol_picker.as_ref().unwrap();
    assert_eq!(picker.request_id, 0);
    assert_eq!(picker.document_version, version);
    assert_eq!(picker.symbols[1].name, "planet");
    assert_eq!(picker.symbols[2].name, "черновик");
    let doc = state.active_doc().unwrap();
    assert!(state.lsp_host.document_client(doc.path.as_ref().unwrap(), doc.language).is_none());
    bar(&ctx, &mut state, 760., vec![Event::Text(":".into())]);
    assert_eq!(state.overlay_query, "@:");
    key(&ctx, &mut state, Key::ArrowDown);
    key(&ctx, &mut state, Key::Enter);
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.cursor_position(), Position::new(2, 11));
    assert_eq!(doc.buffer.text(), draft);
    assert_eq!(doc.version, version);
    assert_eq!(fs::read_to_string(doc.path.as_ref().unwrap())?, SOURCE);
    // Quick Open typed prefixes use the same local provider. A changed revision
    // must not redirect Enter to the old selection.
    crate::actions::open_overlay(&mut state, Overlay::QuickOpen);
    bar(&ctx, &mut state, 760., vec![]);
    bar(&ctx, &mut state, 760., vec![Event::Text("@:planet".into())]);
    assert_eq!(state.overlay_query, "@:planet");
    assert_eq!(state.document_symbol_picker.as_ref().unwrap().request_id, 0);
    let doc = state.active_doc_mut().unwrap();
    doc.insert_text("x");
    let after = doc.cursor_position();
    key(&ctx, &mut state, Key::Enter);
    assert_eq!(state.active_doc().unwrap().cursor_position(), after);
    Ok(())
}

#[test]
fn breadcrumbs_cannot_apply_a_stale_picker_to_an_edit_or_another_tab() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (ctx, mut state) = editor(temp.path())?;
    click_symbol(&ctx, &mut state, "planet");
    state.active_doc_mut().unwrap().insert_text("x");
    let after = state.active_doc().unwrap().cursor_position();
    key(&ctx, &mut state, Key::Enter);
    assert_eq!(state.active_doc().unwrap().cursor_position(), after);
    key(&ctx, &mut state, Key::Escape);
    frame(&ctx, &mut state, 760., vec![]);
    click_symbol(&ctx, &mut state, "planet");
    let other = temp.path().join("other.rs");
    fs::write(&other, SOURCE)?;
    let tab = state.open_file(&other).unwrap();
    key(&ctx, &mut state, Key::Enter);
    assert_eq!(state.active_tab, Some(tab));
    assert_eq!(state.active_doc().unwrap().cursor_position(), Position::zero());
    Ok(())
}
