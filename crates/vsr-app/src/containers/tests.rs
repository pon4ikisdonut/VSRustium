use super::*;
#[test]
fn config_creation_is_explicit_and_never_replaces_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert_eq!(config(root, false).unwrap(), None);
    assert!(!root.join(".devcontainer").exists());
    let path = config(root, true).unwrap().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), DEFAULT_CONFIG);
    fs::write(&path, "custom").unwrap();
    fs::write(root.join(".devcontainer.json"), "fallback").unwrap();
    assert_eq!(config(root, true).unwrap().unwrap(), path);
    assert_eq!(fs::read_to_string(&path).unwrap(), "custom");
    fs::remove_file(path).unwrap();
    assert_eq!(config(root, false).unwrap(), Some(root.join(".devcontainer.json")));
}

#[cfg(unix)]
#[test]
fn refuses_redirected_config_writes() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join(".devcontainer")).unwrap();
    assert!(config(root.path(), true).is_err());
    assert!(!outside.path().join("devcontainer.json").exists());
}

fn container(id: char, state: &str) -> Container {
    Container {
        id: id.to_string().repeat(64),
        state: state.to_string(),
        name: "project".into(),
        image: "ubuntu".into(),
        ports: "".into(),
        status: "Ready".into(),
    }
}

#[test]
fn cli_actions_use_literal_workspace_and_opt_in_rebuild() {
    let dir = "/a folder; echo test & Вторая";
    let root = Path::new(dir);
    let id = "f".repeat(64);
    let cli = Cli { program: "devcontainer".into(), script: None };
    let options = |action| {
        commands::terminal(action, root, Path::new("docker"), Some(&cli), Some(&id)).unwrap()
    };
    let start = options(Action::Up);
    assert_eq!(start.shell.as_deref(), Some("devcontainer"));
    assert_eq!(start.args, ["up", "--workspace-folder", dir, "--docker-path", "docker"]);
    assert_eq!(
        options(Action::Rebuild).args,
        ["up", "--workspace-folder", dir, "--remove-existing-container", "--docker-path", "docker"]
    );
    assert_eq!(
        options(Action::Shell).args,
        [
            "exec",
            "--workspace-folder",
            dir,
            "--container-id",
            &id,
            "--docker-path",
            "docker",
            "/bin/sh"
        ]
    );
    assert_eq!(
        options(Action::Lifecycle).args,
        [
            "run-user-commands",
            "--workspace-folder",
            dir,
            "--container-id",
            &id,
            "--docker-path",
            "docker"
        ]
    );
    assert_eq!(options(Action::Stop).shell.as_deref(), Some("docker"));
    assert_eq!(options(Action::Stop).args, ["stop", &id]);
    assert_eq!(options(Action::Start).args, ["start", &id]);
    assert!(
        commands::terminal(Action::Stop, root, Path::new("docker"), None, Some("--all")).is_err()
    );
    assert!(commands::terminal(Action::Shell, root, Path::new("docker"), Some(&cli), None).is_err());
}

#[test]
fn pinned_npm_terminals_and_tests_use_the_same_full_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = fixture_runner_route(&dir, "folder ; yes &");
    let shell = r.shell().unwrap();
    assert_eq!(shell.shell.as_deref(), r.cli.program.to_str());
    assert_eq!(Path::new(&shell.args[0]), r.cli.script.as_deref().unwrap());
    assert_eq!(shell.args[5], r.id);
    let mut cli = exec(&r.root, Some(&r), "python3").unwrap();
    cli.args(["-c", "name['a & b']"]);
    let cmd = cli.as_std();
    assert_eq!(cmd.get_program(), r.cli.program.as_os_str());
    let args: Vec<_> = cmd.get_args().map(|s| s.to_string_lossy().to_string()).collect();
    assert_eq!(args[..8], shell.args[..8]);
    assert_eq!(args[8..], ["python3", "-c", "name['a & b']"]);
    r.docker = r.root.join("docker");
    fs::write(&r.docker, b"project file").unwrap();
    assert!(exec(&r.root, Some(&r), "python3").is_err());
}

#[test]
fn container_actions_never_change_targets_on_a_refresh() {
    let a = container('a', "running");
    let b = container('b', "exited");
    let mut dialog = Dialog::default();
    let both = vec![a.clone(), b.clone()];
    dialog.set_list(both.clone(), None);
    assert!(dialog.selected.is_none());
    dialog.set_list(both.clone(), Some(&fixture_route(Path::new("project"))));
    assert_eq!(dialog.selected.as_ref(), Some(&a.id));
    assert!(Action::Stop.allowed(&both, Some(&a.id)));
    assert!(Action::Lifecycle.allowed(&both, Some(&a.id)));
    assert!(!Action::Stop.allowed(&both, Some(&b.id)));
    assert!(Action::Start.allowed(&both, Some(&b.id)));
    assert!(!Action::Rebuild.allowed(&both, Some(&a.id)));
    assert!(!Action::Up.allowed(&both, None));
    assert!(Action::Up.allowed(&[], None));
    assert!(!Action::Stop.allowed(std::slice::from_ref(&b), Some(&a.id)));
    assert!(Action::Rebuild.allowed(std::slice::from_ref(&b), Some(&b.id)));
    dialog.set_list(vec![b], None);
    assert!(dialog.selected.is_none());
    assert!(dialog.error.is_some());
}

#[test]
fn changed_configuration_requires_review_even_at_the_same_path() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = Config::read(dir.path(), true).unwrap().unwrap();
    snapshot.verify(dir.path()).unwrap();
    fs::write(&snapshot.path, r#"{"image":"different"}"#).unwrap();
    assert!(snapshot.verify(dir.path()).is_err());
    fs::remove_file(&snapshot.path).unwrap();
    assert!(snapshot.verify(dir.path()).is_err());
}

#[test]
fn closing_the_dialog_revokes_trust_and_discards_late_actions() {
    let (tx, rx) = oneshot::channel();
    let mut dialog =
        Dialog { trust: true, confirm: Some(Action::Stop), job: Some(rx), ..Default::default() };
    dialog.reset();
    assert!(!dialog.trust && dialog.confirm.is_none() && dialog.job.is_none());
    assert!(tx
        .send(Ok(Reply::Listed(vec![container('a', "running")], Some(Action::Stop))))
        .is_err());
}

#[test]
fn compact_actions_require_a_separate_stop_or_rebuild_confirmation() {
    let ctx = Context::default();
    let mut dialog = Dialog { trust: true, ..Default::default() };
    dialog.set_list(vec![container('a', "running")], None);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(350., 420.));
    let mut frame = |events| {
        let mut intention = Intent::None;
        let output = ctx.run(
            egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    intention = dialog.choices(ui, None, true, false);
                });
            },
        );
        (output, intention)
    };
    let mut click = |label: &str| {
        frame(vec![]);
        let (output, _) = frame(vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let center = t.visual_bounding_rect().center();
                    assert!(
                        s.clip_rect.contains(center) && screen.contains(center),
                        "clipped button {label}"
                    );
                    Some(center)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing button {label}"));
        frame(vec![egui::Event::PointerMoved(pos)]);
        let event = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![event(true)]);
        frame(vec![event(false)]).1
    };
    assert!(matches!(click("Stop Container…"), Intent::None));
    assert!(matches!(click("Cancel"), Intent::None));
    assert!(matches!(click("Rebuild Container…"), Intent::None));
    assert!(matches!(click("Confirm Rebuild Container"), Intent::Run(Action::Rebuild)));
    assert!(matches!(click("Cancel"), Intent::None));
    assert!(matches!(click("Stop Container…"), Intent::None));
    assert!(matches!(click("Confirm Stop Container"), Intent::Run(Action::Stop)));
}

#[cfg(windows)]
#[test]
fn docker_labels_on_windows_use_regular_native_paths() {
    assert_eq!(
        commands::native(Path::new(r"\\?\Z:\dev & more\one")),
        Path::new(r"Z:\dev & more\one")
    );
    assert_eq!(
        commands::native(Path::new(r"\\?\UNC\server\folder\test")),
        Path::new(r"\\server\folder\test")
    );
}
