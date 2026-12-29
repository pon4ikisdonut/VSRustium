use super::*;
use std::time::{Duration, Instant};

fn duplicate(source: &str, name: &str) -> Request {
    Request { duplicate: Some(source.into()), ..request(name, ALL) }
}

fn wait(dialog: &mut Dialog) -> Option<String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    while dialog.worker.is_some() {
        assert!(Instant::now() < deadline);
        if let Some(message) = dialog.poll() {
            return Some(message);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(dialog.error.is_none(), "{:?}", dialog.error);
    None
}

#[test]
fn selected_local_profile_copies_only_explicit_safe_values_and_active_shortcuts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let base = base(dir.path())?;
    let active = base.create_profile("Active")?;
    let source = active.create_profile("Работа")?;
    fs::write(active.settings_path(), r#"{"editor.tabSize":2}"#)?;
    let original = r#"{
        // private draft
        "editor.tabSize": 7,
        "window.zoomLevel": 1.5,
        "workbench.iconTheme": "vsrustium-minimal",
        "workbench.colorTheme": "private",
        "terminal.integrated.shell": "private",
        "editor.fontFamily": "private",
        "editor.formatOnSave": true,
        "files.autoSave": "afterDelay",
        "extension.token": "private",
        "[rust]": {"editor.tabSize": 4},
    }"#;
    let keys = r#"[
        // private comment
        {"key":"ctrl+alt+j","command":"actions.find","when":"editorTextFocus"},
        {"key":"ctrl+alt+p","command":"actions.find"},
        {"key":"ctrl+alt+p","command":"-actions.find"},
        {"key":"ctrl+r","command":"workbench.action.tasks.runTask"},
        {"key":"ctrl+alt+l","command":"workbench.action.terminal.new"},
        {"key":"ctrl+alt+e","command":"private.extension"},
        {"key":"ctrl+alt+z","command":"actions.find","args":"private"},
        {"key":"ctrl+alt+w","command":"actions.find","when":"resourcePath == '/private'"},
        {"key":"ctrl+s","command":"actions.find"},
        {"key":"alt+r","command":"actions.find"},
        {"key":"ctrl+c","command":"actions.find"},
        {"key":"a","command":"actions.find"},
    ]"#;
    fs::write(source.settings_path(), original)?;
    fs::write(source.keybindings_path(), keys)?;
    fs::write(source.snippets_dir().join("private.json"), "private")?;
    fs::write(source.extensions_dir().join("manifest"), "private")?;
    fs::write(source.data_dir.join("grants.json"), "private")?;
    fs::write(source.recent_workspaces_path(), "private")?;
    fs::write(source.cache_dir.join("history"), "private")?;
    let req = duplicate("Работа", "Study 中文");
    let review = Review::load(&active, req.clone())?;
    assert!(req.prepare(&active, Some(&review)).is_err());
    let dest = review.create(&active, &req, &BTreeSet::new())?;
    assert_eq!(dest, base.profile_source(&req.name)?);
    let saved = fs::read_to_string(dest.settings_path())?;
    assert_eq!(
        vsr_config::parse_jsonc_value(&saved)?,
        serde_json::json!({
            "editor.tabSize":7, "window.zoomLevel":1.5, "workbench.iconTheme":"vsrustium-minimal"
        })
    );
    let rules = fs::read_to_string(dest.keybindings_path())?;
    assert_eq!(
        vsr_config::parse_jsonc_value(&rules)?,
        serde_json::json!([
            {"key":"ctrl+alt+j","command":"actions.find","when":"editorTextFocus"}
        ])
    );
    assert!(!saved.contains("private") && !rules.contains("private"));
    assert_eq!(fs::read_dir(dest.extensions_dir())?.count(), 0);
    assert_eq!(fs::read_dir(dest.snippets_dir())?.count(), 0);
    assert_eq!(fs::read_dir(&dest.cache_dir)?.count(), 0);
    assert!(!dest.recent_workspaces_path().exists() && !dest.data_dir.join("grants.json").exists());
    assert_eq!(fs::read_to_string(source.settings_path())?, original);
    assert_eq!(fs::read_to_string(source.keybindings_path())?, keys);
    assert_eq!(fs::read_to_string(active.settings_path())?, r#"{"editor.tabSize":2}"#);
    Ok(())
}

#[test]
fn chooser_duplicates_checked_rows_without_launching_or_reopening_the_workspace() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path())?;
    let source = paths.create_profile("Backend")?;
    fs::write(source.settings_path(), r#"{"editor.tabSize":7,"window.zoomLevel":1.5}"#)?;
    fs::write(source.keybindings_path(), r#"[{"key":"ctrl+alt+j","command":"actions.find"}]"#)?;
    let state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths.clone())?;
    let ctx = Context::default();
    let mut dialog = picker();
    click(&ctx, &mut dialog, "Backend");
    let begin = click(&ctx, &mut dialog, "Duplicate…");
    assert!(matches!(begin, Action::ChooseDuplicate));
    dialog.start(&state, &ctx, begin);
    assert!(dialog.draft.is_empty());
    assert_eq!(dialog.duplicate.as_deref(), Some("Backend"));
    assert!(dialog.selection(Workspace::Empty).is_err());
    dialog.draft = "New Desk".into();
    assert!(!dialog.parts.shortcuts);
    click(&ctx, &mut dialog, "Keyboard Shortcuts");
    let review = click(&ctx, &mut dialog, "Review Duplicate…");
    let Action::Review(req) = &review else { panic!("review must precede duplication") };
    assert_eq!(*req, duplicate("Backend", "New Desk"));
    dialog.start(&state, &ctx, review);
    assert!(wait(&mut dialog).is_none());
    assert!(dialog.review.is_some());
    assert!(paths.profile_source("New Desk").is_err());
    click(&ctx, &mut dialog, "Clear Selection");
    assert_eq!(dialog.excluded.len(), 3);
    assert!(matches!(click(&ctx, &mut dialog, "Create Duplicate"), Action::None));
    let back = click(&ctx, &mut dialog, "Back");
    dialog.start(&state, &ctx, back);
    assert!(dialog.review.is_none() && dialog.excluded.is_empty());
    assert_eq!(dialog.duplicate.as_deref(), Some("Backend"));
    assert_eq!(dialog.draft, "New Desk");
    assert!(paths.profile_source("New Desk").is_err());
    let review = click(&ctx, &mut dialog, "Review Duplicate…");
    dialog.start(&state, &ctx, review);
    assert!(wait(&mut dialog).is_none());
    click(&ctx, &mut dialog, "Clear Selection");
    click(&ctx, &mut dialog, "Select All");
    click(&ctx, &mut dialog, "window.zoomLevel = 1.5");
    click(&ctx, &mut dialog, "ctrl+alt+j  →  actions.find");
    assert_eq!(dialog.excluded.len(), 2);
    let confirm = click(&ctx, &mut dialog, "Create Duplicate");
    assert!(matches!(confirm, Action::Duplicate(_)));
    dialog.start(&state, &ctx, confirm);
    assert!(wait(&mut dialog).unwrap().starts_with("Created"));
    let dest = paths.profile_source("New Desk")?;
    let settings = fs::read_to_string(dest.settings_path())?;
    assert_eq!(vsr_config::parse_jsonc_value(&settings)?, serde_json::json!({"editor.tabSize":7}));
    assert!(!dest.keybindings_path().exists());
    assert_eq!(state.paths, paths);
    Ok(())
}

#[test]
fn duplication_rejects_stale_requests_hidden_sources_and_destination_races() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path())?.create_profile("Active")?;
    let source = paths.profile_source("Default")?;
    let req = duplicate("Default", "Copy");
    for bad in ["missing", "default", "../other", ""] {
        assert!(paths.profile_source(bad).is_err());
        assert!(Review::load(&paths, duplicate(bad, "Copy")).is_err());
    }
    assert_eq!(paths.profile_names()?, ["Default", "Active"]);
    let mut dialog = picker();
    dialog.filter = "Backend".into();
    dialog.duplicate = Some("Default".into());
    dialog.parts = ALL;
    dialog.draft = "Copy".into();
    assert!(dialog.selection(Workspace::Empty).is_err());
    let empty = BTreeSet::new();
    let blank = Review::load(&paths, req.clone())?;
    assert!(blank.create(&paths, &req, &empty).is_err());
    let original = r#"{"editor.tabSize":5}"#;
    fs::write(source.settings_path(), original)?;
    let review = Review::load(&paths, req.clone())?;
    assert!(review.create(&paths, &req, &BTreeSet::from([0])).is_err());
    assert!(review.create(&paths, &req, &BTreeSet::from([10])).is_err());
    assert!(review.create(&source, &req, &empty).is_err());
    assert!(review.create(&paths, &duplicate("Active", "Copy"), &empty).is_err());
    let path = source.settings_path();
    {
        let _busy = EditorWrite::try_begin(&path)?;
        assert!(review.create(&paths, &req, &empty).is_err());
    }
    fs::write(&path, format!("{original} // changed"))?;
    assert!(review.create(&paths, &req, &empty).is_err());
    fs::write(&path, original)?;
    fs::write(source.keybindings_path(), "[]")?;
    assert!(review.create(&paths, &req, &empty).is_err());
    assert!(!paths.profile_names()?.contains(&req.name));
    let review = Review::load(&paths, req.clone())?;
    let winner = paths.create_profile("Copy")?;
    fs::write(winner.settings_path(), "keep")?;
    assert!(review.create(&paths, &req, &empty).is_err());
    assert_eq!(fs::read_to_string(winner.settings_path())?, "keep");
    Ok(())
}

#[test]
fn inactive_profile_checks_only_the_chosen_files_and_never_uses_workspace_values() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = base(dir.path())?;
    let source = paths.create_profile("Backend")?;
    fs::write(source.keybindings_path(), "invalid")?;
    fs::write(source.settings_path(), r#"{"editor.tabSize":3}"#)?;
    let workspace = dir.path().join("project");
    fs::create_dir_all(workspace.join(".vscode"))?;
    fs::write(workspace.join(".vscode/settings.json"), r#"{"editor.tabSize":8}"#)?;
    let mut state = VsrAppState::new_with_paths(
        Some(workspace.clone()),
        crate::LogBuffer::default(),
        paths.clone(),
    )?;
    let mut req = duplicate("Backend", "Office");
    assert!(Review::load(&paths, req.clone()).is_err());
    req.parts.shortcuts = false;
    req.workspace = Some(workspace);
    assert!(Review::load(&paths, req.clone()).is_err());
    req.workspace = None;
    let review = Review::load(&paths, req.clone())?;
    let ctx = Context::default();
    state.open_file(&source.keybindings_path()).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft");
    review.check_drafts(&state, &ctx)?;
    let another = Request { name: "Separate".into(), ..req.clone() };
    let dest = Review::load(&paths, another.clone())?.create(&paths, &another, &BTreeSet::new())?;
    assert_eq!(
        vsr_config::parse_jsonc_value(&fs::read_to_string(dest.settings_path())?)?,
        serde_json::json!({"editor.tabSize":3})
    );
    assert!(!dest.keybindings_path().exists());
    state.open_file(&source.settings_path()).unwrap();
    state.active_doc_mut().unwrap().insert_text("// unsaved\n");
    assert!(review.check_drafts(&state, &ctx).is_err());
    let mut dialog = picker();
    dialog.selected = "Backend".into();
    dialog.duplicate.clone_from(&req.duplicate);
    dialog.draft.clone_from(&req.name);
    dialog.parts = req.parts;
    dialog.review = Some(Arc::new(review));
    dialog.start(&state, &ctx, Action::Duplicate(req));
    assert!(dialog.error.is_some() && dialog.worker.is_none() && dialog.review.is_none());
    assert!(paths.profile_source("Office").is_err());
    Ok(())
}
