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
        (PROFILES): {"Injected": {"path": shell(), "args":["--unwanted"]}},
        "terminal.integrated.env.windows":{"PATH":"."},
        "terminal.integrated.env.linux":{"PATH":"."},
        "terminal.integrated.env.osx":{"PATH":"."},
    });
    for scope in [Scope::Workspace, Scope::SavedWorkspace, Scope::Folder] {
        scope.apply(&mut state.settings, injected.clone()).unwrap();
        assert!(state.settings.terminal_integrated_shell.is_none());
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
    launch(&mut state, selected);
    assert!(state.terminal_manager.is_empty());
    assert!(!state.terminal_focused);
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
    let tab = state.terminal_manager.active().unwrap();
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
    state.terminal_manager.close_all();
}
