use super::*;
use crate::folder_settings::Scope;
use serde_json::json;
use std::time::{Duration, Instant};

fn app(root: &Path) -> VsrAppState {
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap()
}

fn shell() -> PathBuf {
    #[cfg(unix)]
    {
        PathBuf::from("/bin/sh")
    }
    #[cfg(windows)]
    {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/cmd.exe")
    }
}

#[test]
fn profiles_are_user_only_and_never_resolve_from_path_or_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = app(dir.path());
    let injected = json!({
        "terminal.integrated.shell": shell(),
        (DEFAULT_PROFILE): "Injected",
        (PROFILES): {"Injected": {"path": shell(), "args":["--unwanted"]}},
        "terminal.integrated.env.windows":{"PATH":"."},
        "terminal.integrated.env.linux":{"PATH":"."},
        "terminal.integrated.env.osx":{"PATH":"."},
    });
    for scope in [Scope::Workspace, Scope::SavedWorkspace, Scope::Folder] {
        scope.apply(&mut state.settings, injected.clone()).unwrap();
        assert!(state.settings.terminal_integrated_shell.is_none());
        assert!(preference(&state).is_none());
        assert!(!state.settings.extra.contains_key(PROFILES));
        assert!(!state.settings.extra.keys().any(|k| k.starts_with("terminal.integrated.env.")));
    }
    state.workspace_root = Some(dir.path().canonicalize().unwrap());
    let fake = dir.path().join("shell.exe");
    std::fs::copy(shell(), &fake).unwrap();
    state.settings.terminal_integrated_shell = Some("sh".into());
    state.settings.extra.insert(
        PROFILES.into(),
        json!({
            "Relative": {"path":"cmd.exe"},
            "Workspace": {"path":fake},
            "Unsupported": {"path": shell(), "env":{"PATH":"."}},
            "Malformed": {"path": shell(), "args":"-l"},
            "Bad": {"path":shell(), "args":["bad\u{0}arg"]},
        }),
    );
    let profiles = discover(&state);
    assert!(!profiles.is_empty());
    assert!(profiles.iter().all(|p| Path::new(&p.path).is_absolute() && p.args.is_empty()));
    assert!(!profiles.iter().any(|p| matches!(
        p.name.as_str(),
        "Relative" | "Workspace" | "Unsupported" | "Malformed" | "Bad" | "Configured Shell"
    )));
    assert!(state.terminal_manager.is_empty());
}

#[test]
fn stale_settings_or_container_routes_cannot_start_a_local_shell() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = app(dir.path());
    state.settings.terminal_integrated_shell = Some(shell().to_str().unwrap().into());
    let configured = discover(&state).into_iter().find(|p| p.name == "Configured Shell").unwrap();
    state.settings.terminal_integrated_shell = None;
    launch(&mut state, configured);
    assert!(state.terminal_manager.is_empty());
    let selected = discover(&state).pop().unwrap();
    state.container_shell = Some(crate::containers::fixture_route(dir.path()));
    assert!(discover(&state).is_empty());
    state.settings.extra.insert(DEFAULT_PROFILE.into(), json!(&selected.name));
    state.spawn_terminal_tab();
    launch(&mut state, selected);
    assert!(state.terminal_manager.is_empty());
    assert!(!state.terminal_focused);
}

#[test]
fn named_default_never_falls_back_to_a_disabled_namesake_or_legacy_shell() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = app(dir.path());
    let named = discover(&state).pop().unwrap().name;
    state.settings.terminal_integrated_shell = Some(shell().to_str().unwrap().into());
    state.settings.extra.insert(PROFILES.into(), json!({ (named.clone()): null }));
    for bad in [json!(&named), json!("Not installed"), json!(42), json!("")] {
        state.settings.extra.insert(DEFAULT_PROFILE.into(), bad);
        state.spawn_terminal_tab();
        assert!(state.terminal_manager.is_empty());
        assert!(state.status_toast.as_ref().unwrap().message.contains(DEFAULT_PROFILE));
    }
    state.settings.extra.insert(DEFAULT_PROFILE.into(), Value::Null);
    state.spawn_terminal_tab();
    assert_eq!(state.terminal_manager.active().unwrap().session.shell(), shell().to_str().unwrap());
    state.terminal_manager.close_all();
}

#[test]
fn terminal_split_failure_keeps_the_existing_group_and_active_tab() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = app(dir.path());
    state.settings.terminal_integrated_shell = Some(shell().to_str().unwrap().into());
    state.spawn_terminal_tab();
    let first = state.terminal_manager.active_id().unwrap();
    let context = egui::Context::default();
    terminal::execute(&mut state, &context, Command::Split(first));
    let second = state.terminal_manager.active_id().unwrap();
    assert_ne!(first, second);
    state.settings.extra.insert(DEFAULT_PROFILE.into(), json!("Missing default"));
    terminal::execute(&mut state, &context, Command::Split(first));
    assert!(state.status_toast.as_ref().unwrap().message.contains(DEFAULT_PROFILE));
    assert_eq!(state.terminal_manager.len(), 2);
    assert_eq!(state.terminal_manager.active_id(), Some(second));
    assert_eq!(state.terminal_manager.panes(second), Some([first, second].as_slice()));
    state.terminal_manager.close_all();
}

fn change(state: &VsrAppState, ctx: &egui::Context, choice: Option<Profile>) -> Change {
    let file = Snapshot::read(&state.paths.settings_path(), PROFILE_LIMIT).unwrap().0;
    Change { file, choice, ctx: ctx.clone() }
}

#[test]
fn terminal_default_patches_only_the_local_user_key_and_reloads_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = app(dir.path());
    let ctx = egui::Context::default();
    let user = state.paths.settings_path();
    let raw = format!(
        "\u{feff}{{ // keep\r\n \"{DEFAULT_PROFILE}\" /* name */ : \"Old\",\r\n \"{PROFILES}\":{{\"Mine\":{{\"path\":{}}}}},\r\n \"unknown\": {{\"x\":[1,2,]}},\r\n}}\r\n",
        json!(shell())
    );
    std::fs::write(&user, &raw).unwrap();
    state.reload_workspace_settings();
    state.open_file(&user).unwrap();
    let mine = discover(&state).into_iter().find(|p| p.name == "Mine").unwrap();
    change(&state, &ctx, Some(mine)).apply(&mut state);
    assert!(state.terminal_manager.is_empty());
    assert_eq!(default_label(&state), "Mine");
    let expected = raw.replace("\"Old\"", "\"Mine\"");
    assert_eq!(std::fs::read_to_string(&user).unwrap(), expected);
    assert!(state.active_doc().unwrap().buffer.text().contains("\"Mine\""));
    assert!(!state.active_doc().unwrap().is_dirty());
    drop(state);
    let mut reopened = app(dir.path());
    assert_eq!(default_label(&reopened), "Mine");
    change(&reopened, &ctx, None).apply(&mut reopened);
    assert_eq!(default_label(&reopened), "System shell");
    assert_eq!(std::fs::read_to_string(user).unwrap(), raw.replace("\"Old\"", "null"));
}

#[test]
fn terminal_default_refuses_stale_dirty_invalid_and_ambiguous_user_settings() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = app(dir.path());
    let ctx = egui::Context::default();
    let user = state.paths.settings_path();
    let choice = discover(&state).pop().unwrap();
    let absent = change(&state, &ctx, Some(choice.clone()));
    std::fs::write(&user, "{}").unwrap();
    absent.apply(&mut state);
    assert_eq!(std::fs::read_to_string(&user).unwrap(), "{}");
    for raw in [
        "{".into(),
        format!(r#"{{"{DEFAULT_PROFILE}":{{"unknown":true}}}}"#),
        format!(r#"{{"{DEFAULT_PROFILE}":"a","{DEFAULT_PROFILE}":"b"}}"#),
    ] {
        std::fs::write(&user, &raw).unwrap();
        state.reload_workspace_settings();
        change(&state, &ctx, Some(choice.clone())).apply(&mut state);
        assert_eq!(std::fs::read_to_string(&user).unwrap(), raw);
    }
    std::fs::write(&user, "{}").unwrap();
    state.reload_workspace_settings();
    let before = change(&state, &ctx, Some(choice.clone()));
    std::fs::write(&user, "{} // elsewhere").unwrap();
    before.apply(&mut state);
    let current = change(&state, &ctx, Some(choice));
    drafts::edit(&state, &ctx, &user, "{");
    current.apply(&mut state);
    assert!(crate::ui::settings_view::user_draft_pending(&state, &ctx));
    assert_eq!(std::fs::read_to_string(&user).unwrap(), "{} // elsewhere");
    drafts::discard(&state, &ctx);
    state.open_file(&user).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft");
    current.apply(&mut state);
    assert!(state.active_doc().unwrap().is_dirty());
    assert_eq!(std::fs::read_to_string(&user).unwrap(), "{} // elsewhere");
    assert!(preference(&state).is_none());
}

#[test]
fn selected_profile_runs_in_a_real_pty_with_separate_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = app(dir.path());
    let folder = dir.path().join("project with spaces & Ω");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("fixture"), "PROFILE_PTY_OK\n").unwrap();
    state.workspace_root = Some(folder.canonicalize().unwrap());
    state.terminal_last_size = (24, 100);
    #[cfg(unix)]
    let (path, args) = {
        let path = dir.path().join("profile with spaces");
        std::os::unix::fs::symlink(shell(), &path).unwrap();
        (
            path,
            vec![
                "-c",
                r#"[ "$1" = 'literal $HOME; *' ] && read -r line < fixture && printf '%s\n' "$line""#,
                "test",
                "literal $HOME; *",
            ],
        )
    };
    #[cfg(windows)]
    let (path, args) = (shell(), vec!["/d", "/q", "/c", "type", "fixture"]);
    Scope::User
        .apply(
            &mut state.settings,
            json!({ (PROFILES): { "Test shell":{"path":path,"args":args} } }),
        )
        .unwrap();
    let selected = discover(&state).into_iter().find(|p| p.name == "Test shell").unwrap();
    assert!(state.terminal_manager.is_empty());
    launch(&mut state, selected);
    assert!(state.terminal_focused && state.panel_visible && !state.editor_focused);
    let explicit = state.terminal_manager.active_id().unwrap();
    state.settings.terminal_integrated_shell = Some("unavailable".into());
    state.settings.extra.insert(DEFAULT_PROFILE.into(), json!("Test shell"));
    state.spawn_terminal_tab();
    let new = state.terminal_manager.active_id().unwrap();
    assert_ne!(explicit, new);
    terminal::execute(&mut state, &egui::Context::default(), Command::Split(new));
    let split = state.terminal_manager.active_id().unwrap();
    assert_ne!(new, split);
    assert_eq!(state.terminal_manager.panes(new), Some([new, split].as_slice()));
    for id in [explicit, new, split] {
        let tab = state.terminal_manager.get(id).unwrap();
        assert_eq!(tab.title, "Test shell");
        assert_eq!(tab.session.shell(), path.to_str().unwrap());
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = tab.session.exit_status() {
                assert!(
                    status.success(),
                    "Profile failed in {folder:?}: {status:?}\n{}",
                    tab.session.plain_text()
                );
                if tab.session.plain_text().contains("PROFILE_PTY_OK") {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "Missing fixture output in {folder:?}: {}",
                tab.session.plain_text()
            );
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    state.terminal_manager.close_all();
}
