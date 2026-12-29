use super::*;
use std::{fs, path::Path};

fn app(base: &Path) -> Result<VsrAppState> {
    VsrAppState::new_with_paths(
        None,
        crate::LogBuffer::default(),
        vsr_core::AppPaths::from_root_dirs(
            base.join("config"),
            base.join("data"),
            base.join("cache"),
        ),
    )
}

fn pending(state: &VsrAppState, ctx: &Context) -> Arc<Pending> {
    assert_eq!(state.overlay, Overlay::ConfirmWorkspace);
    ctx.data(|data| data.get_temp::<Arc<Pending>>(dialog())).unwrap()
}

fn decide(state: &mut VsrAppState, ctx: &Context, choice: Decision) -> Result<()> {
    pending(state, ctx).finish(state, ctx, choice, || panic!("Unexpected Save As"))
}

#[test]
fn close_review_escapes_workspace_paths_and_labels_but_saves_the_originals() -> Result<()> {
    use crate::ui::overlays::tests::click_confirmation;
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mut state = app(&root)?;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    ctx.style_mut(|style| style.animation_time = 0.);
    let workspace = root.join("team\u{2067}.code-workspace");
    let folder = root.join("api\u{202e}");
    let other = root.join("next\u{2066}");
    fs::create_dir(&folder)?;
    fs::create_dir(&other)?;
    let original = r#"{"folders":[{"path":"api\u202e"},{"path":"next\u2066"}]}"#;
    fs::write(&workspace, original)?;
    assert!(state.open_workspace(&workspace));
    let label = "Сервис\u{061c}";
    state.rename_workspace_folder(&folder, label)?;
    let local = folder.join(".vscode/settings.json");
    let setting = r#"{"editor.tabSize":5}"#;
    drafts::edit(&state, &ctx, &local, setting);
    open(&mut state, &ctx, other.clone());
    let buttons = ["Save Changes", "Discard Changes", "Cancel"];
    let closed = click_confirmation(&mut state, &ctx, 900., &buttons, "Current folders (2)");
    assert!(closed.contains(r"next\u{2066}"), "{closed}");
    assert!(closed.contains(r"team\u{2067}.code-workspace"), "{closed}");
    assert!(closed.contains(r"api\u{202e}") && closed.contains("settings.json"), "{closed}");
    let expanded = click_confirmation(&mut state, &ctx, 900., &buttons, "Cancel");
    assert!(expanded.contains(r"Сервис\u{61c}"), "{expanded}");
    for shown in [&closed, &expanded] {
        assert!(!shown.contains(['\u{202e}', '\u{2067}', '\u{2066}', '\u{061c}']));
    }
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.workspace_id(), Some(&workspace));
    assert_eq!(state.folders[0], (folder.clone(), label.to_owned()));
    assert_eq!(fs::read_to_string(&workspace)?, original);
    assert!(!local.exists());
    open(&mut state, &ctx, other.clone());
    click_confirmation(&mut state, &ctx, 900., &buttons, "Save Changes");
    assert_eq!(state.workspace_id(), Some(&other));
    assert_eq!(fs::read_to_string(local)?, setting);
    assert_eq!(super::super::read(&workspace)?.0[0], (folder, label.to_owned()));
    Ok(())
}

#[test]
fn switch_saves_hidden_json_drafts_then_updates_the_same_workspace_in_place() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mut state = app(&root)?;
    let ctx = Context::default();
    let workspace = root.join("team.code-workspace");
    let folder = root.join("api");
    let other = root.join("other");
    fs::create_dir(&folder)?;
    fs::create_dir(&other)?;
    let original = r#"{
        // keep folders and task metadata
        "folders":[{"path":"api","info":5}, {"path":"other"}],
        "settings": {"editor.tabSize":2},
        "tasks": {"version":"2.0.0"}
    }"#;
    fs::write(&workspace, original)?;
    assert!(state.open_workspace(&workspace));
    let user = state.paths.settings_path();
    let local = folder.join(".vscode/settings.json");
    state.rename_workspace_folder(&folder, "Сервис")?;
    drafts::edit(&state, &ctx, &user, r#"{"editor.tabSize":3}"#);
    drafts::edit(&state, &ctx, &workspace, r#"{/* keep */ "editor.tabSize":4}"#);
    drafts::edit(&state, &ctx, &local, r#"{"editor.tabSize":5}"#);
    assert!(!state.has_dirty_tabs());
    super::super::command(&mut state, &ctx, "workbench.action.saveWorkspace");
    assert_eq!(fs::read_to_string(&workspace)?, original);
    open(&mut state, &ctx, other.clone());
    assert_eq!(pending(&state, &ctx).changes.settings.len(), 3);
    decide(&mut state, &ctx, Decision::Cancel)?;
    assert_eq!(state.workspace_id(), Some(&workspace));
    assert_eq!(fs::read_to_string(&workspace)?, original);
    assert!(!local.exists() && !user.exists());

    open(&mut state, &ctx, other.clone());
    decide(&mut state, &ctx, Decision::Save)?;
    assert_eq!(state.workspace_id(), Some(&other));
    let updated = fs::read_to_string(&workspace)?;
    assert!(updated.contains("// keep folders") && updated.contains("/* keep */"));
    let value = vsr_config::parse_jsonc_value(&updated)?;
    assert_eq!(value["folders"][0]["name"], "Сервис");
    assert_eq!(value["folders"][0]["info"], 5);
    assert_eq!(value["settings"]["editor.tabSize"], 4);
    assert_eq!(value["tasks"]["version"], "2.0.0");
    assert_eq!(fs::read_to_string(user)?, r#"{"editor.tabSize":3}"#);
    assert_eq!(fs::read_to_string(local)?, r#"{"editor.tabSize":5}"#);
    assert!(Changes::capture(&state, &ctx).is_none());
    Ok(())
}

#[test]
fn cancelled_workspace_save_as_keeps_even_a_single_renamed_root_and_its_drafts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mut state = app(&root)?;
    let ctx = Context::default();
    let a = root.join("a");
    let b = root.join("b");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    assert!(state.activate_folders(vec![(a.clone(), "a".into()), (b.clone(), "b".into())], None));
    state.rename_workspace_folder(&a, "Renamed")?;
    state.remove_folder(&b);
    assert!(state.workspace_folders_changed());
    let user = state.paths.settings_path();
    drafts::edit(&state, &ctx, &user, r#"{"editor.tabSize":2}"#);
    open(&mut state, &ctx, b.clone());
    pending(&state, &ctx).finish(&mut state, &ctx, Decision::Save, || Ok(None))?;
    assert_eq!(state.workspace_id(), Some(&a));
    assert!(!user.exists());
    assert_eq!(drafts::pending(&state, &ctx).len(), 1);
    let workspace = root.join("renamed.code-workspace");
    open(&mut state, &ctx, b.clone());
    pending(&state, &ctx)
        .finish(&mut state, &ctx, Decision::Save, || Ok(Some(workspace.clone())))?;
    assert_eq!(state.workspace_id(), Some(&b));
    assert_eq!(super::super::read(&workspace)?.0, [(a, "Renamed".to_owned())]);
    assert!(user.exists());
    Ok(())
}

#[test]
fn recent_and_quit_protect_workspace_labels_even_without_settings_or_dirty_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mut state = app(&root)?;
    let ctx = Context::default();
    let other = root.join("neighbor");
    let folder = root.join("api");
    let workspace = root.join("team.code-workspace");
    let original = r#"{"folders":[{"path":"api"}]}"#;
    fs::create_dir(&other)?;
    fs::create_dir(&folder)?;
    fs::write(&workspace, original)?;
    state.open_folder(&other);
    assert!(state.open_workspace(&workspace));
    state.rename_workspace_folder(&folder, "Backend")?;
    crate::actions::execute_command(&mut state, &ctx, "workbench.action.openRecent");
    state.overlay_query = "neighbor".into();
    let input = egui::RawInput {
        events: vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| crate::ui::overlays::show(&mut state, ctx));
    assert_eq!(pending(&state, &ctx).destination, Some(other));
    decide(&mut state, &ctx, Decision::Cancel)?;
    assert_eq!(state.workspace_id(), Some(&workspace));
    assert_eq!(state.folders[0].1, "Backend");
    crate::actions::execute_command(&mut state, &ctx, "workbench.action.quit");
    assert!(pending(&state, &ctx).destination.is_none());
    state.rename_workspace_folder(&folder, "Service")?;
    assert!(decide(&mut state, &ctx, Decision::Discard).is_err());
    assert!(!state.should_quit && state.workspace_folders_changed());
    assert_eq!(fs::read_to_string(workspace)?, original);
    Ok(())
}

#[test]
fn invalid_drafts_conflicts_and_failed_opens_never_discard_changes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mut state = app(&root)?;
    let ctx = Context::default();
    let other = root.join("other.code-workspace");
    let other_root = root.join("other");
    fs::create_dir(&other_root)?;
    fs::write(&other, r#"{"folders":[{"path":"other"}]}"#)?;
    let user = state.paths.settings_path();
    drafts::edit(&state, &ctx, &user, "{ // unfinished");
    open(&mut state, &ctx, other.clone());
    assert!(decide(&mut state, &ctx, Decision::Save).is_err());
    assert!(!user.exists() && state.workspace_id().is_none());
    drafts::edit(&state, &ctx, &user, r#"{"editor.tabSize":2}"#);
    fs::write(&user, r#"{"editor.tabSize":3}"#)?;
    open(&mut state, &ctx, other.clone());
    assert!(decide(&mut state, &ctx, Decision::Save).is_err());
    assert_eq!(fs::read_to_string(&user)?, r#"{"editor.tabSize":3}"#);
    open(&mut state, &ctx, root.join("gone"));
    decide(&mut state, &ctx, Decision::Discard)?;
    assert!(state.workspace_id().is_none());
    assert_eq!(drafts::pending(&state, &ctx).len(), 1);
    open(&mut state, &ctx, other.clone());
    decide(&mut state, &ctx, Decision::Discard)?;
    assert_eq!(state.workspace_id(), Some(&other));
    assert!(drafts::pending(&state, &ctx).is_empty());
    assert_eq!(fs::read_to_string(user)?, r#"{"editor.tabSize":3}"#);
    Ok(())
}

#[test]
fn discarding_settings_is_one_use_and_preserves_hot_exit_editor_recovery() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mut state = app(&root)?;
    let ctx = Context::default();
    crate::session::begin(&mut state);
    assert!(state.hot_exit_enabled);
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("recover me");
    let user = state.paths.settings_path();
    drafts::edit(&state, &ctx, &user, "{ // draft");
    crate::actions::execute_command(&mut state, &ctx, "workbench.action.quit");
    decide(&mut state, &ctx, Decision::Discard)?;
    assert!(!state.should_quit);
    // A final change after the click requires a fresh choice.
    drafts::edit(&state, &ctx, &user, "{ // newer");
    assert!(intercept_quit(&mut state, &ctx, false));
    decide(&mut state, &ctx, Decision::Discard)?;
    assert!(!intercept_quit(&mut state, &ctx, false));
    assert!(intercept_quit(&mut state, &ctx, false));
    assert!(!state.should_quit && !user.exists());
    drop(state);
    let mut restored = app(&root)?;
    crate::session::begin(&mut restored);
    assert!(restored.has_dirty_tabs());
    assert_eq!(restored.active_doc().unwrap().buffer.text(), "recover me");
    Ok(())
}

#[test]
fn disabling_hot_exit_at_quit_asks_about_editors_before_sending_close() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut state = app(&dir.path().canonicalize()?)?;
    let ctx = Context::default();
    crate::session::begin(&mut state);
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("unsaved");
    let user = state.paths.settings_path();
    drafts::edit(&state, &ctx, &user, r#"{"files.hotExit":"off"}"#);
    assert!(intercept_quit(&mut state, &ctx, false));
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        decide(&mut state, ctx, Decision::Save).unwrap();
    });
    assert!(!output.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&ViewportCommand::Close));
    assert_eq!(state.overlay, Overlay::ConfirmQuit);
    assert_eq!(fs::read_to_string(user)?, r#"{"files.hotExit":"off"}"#);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "unsaved");
    assert!(!state.should_quit);
    Ok(())
}

#[test]
fn declining_editor_save_does_not_authorize_discarding_settings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mut state = app(&root)?;
    let ctx = Context::default();
    state.hot_exit_enabled = false;
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("still open");
    drafts::edit(&state, &ctx, &state.paths.settings_path(), "{");
    assert!(intercept_quit(&mut state, &ctx, false));
    assert_eq!(state.overlay, Overlay::ConfirmQuit);
    assert!(intercept_quit(&mut state, &ctx, true));
    decide(&mut state, &ctx, Decision::Cancel)?;
    assert!(state.has_dirty_tabs() && !state.should_quit);
    assert_eq!(drafts::pending(&state, &ctx).len(), 1);
    assert!(intercept_quit(&mut state, &ctx, true));
    decide(&mut state, &ctx, Decision::Discard)?;
    assert!(state.should_quit);
    Ok(())
}
