use super::*;
use std::fs;
use std::time::{Duration, Instant};

fn poll(dialog: &mut Dialog) -> Option<String> {
    let start = Instant::now();
    while dialog.worker.is_some() {
        assert!(start.elapsed() < Duration::from_secs(30));
        if let Some(message) = dialog.poll() {
            return Some(message);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

fn frame(ctx: &Context, dialog: &mut Dialog, events: Vec<Event>) -> Action {
    let mut action = Action::None;
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(640., 420.))),
        events,
        ..Default::default()
    };
    let _ = ctx.run(raw, |ctx| {
        action = egui::Modal::new(egui::Id::new("chooser"))
            .frame(egui::Frame::popup(&ctx.style()).inner_margin(16))
            .show(ctx, |ui| dialog.draw(ui, "Default", Workspace::Empty))
            .inner;
    });
    action
}

#[test]
fn profile_rename_chooser_keeps_the_live_session_and_supports_copy_by_new_name() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let base = AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"));
    let work = base.create_profile("Backend")?;
    let folder = root.join("project");
    fs::create_dir(&folder)?;
    let settings = r#"{"editor.tabSize":7,"window.zoomLevel":1.5,"workbench.colorTheme":"Default Light Modern"}"#;
    let keys = r#"[{"key":"ctrl+alt+j","command":"actions.find"}]"#;
    fs::write(work.settings_path(), settings)?;
    fs::write(work.keybindings_path(), keys)?;
    let window = |paths: AppPaths| -> Result<VsrAppState> {
        let mut state =
            VsrAppState::new_with_paths(Some(folder.clone()), crate::LogBuffer::default(), paths)?;
        crate::session::begin(&mut state);
        Ok(state)
    };
    let mut state = window(work.clone())?;
    assert!(state.hot_exit_enabled);
    let tab = state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("unsaved");
    crate::session::save(&state)?;

    let ctx = Context::default();
    let mut dialog = Dialog::default();
    dialog.start(&state, &ctx, Action::Refresh);
    assert!(poll(&mut dialog).is_none());
    assert!(!dialog.can_rename());
    click(&ctx, &mut dialog, "Backend");
    let start = click(&ctx, &mut dialog, "Rename…");
    assert!(matches!(start, Action::ChooseRename));
    dialog.start(&state, &ctx, start);
    assert_eq!(dialog.draft, "Backend");
    frame(&ctx, &mut dialog, vec![]);
    let name = "Работа & 学習";
    let rename = frame(
        &ctx,
        &mut dialog,
        vec![
            Event::Text(name.into()),
            Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert!(matches!(rename, Action::Rename));
    assert_eq!(dialog.draft, name);
    dialog.start(&state, &ctx, rename);
    assert!(poll(&mut dialog).is_some(), "{:?}", dialog.error);
    assert_eq!(state.paths.profile_name(), name);
    assert_eq!(state.paths, work);
    assert_eq!(state.active_tab, Some(tab));
    assert!(state.active_doc().unwrap().is_dirty());
    assert_eq!(state.settings.editor_tab_size, 7);
    assert_eq!(fs::read_to_string(work.settings_path())?, settings);
    assert_eq!(fs::read_to_string(work.keybindings_path())?, keys);
    assert!(!window(base.open_profile(name)?)?.hot_exit_enabled);

    let copy = Request {
        name: "Copy".into(),
        create: true,
        workspace: None,
        parts: Parts { editor: true, appearance: true, shortcuts: true },
        duplicate: Some(name.into()),
    };
    let review = Review::load(&base, copy.clone())?;
    assert_eq!(review.source.profile_name(), name);
    let dest = review.create(&base, &copy, &BTreeSet::new())?;
    let saved = vsr_config::parse_jsonc_value(&fs::read_to_string(dest.settings_path())?)?;
    assert_eq!(saved["editor.tabSize"], 7);
    assert_eq!(saved["window.zoomLevel"], 1.5);
    assert!(fs::read_to_string(dest.keybindings_path())?.contains("actions.find"));
    drop(state);
    let restored = window(base.open_profile(name)?)?;
    assert_eq!(restored.active_doc().unwrap().buffer.text(), "unsaved");
    assert!(restored.active_doc().unwrap().is_dirty());
    Ok(())
}

#[test]
fn profile_rename_stale_chooser_keeps_the_draft_and_rejects_reassigned_names() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let base = AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"));
    let first = base.create_profile("First")?;
    let second = base.create_profile("Second")?;
    let state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), base.clone())?;
    let ctx = Context::default();
    let mut dialog = Dialog { selected: "First".into(), ..Default::default() };
    dialog.start(&state, &ctx, Action::Refresh);
    poll(&mut dialog);
    dialog.start(&state, &ctx, Action::ChooseRename);
    dialog.draft = "Local".into();
    first.rename_profile(&base.profile_list()?, "First", "Other")?;
    dialog.start(&state, &ctx, Action::Rename);
    assert!(poll(&mut dialog).is_none() && dialog.error.is_some());
    assert_eq!(dialog.draft, "Local");
    assert_eq!(base.profile_source("Other")?, first);
    dialog.start(&state, &ctx, Action::Back);
    assert!(dialog.draft.is_empty());
    let stale = dialog.selection(Workspace::Empty)?;
    assert!(stale.prepare(&base, None).is_err());
    let list = base.profile_list()?;
    dialog.start(&state, &ctx, Action::Refresh);
    poll(&mut dialog);
    assert_eq!(dialog.selected, "Other");
    first.rename_profile(&list, "Other", "Moved")?;
    second.rename_profile(&base.profile_list()?, "Second", "Other")?;
    assert!(check_identity(Some(&list), "Other", &base.profile_source("Other")?).is_err());
    assert_eq!(base.profile_names()?, ["Default", "Moved", "Other"]);
    dialog.start(&state, &ctx, Action::Refresh);
    poll(&mut dialog);
    assert_eq!(dialog.selected, "Moved");
    assert_eq!(dialog.selection(Workspace::Empty)?.prepare(&base, None)?, first);
    Ok(())
}
