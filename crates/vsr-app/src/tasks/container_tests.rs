use super::*;
use crate::containers::fixture_route;
use serde_json::json;
use std::fs;

fn project() -> (tempfile::TempDir, Workspace, Arc<TaskFolder>) {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let client = base.join("web project");
    let server = base.join("api");
    for root in [&client, &server] {
        fs::create_dir_all(root.join(".vscode")).unwrap();
        fs::write(root.join(".vscode/tasks.json"), json!({
            "version":"2.0.0",
            "tasks":[{
                "label":"Build", "type":"process", "command":"host",
                "linux":{"command":"container-tool", "group":"build"},
                "args":["${workspaceFolder:Web}", "${fileWorkspaceFolder}", "${file}",
                    "${relativeFile:Web}", "${relativeFileDirname}", "${fileDirnameBasename}",
                    "${workspaceFolderBasename}", "${fileBasenameNoExtension}${fileExtname}", "${/}"],
                "options":{"cwd":"${workspaceFolder:Web}/sub dir","env":{"ROOT":"${cwd}"}}
            }]
        }).to_string()).unwrap();
    }
    let route = fixture_route(&client);
    let workspace = Workspace {
        folders: vec![(client.clone(), "Web".into()), (server, "API".into())],
        workspace_file: None,
        file: Some(client.join("src").join("name ${value}.ts")),
        route: Some(route.clone()),
    };
    let folder = Arc::new(TaskFolder { route, path: "/workspace/Веб".into() });
    (tmp, workspace, folder)
}

#[test]
fn container_preview_uses_linux_overrides_and_only_the_selected_root() {
    let (_temp, scope, folder) = project();
    let mut picker = Picker::load(&scope, Group::Build, || false).unwrap();
    picker.trusted = true;
    picker.set_target(&scope, Destination::Probe);
    assert!(picker.approved().is_none() && !picker.trusted);
    picker.set_target(&scope, Destination::Ready(folder.clone()));
    assert_eq!(picker.visible[0], 0);
    assert!(!picker.trusted);
    let task = &picker.preview.as_ref().unwrap().steps[0];
    assert_eq!(task.executable, "container-tool");
    assert_eq!(task.cwd.to_str(), Some("/workspace/Веб/sub dir"));
    assert_eq!(
        task.args,
        [
            "/workspace/Веб",
            "/workspace/Веб",
            "/workspace/Веб/src/name ${value}.ts",
            "src/name ${value}.ts",
            "src",
            "src",
            "Веб",
            "name ${value}.ts",
            "/"
        ]
    );
    assert_eq!(task.env[0].1, folder.path);
    picker.trusted = true;
    let plan = picker.approved().unwrap();
    let source = &plan.source;
    let task = &plan.steps[0];
    task.validate(source).unwrap();
    assert!(task.terminal_options(None).is_err());
    let mut other = folder.route.clone();
    other.id = "f".repeat(64);
    assert!(task.terminal_options(Some(&other)).is_err());
    assert!(task.terminal_options(scope.route.as_ref()).is_ok());
    fs::write(&source.path, "{}").unwrap();
    assert!(task.validate(source).is_err());
    picker.set_target(&scope, Destination::Host);
    assert!(picker.approved().is_none());
}

#[test]
fn another_project_never_falls_back_to_the_host() {
    let (_temp, scope, folder) = project();
    let mut picker = Picker::load(&scope, Group::All, || false).unwrap();
    picker.set_target(&scope, Destination::Ready(folder));
    picker.trusted = true;
    assert!(picker.approved().is_some());
    picker.select(&scope, 1);
    assert!(picker.preview.is_err() && !picker.trusted && !picker.target.on_host());
    picker.trusted = true;
    assert!(picker.approved().is_none());
    picker.set_target(&scope, Destination::Host);
    assert!(picker.preview.as_ref().unwrap().steps[0].container.is_none() && !picker.trusted);
}

#[test]
fn other_folder_names_files_and_directories_are_rejected() {
    let (_temp, scope, folder) = project();
    let resolve = |input: &Value, file: Option<&Path>| {
        Task::resolve(input, &scope.folders[0].0, file, &scope.folders, Some(folder.clone()))
    };
    for arg in [
        "${workspaceFolder:API}",
        "${relativeFile:API}",
        "${workspaceFolderBasename:API}",
        "${env:HOME}",
    ] {
        assert!(resolve(
            &json!({"label":"A","type":"process","command":"echo","args":[arg]}),
            scope.file.as_deref()
        )
        .is_err());
    }
    for arg in ["${file}", "${fileBasename}", "${fileWorkspaceFolder}", "${relativeFile}"] {
        assert!(resolve(
            &json!({"label":"A","type":"process","command":"echo","args":[arg]}),
            Some(&scope.folders[1].0.join("secret"))
        )
        .is_err());
    }
    for cwd in ["/outside", "/workspace/Веб2", "sub/../../outside", r"C:\dev"] {
        assert!(resolve(
            &json!({"label":"A","type":"process","command":"echo","options":{"cwd":cwd}}),
            None
        )
        .is_err());
    }
    assert!(
        resolve(&json!({"label":"A","type":"process","command":"--docker-path"}), None).is_err()
    );
    let shell = resolve(
        &json!({"label":"A","type":"shell","command":"printf %s","args":["a'b $(echo unsafe)"]}),
        None,
    )
    .unwrap();
    assert_eq!(shell.executable, "/bin/sh");
    assert_eq!(shell.args, ["-c", r#"printf %s 'a'\''b $(echo unsafe)'"#]);
    assert_eq!(shell.cwd.to_str(), Some("/workspace/Веб"));
}

#[test]
fn changing_route_cancels_a_pending_request_even_when_roots_are_identical() {
    let (temp, scope, _folder) = project();
    let paths = vsr_core::AppPaths::from_root_dirs(
        temp.path().join("config"),
        temp.path().join("data"),
        temp.path().join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    state.workspace_root = Some(scope.folders[0].0.clone());
    state.folders = scope.folders;
    state.container_shell = scope.route;
    let ctx = egui::Context::default();
    open(&mut state, &ctx, Group::All);
    assert!(is_open(&ctx));
    state.container_shell.as_mut().unwrap().id = "b".repeat(64);
    let _ = ctx.run(Default::default(), |ctx| show(&mut state, ctx));
    assert!(!is_open(&ctx) && state.terminal_manager.is_empty());
}

#[test]
fn choose_container_and_read_folder_are_separate_clicks() {
    let (_temp, scope, _folder) = project();
    let mut picker = Picker::load(&scope, Group::All, || false).unwrap();
    picker.trusted = true;
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500., 680.));
    let frame = |picker: &mut Picker, events| {
        let mut probe = false;
        let out = ctx.run(
            egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    probe = picker.draw(ui, &scope);
                });
            },
        );
        (out, probe)
    };
    let click = |picker: &mut Picker, label: &str| {
        frame(picker, vec![]);
        let (out, _) = frame(picker, vec![]);
        let pos = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let center = t.visual_bounding_rect().center();
                    assert!(
                        s.clip_rect.contains(center) && screen.contains(center),
                        "clipped {label}"
                    );
                    Some(center)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        frame(picker, vec![egui::Event::PointerMoved(pos)]);
        let mut requested = false;
        for pressed in [true, false] {
            requested |= frame(
                picker,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            )
            .1;
        }
        requested
    };
    assert!(!click(&mut picker, "Dev Container aaaaaaaaaaaa · Web"));
    assert!(!picker.trusted && matches!(picker.target, Destination::Probe));
    assert!(click(&mut picker, "Read container folder"));
    assert!(picker.approved().is_none());
    assert!(!click(&mut picker, "Host"));
    assert!(!picker.trusted && picker.target.on_host());
}

// Called exclusively from the isolated, opt-in Docker fixture after ownership
// and project labels have been checked. No local command substitutes for the CLI.
#[cfg(target_os = "linux")]
pub(crate) async fn check_live_tasks(route: &Route) -> anyhow::Result<()> {
    use anyhow::{ensure, Context as _};
    use std::{process::Stdio, time::Duration};
    let root = &route.root;
    fs::create_dir(root.join(".vscode"))?;
    fs::create_dir(root.join("sub dir"))?;
    let literal = "a'b $(echo unsafe) & Я";
    fs::write(root.join(".vscode/tasks.json"),json!({
        "version":"2.0.0",
        "tasks":[
            {"label":"Both","group":"build","dependsOn":["Process","Shell"],"dependsOrder":"sequence"},
            {"label":"Process","type":"process","command":"invalid","linux":{"command":"/usr/bin/printf"},
             "args":["%s|","${workspaceFolder:Project}","${relativeFile}",literal,"","--container-id","007"]},
            {"label":"Shell","type":"shell","command":"test -f /.dockerenv && printf '%s|%s|%s|' \"$PWD\" \"$PROJECT\" \"$SECOND\" && printf '%s|'",
             "args":[literal],"options":{"cwd":"${workspaceFolder}/sub dir",
              "env":{"PROJECT":"${workspaceFolder:Project}", "SECOND":"two=2"}}}
        ]
    }).to_string())?;
    let scope = Workspace {
        folders: vec![(root.clone(), "Project".into())],
        workspace_file: None,
        file: Some(root.join("from-host")),
        route: Some(route.clone()),
    };
    let folder = route.task_folder().await.map_err(anyhow::Error::msg)?;
    ensure!(folder.path == "/workspace", "Unexpected task root");
    let mut picker = Picker::load(&scope, Group::Build, || false).map_err(anyhow::Error::msg)?;
    picker.set_target(&scope, Destination::Ready(Arc::new(folder)));
    let expected = [
        format!("/workspace|from-host|{literal}||--container-id|007|"),
        format!("/workspace/sub dir|/workspace|two=2|{literal}|"),
    ];
    ensure!(picker.approved().is_none(), "Task trusted by default");
    picker.trusted = true;
    let plan = picker.approved().context("Missing task preview")?;
    ensure!(plan.steps.len() == expected.len(), "Wrong dependency count");
    for (index, expected) in expected.iter().enumerate() {
        let approved = picker::checked(plan.clone(), index).await.map_err(anyhow::Error::msg)?;
        let task = &approved.steps[index];
        let opts = task.terminal_options(Some(route)).map_err(anyhow::Error::msg)?;
        ensure!(opts.env.is_empty(), "Container variables leaked into host CLI");
        let mut command = tokio::process::Command::new(opts.shell.context("Missing CLI")?);
        command
            .args(opts.args)
            .current_dir(opts.cwd.context("Missing host workspace")?)
            .kill_on_drop(true)
            .stdin(Stdio::null());
        let output = tokio::time::timeout(Duration::from_secs(30), command.output()).await??;
        ensure!(
            output.status.success() && output.stdout == expected.as_bytes(),
            "Container task {index} returned {:?}, expected {expected:?}, stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}
