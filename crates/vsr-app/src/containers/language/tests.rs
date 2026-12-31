use super::*;
use crate::containers::fixture_route;
use serde_json::json;

fn plan(root: &Path) -> Launch {
    let mut route = fixture_route(root);
    route.docker = root.join("docker cli");
    Launch {
        route,
        language: LanguageId::Python,
        document: DocumentId(1),
        file: root.join("test.py"),
        mount: Mount { folder: "/work space".into(), user: "developer".into() },
    }
}

#[test]
fn configuration_requires_one_explicit_bind_and_container_user() {
    let config = json!({
        "workspaceFolder":"/work space",
        "workspaceMount":"type=bind,target=/work space,source=${localWorkspaceFolder}",
        "remoteUser":"developer"
    });
    let parse = |v: &Value| Mount::parse(Path::new("project"), v.to_string().as_bytes());
    assert_eq!(parse(&config).unwrap(), plan(Path::new("project")).mount);
    for (key, bad) in [
        ("workspaceFolder", "/"),
        ("workspaceFolder", "/project/../workspace"),
        ("workspaceFolder", "/project//workspace"),
        ("workspaceFolder", "/work space/"),
        ("workspaceMount", "source=/tmp,target=/work space,type=bind"),
        ("workspaceMount", "source=${localWorkspaceFolderBasename},target=/work space,type=bind"),
        ("workspaceMount", "source=${localWorkspaceFolder},target=/work space,type=volume"),
        ("workspaceMount", "source=${localWorkspaceFolder},target=/other,type=bind"),
        (
            "workspaceMount",
            "target=/work space,type=bind,source=${localWorkspaceFolder},target=/other",
        ),
        ("remoteUser", "--root"),
        ("remoteUser", "$USER"),
        ("remoteUser", "user:group"),
        ("dockerComposeFile", "compose.yml"),
        ("service", "web"),
        ("remoteEnv", "PATH"),
    ] {
        let mut changed = config.clone();
        changed[key] = json!(bad);
        assert!(parse(&changed).is_err(), "{key}: {bad}");
    }
    assert!(Mount::parse(Path::new("project"), b"{}").is_err());
}

#[test]
fn default_workspace_requires_the_exact_project_bind_and_explicit_user() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repository").join("Сервис 2");
    let config = json!({"image": "debian", "remoteUser": "1000"});
    let parse = |v: &Value| Mount::parse(&root, v.to_string().as_bytes());
    let mount = parse(&config).unwrap();
    assert_eq!(mount.folder, "/workspaces/Сервис 2");
    assert_eq!(mount.user, "1000");
    let route = fixture_route(&root);
    let check = |mounts: Value| {
        let info = json!({
            "id":route.id, "os":"linux", "status":"running", "pid": 101, "started":"now",
            "root":root, "config":route.config_path, "mounts":mounts
        });
        route.check_mount(&mount, info.to_string().as_bytes())
    };
    check(json!([["bind", root, mount.folder]])).unwrap();
    let error = check(json!([["bind", root.parent(), "/workspaces/repository"]])).unwrap_err();
    assert!(error.contains("parent repository") && error.contains(&mount.folder));
    for mounts in [
        json!([["bind", root.parent(), mount.folder]]),
        json!([["bind", root, "/workspace"]]),
        json!([["volume", root, mount.folder]]),
        json!([["bind", root, mount.folder], ["bind", root, mount.folder]]),
        json!([["bind", root, mount.folder], ["volume", "cache", "/workspaces/Сервис 2/src"]]),
    ] {
        assert!(check(mounts).is_err());
    }
    for (key, value) in [
        ("workspaceFolder", json!(mount.folder)),
        ("workspaceMount", json!("type=bind,src=${localWorkspaceFolder},dst=/workspaces/Сервис 2")),
        ("workspaceFolder", Value::Null),
        ("workspaceMount", Value::Null),
        ("remoteUser", Value::Null),
        ("remoteUser", json!("${localEnv:USER}")),
        ("remoteEnv", json!({})),
        ("dockerComposeFile", json!(["compose.yaml"])),
        ("service", json!("api")),
    ] {
        let mut bad = config.clone();
        bad[key] = value;
        assert!(parse(&bad).is_err(), "{bad}");
    }
    assert!(parse(&json!({"image":"debian"})).is_err());
    assert!(Mount::parse(Path::new("unsafe,ro"), config.to_string().as_bytes()).is_err());
}

#[test]
fn workspace_mount_supports_docker_aliases_and_consistency_without_overrides() {
    let parse = |root: &Path, fields: &str| {
        let v = json!({
            "remoteUser": "dev",
            "workspaceFolder": "/workspaces/${localWorkspaceFolderBasename}",
            "workspaceMount": fields,
        });
        Mount::parse(root, v.to_string().as_bytes())
    };
    let root = Path::new("app");
    for source in ["source", "src"] {
        for target in ["target", "dst", "destination"] {
            for consistency in [
                "",
                ",consistency=default",
                ",consistency=consistent",
                ",consistency=cached",
                ",consistency=delegated",
            ] {
                let fields = format!(
                    "{target}=/workspaces/app{consistency},type=bind,{source}=${{localWorkspaceFolder}}"
                );
                assert_eq!(parse(root, &fields).unwrap().folder, "/workspaces/app");
            }
        }
    }
    let fields =
        "type=bind,src=${localWorkspaceFolder},dst=/workspaces/${localWorkspaceFolderBasename}";
    assert_eq!(parse(root, fields).unwrap().folder, "/workspaces/app");
    for suffix in [
        "destination=/workspaces/app",
        "target=/elsewhere",
        "src=${localWorkspaceFolder}",
        "source=/other",
        "type=bind",
        "consistency=cached,consistency=consistent",
        "consistency=",
        "consistency=${localEnv:CACHE}",
        "readonly",
        "ro=true",
        "bind-propagation=shared",
        "bind-create-src",
        "",
        " unknown=true",
    ] {
        assert!(parse(root, &format!("{fields},{suffix}")).is_err(), "{suffix}");
    }
    for path in ["parent,ro", "parent\"", "parent\n"] {
        assert!(parse(&Path::new(path).join(root), fields).is_err());
    }
}

#[test]
fn workspace_basename_must_resolve_to_the_same_concrete_bind_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Проект 1");
    std::fs::create_dir(&root).unwrap();
    let template = "/workspaces/${localWorkspaceFolderBasename}";
    let expected = "/workspaces/Проект 1";
    let config = |folder: &str, target: &str| {
        json!({
            "workspaceFolder": folder,
            "workspaceMount": format!("target={target},source=${{localWorkspaceFolder}},type=bind"),
            "remoteUser": "dev"
        })
        .to_string()
    };
    for (folder, target) in [(template, template), (expected, template), (template, expected)] {
        let mount = Mount::parse(&root, config(folder, target).as_bytes()).unwrap();
        assert_eq!(mount.folder, expected);
    }
    let data = config(template, expected);
    assert!(Mount::parse(&dir.path().join("Проект 2"), data.as_bytes()).is_err());
    let nested = root.join(".devcontainer");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join("devcontainer.json"), data).unwrap();
    let mount = Config::read(&root, false).unwrap().unwrap().language.unwrap();
    assert_eq!(mount.folder, expected);
    let route = fixture_route(&root);
    let check = |dest: &str| {
        let info = json!({
            "id":route.id, "os":"linux", "status":"running", "pid": 101, "started":"now",
            "root":root, "config":route.config_path, "mounts":[["bind",root,dest]]
        });
        route.check_mount(&mount, info.to_string().as_bytes())
    };
    check(expected).unwrap();
    assert!(check(template).is_err());
    assert!(check("/workspaces/Проект 2").is_err());
}

#[test]
fn workspace_basename_is_one_safe_segment_and_never_reinterpreted() {
    let template = "/workspaces/${localWorkspaceFolderBasename}";
    let resolve = Mount::resolve_folder;
    for name in [
        "",
        "..",
        ".",
        "${localEnv:HOME}",
        "${localWorkspaceFolderBasename}",
        "repo,readonly",
        "repo\"x",
        "repo\nname",
        "repo\u{202e}name",
    ] {
        assert!(resolve(Path::new(name), template).is_none(), "{name:?}");
    }
    let root = Path::new("repo");
    for path in [
        "/workspaces/${localEnv:NAME}",
        "/${localWorkspaceFolder}",
        "/${localWorkspaceFolderBasename}/../other",
        "/prefix-${localWorkspaceFolderBasename}",
        "/${localWorkspaceFolderBasename}/$(pwd)",
        "/${localWorkspaceFolderBasename}/.",
    ] {
        assert!(resolve(root, path).is_none(), "{path:?}");
    }
    let long = "/${localWorkspaceFolderBasename}".repeat(1024);
    assert!(resolve(root, &long).is_none());
    #[cfg(unix)]
    {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let bytes = Path::new(OsStr::from_bytes(b"repo\xFF"));
        assert!(resolve(bytes, template).is_none());
    }
}

#[test]
fn mounted_project_requires_exact_identity_labels_and_no_shadow_mounts() {
    let dir = tempfile::tempdir().unwrap();
    let launch = plan(dir.path());
    let root = &launch.route.root;
    let info = json!({
        "id":launch.route.id, "os":"linux", "status":"running", "pid": 101, "started": "2026-01-01T00:00:00Z",
        "root":root, "config":launch.route.config_path,
        "mounts":[["bind",root,launch.mount.folder],["volume","cache","/tmp"]]
    });
    let check = |v: &Value| launch.route.check_mount(&launch.mount, v.to_string().as_bytes());
    check(&info).unwrap();
    for (key, value) in [
        ("id", json!("a".repeat(12))),
        ("id", json!("b".repeat(64))),
        ("os", json!("windows")),
        ("status", json!("exited")),
        ("status", json!("paused")),
        ("pid", json!(0)),
        ("started", json!("")),
        ("root", json!("foreign")),
        ("config", json!("")),
        ("config", json!("other/file.json")),
        ("mounts", json!([])),
        ("mounts", json!([["volume", root, "/work space"]])),
        ("mounts", json!([["bind", "/outside", "/work space"]])),
        ("mounts", json!([["bind", root, "/work space2"]])),
        ("mounts", json!([["bind", root, "/work space"], ["volume", "cache", "/work space/sub"]])),
        ("mounts", json!([["bind", root, "/work space"], ["bind", "/", "/"]])),
    ] {
        let mut changed = info.clone();
        changed[key] = value;
        assert!(check(&changed).is_err(), "{changed}");
    }
}

#[test]
fn docker_exec_uses_only_the_pinned_socket_and_container_argv() {
    let dir = tempfile::tempdir().unwrap();
    let mut launch = plan(dir.path());
    let socket = "unix:///var/run/docker.sock";
    let command = launch.command(socket).unwrap();
    let command = command.as_std();
    assert_eq!(command.get_program(), launch.route.docker.as_os_str());
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "--host",
            socket,
            "exec",
            "--interactive",
            "--user",
            "developer",
            "--workdir",
            "/work space",
            &launch.route.id,
            "pyright-langserver",
            "--stdio",
        ]
    );
    for bad in [
        "tcp://host:8080",
        "ssh://host",
        "unix://remote/path",
        "unix:///var/../x",
        "unix:////remote/share",
        "unix:///socket\nextra",
        "",
    ] {
        assert!(launch.command(bad).is_err(), "{bad}");
    }
    launch.route.id = "--help".into();
    assert!(launch.command(socket).is_err());
}

#[tokio::test]
async fn cancelled_launch_and_changed_configuration_never_reach_docker() {
    let temp = tempfile::tempdir().unwrap();
    let launch = plan(temp.path());
    let session = std::sync::Arc::new(());
    assert!(launch.spawn(&std::sync::Weak::new()).await.is_err());
    let Err(error) = launch.spawn(&std::sync::Arc::downgrade(&session)).await else {
        panic!("launched a process without a configuration");
    };
    if cfg!(target_os = "linux") {
        assert!(error.contains("Missing devcontainer.json"));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn only_an_explicit_second_click_approves_the_current_route_and_document() {
    use crate::containers::inventory::Container;
    use vsr_core::AppPaths;
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().canonicalize().unwrap();
    let root = base.join("проект with spaces");
    std::fs::create_dir(&root).unwrap();
    let paths =
        AppPaths::from_root_dirs(base.join("config"), base.join("data"), base.join("cache"));
    let mut state =
        VsrAppState::new_with_paths(Some(root.clone()), crate::LogBuffer::default(), paths)
            .unwrap();
    let file = root.join("source.txt");
    std::fs::write(&file, "test").unwrap();
    state.open_file(&file).unwrap();
    state.active_doc_mut().unwrap().language = LanguageId::Python;
    let launch = plan(&root);
    let r = &launch.route;
    let config = Config {
        path: r.config_path.clone(),
        hash: r.config_hash,
        cli: Some(r.cli.clone()),
        docker: Some(r.docker.clone()),
        language: Ok(launch.mount.clone()),
    };
    assert!(Launch::review(&state, &root, &config, Some(&r.id)).is_err());
    state.container_shell = Some(r.clone());
    assert!(Launch::review(&state, &root, &config, Some(&"b".repeat(64))).is_err());
    let mut dialog = Dialog { trust: true, config: Some(config.clone()), ..Default::default() };
    dialog.set_list(
        vec![Container {
            id: r.id.clone(),
            name: "fixture".into(),
            image: "debian".into(),
            state: "running".into(),
            status: "ready".into(),
        }],
        Some(r),
    );
    let ctx = egui::Context::default();
    let mut frame = |events| {
        let mut intent = Intent::None;
        let output = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                intent = dialog.language_controls(ui, &state, &root);
            });
        });
        (output, intent)
    };
    let mut click = |label: &str| {
        let (output, _) = frame(Vec::new());
        let pos = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing button {label}"));
        let event = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(pos)]);
        frame(vec![event(true)]);
        frame(vec![event(false)]).1
    };
    let run = "Run pyright-langserver in Container…";
    assert!(matches!(click(run), Intent::None));
    assert!(matches!(click("Cancel"), Intent::None));
    assert!(matches!(click(run), Intent::None));
    let Intent::Language(approved) = click("Confirm Language Server") else {
        panic!("not confirmed")
    };
    assert!(state.lsp_host.client(LanguageId::Python).is_none());
    assert!(state.lsp_host.container_language(&root).is_none());
    approved.verify_current(&state).unwrap();
    state.container_shell.as_mut().unwrap().id = "b".repeat(64);
    assert!(approved.verify_current(&state).is_err());
    state.container_shell = Some(r.clone());
    state.active_doc_mut().unwrap().id = DocumentId(999);
    assert!(approved.verify_current(&state).is_err());
    state.workspace_file = Some(root.join("project.code-workspace"));
    assert!(Launch::review(&state, &root, &config, Some(&r.id)).is_err());
    state.workspace_file = None;
    state.folders.push((base.join("another"), "another".into()));
    assert!(Launch::review(&state, &root, &config, Some(&r.id)).is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn docker_socket_must_remain_outside_the_workspace_and_match_its_identity() {
    use std::os::unix::{fs::symlink, net::UnixListener};
    use transport::socket;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let host = dir.path().join("docker.sock");
    let local = root.join("in-project.sock");
    let alias = dir.path().join("alias");
    let url = |path: &Path| format!("unix://{}", path.display());
    let _local = UnixListener::bind(&local).unwrap();
    assert!(socket(&url(&local), &root).is_err());
    symlink(&local, &alias).unwrap();
    assert!(socket(&url(&alias), &root).is_err());
    std::fs::remove_file(&alias).unwrap();
    std::fs::write(&host, b"not a socket").unwrap();
    assert!(socket(&url(&host), &root).is_err());
    std::fs::remove_file(&host).unwrap();
    let _first = UnixListener::bind(&host).unwrap();
    symlink(&host, &alias).unwrap();
    let pin = socket(&url(&alias), &root).unwrap();
    assert_eq!(pin, socket(&url(&host), &root).unwrap());
    // Retarget the alias while both original sockets are still listening.
    let other = dir.path().join("other.sock");
    let _other = UnixListener::bind(&other).unwrap();
    std::fs::remove_file(&alias).unwrap();
    symlink(&other, &alias).unwrap();
    assert_ne!(pin, socket(&url(&alias), &root).unwrap());
    std::fs::remove_file(&alias).unwrap();
    symlink(&host, &alias).unwrap();
    assert_eq!(pin, socket(&url(&alias), &root).unwrap());
    std::fs::remove_file(&host).unwrap();
    let _second = UnixListener::bind(&host).unwrap();
    assert_ne!(pin, socket(&url(&alias), &root).unwrap());
}
