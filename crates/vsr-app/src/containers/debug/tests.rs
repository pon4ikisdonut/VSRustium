use super::*;

fn state(base: &Path) -> VsrAppState {
    let paths = vsr_core::AppPaths::from_root_dirs(
        base.join("config"),
        base.join("data"),
        base.join("cache"),
    );
    VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap()
}

#[test]
fn disconnected_container_never_runs_a_local_manual_launch() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = state(temp.path());
    app.debug.selected_adapter = "debugpy".into();
    app.debug.program_path = "main.py".into();
    app.debug.container.selected = true;
    app.start_debug_session();
    assert!(app.debug.status_message.contains("Use for New Terminals"));
    assert!(!app.dap_host.has_session() && !app.debug.container.reviewing());
    app.reload_launch_profiles();
    assert!(app.debug.container.selected);
    let root = temp.path().canonicalize().unwrap();
    app.workspace_root = Some(root.clone());
    app.folders = vec![(root.clone(), "root".into())];
    app.container_shell = Some(crate::containers::fixture_route(&root));
    app.debug.launch.selection = Selection::Manual;
    app.start_debug_session();
    assert!(!app.dap_host.has_session() && !app.debug.container.reviewing());
    assert!(app.debug.container.selected);
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::containers::language::transport::Instance;
    use plan::Local;
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::{symlink, MetadataExt};
    use std::os::unix::net::UnixListener;

    fn setup(base: &Path) -> (VsrAppState, Input, Config) {
        let root = base.join("проект with spaces");
        fs::create_dir_all(root.join(".vscode")).unwrap();
        fs::create_dir_all(root.join(".devcontainer")).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        let mut r = crate::containers::fixture_route(&root);
        r.docker = base.join("docker fixture");
        fs::write(&r.docker, "not executable").unwrap();
        fs::write(&r.config_path, "{}").unwrap();
        fs::write(root.join("src/файл.py"), "x = 1").unwrap();
        fs::write(root.join(".vscode/launch.json"), serde_json::to_vec(&json!({
            "configurations":[{"type":"python","request":"launch","name":"Run", "program":"./src/файл.py",
            "args":["hello world", "--root=${workspaceFolder}","${fileBasename}",root], "cwd":"${fileDirname}",
            "linux":{"env":{"PROJECT":"${workspaceFolder}"}}}]
        })).unwrap()).unwrap();
        let config = Config {
            path: r.config_path.clone(),
            hash: r.config_hash,
            docker: Some(r.docker.clone()),
            cli: Some(r.cli.clone()),
            language: Ok(Mount { folder: "/work space".into(), user: "dev".into() }),
        };
        let mut app = state(base);
        app.workspace_root = Some(root.clone());
        app.folders = vec![(root.clone(), "project".into())];
        app.container_shell = Some(r);
        app.reload_launch_profiles();
        app.debug.container.selected = true;
        let doc = vsr_editor::EditorDocument::from_text(
            vsr_core::DocumentId(1),
            Some(root.join("src/файл.py")),
            vsr_core::LanguageId::Python,
            "x = 1",
        );
        app.tabs.push(crate::state::EditorTab {
            id: 1,
            content: crate::state::TabContent::Editor(Box::new(doc)),
        });
        app.active_tab = Some(1);
        let input = Input::capture(&app).unwrap();
        (app, input, config)
    }

    fn click_review(app: &mut VsrAppState, id: &str, button: &str) {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300., 2500.));
        let mut frame = |events| {
            ctx.run(
                egui::RawInput { events, screen_rect: Some(screen), ..Default::default() },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.container_debug_review(ui);
                    });
                },
            )
        };
        frame(vec![]);
        let output = frame(vec![]);
        let text = |query: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text().contains(query) => {
                        let pos = t.visual_bounding_rect().center();
                        assert!(shape.clip_rect.contains(pos) && screen.contains(pos));
                        Some(pos)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing review field {query}"))
        };
        for detail in [
            id,
            "debugpy-adapter",
            "devcontainer.json",
            "launch.json",
            "/work space/src/файл.py",
            "Environment overrides (1)",
            r#""PROJECT" = "/work space""#,
        ] {
            text(detail);
        }
        let pos = text(button);
        frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
    }

    #[test]
    fn executable_mount_argv_and_data_are_independent_and_review_is_single_use() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let (mut app, input, config) = setup(&base);
        let local = Local::resolve(&input, &config).unwrap();
        assert_eq!(local.program, Path::new("/work space/src/файл.py"));
        assert_eq!(local.cwd, Path::new("/work space/src"));
        assert_eq!(local.config.args[0..3], ["hello world", "--root=/work space", "файл.py"]);
        assert_eq!(Path::new(&local.config.args[3]), input.route.root);
        assert_eq!(local.config.env, [("PROJECT".to_owned(), "/work space".to_owned())]);
        let sock = base.join("sock");
        let _listener = UnixListener::bind(&sock).unwrap();
        let meta = fs::metadata(&sock).unwrap();
        let endpoint = format!("unix://{}", sock.display());
        let plan = Plan {
            input: input.clone(),
            local,
            endpoint: endpoint.clone(),
            socket: (meta.dev(), meta.ino()),
            instance: Instance { pid: 13, started: "time".into() },
        };
        let command = plan.command().unwrap();
        assert_eq!(command.as_std().get_program(), input.route.docker.as_os_str());
        assert_eq!(
            command.as_std().get_args().collect::<Vec<_>>(),
            [
                "--host",
                &endpoint,
                "exec",
                "-i",
                "--user",
                "dev",
                "--workdir",
                "/work space",
                &input.route.id,
                "debugpy-adapter"
            ]
        );
        assert!(plan.verify(&app).is_ok());
        app.conflict_states.insert(config.path.clone(), crate::state::ConflictState::Deleted);
        assert!(plan.verify(&app).is_err());
        app.clear_conflict(&config.path);
        app.file_snapshots.insert(
            input.file.clone().unwrap(),
            vsr_workspace::FileSnapshot::from_bytes(b"x = 0", 0),
        );
        assert!(plan.verify(&app).unwrap_err().contains("differs from disk"));
        app.capture_file_snapshot(input.file.as_ref().unwrap());
        assert!(plan.verify(&app).is_ok());
        let mut changed = plan.clone();
        changed.instance.pid += 1;
        assert_ne!(changed, plan);
        app.debug.container.review = Some(plan.clone());
        app.start_debug_session();
        assert!(app.debug.container.review.is_some() && app.debug.container.pending.is_none());
        click_review(&mut app, &input.route.id, "Cancel");
        assert!(!app.debug.container.reviewing() && !app.dap_host.has_session());
        app.debug.container.review = Some(plan.clone());
        app.active_doc_mut().unwrap().insert_text("changed");
        click_review(&mut app, &input.route.id, "Trust and Start in Container");
        assert!(!app.debug.container.reviewing() && !app.dap_host.has_session());
        assert!(app.debug.status_message.contains("Save"));
        assert!(app.active_doc_mut().unwrap().undo());
        fs::write(input.file.as_ref().unwrap(), "changed on disk").unwrap();
        assert!(plan.verify(&app).is_err());
        app.debug.container.review = Some(plan);
        app.container_shell.as_mut().unwrap().id = "b".repeat(64);
        app.poll_container_debug();
        assert!(!app.debug.container.reviewing() && app.debug.container.selected);
    }

    #[test]
    fn ambiguous_roots_links_non_python_and_unknown_bindings_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let (mut app, input, mut config) = setup(&base);
        let root = input.route.root.clone();
        app.folders.push((base.clone(), "extra".into()));
        assert!(Input::capture(&app).is_err());
        app.folders.pop();
        app.workspace_file = Some(root.join("project.code-workspace"));
        assert!(Input::capture(&app).is_err());
        config.hash[0] ^= 1;
        assert!(Local::resolve(&input, &config).is_err());
        config.hash[0] ^= 1;
        symlink(&base, root.join("escape")).unwrap();
        fs::write(base.join("other.py"), "").unwrap();
        fs::write(root.join("other.py"), "").unwrap();
        let mut outside = input.clone();
        outside.file = Some(base.join("other.py"));
        fs::write(root.join(".vscode/launch.json"), serde_json::to_vec(&json!({
            "configurations":[{"name":"Run","request":"launch","type":"debugpy","program":"${fileBasename}"}]
        })).unwrap()).unwrap();
        assert!(Local::resolve(&outside, &config).is_err());
        for (adapter, program, cwd) in [
            ("lldb-dap", "src/файл.py", "."),
            ("debugpy", "src/файл.py", ".."),
            ("debugpy", "../other.py", "."),
            ("debugpy", "escape/other.py", "."),
            ("debugpy", "src/файл.py", "escape"),
            ("debugpy", "missing.py", "."),
        ] {
            fs::write(root.join(".vscode/launch.json"), serde_json::to_vec(&json!({
                "configurations":[{"name":"Run","request":"launch","type":adapter,"program":program,"cwd":cwd}]
            })).unwrap()).unwrap();
            assert!(Local::resolve(&input, &config).is_err(), "{adapter} {program} {cwd}");
        }
    }
}
