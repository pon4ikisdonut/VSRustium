use super::*;
use crate::host;

fn project(dir: &Path) -> Result<(VsrAppState, InstalledExtension)> {
    let (mut state, ext) = setup(dir)?;
    let dir = dir.canonicalize()?;
    let first = dir.join("private-other");
    fs::create_dir_all(first.join(".vscode"))?;
    fs::write(first.join(FILE), "match in wrong folder")?;
    let project = dir.join("secret.code-workspace");
    fs::write(
        &project,
        r#"{
        // A saved, named second folder is active, not the primary root.
        "folders": [
            {"path":"private-other","name":"Secret A"},
            {"path":"workspace","name":"Workspace B"},
        ],
    }"#,
    )?;
    (state.folders, state.saved_folders) = crate::multi::read(&project)?;
    state.workspace_file = Some(project);
    state.workspace_root = Some(first);
    state.refresh_extensions();
    assert!(offers(&state).is_empty());
    let file = dir.join("workspace/draft.txt");
    fs::write(&file, "private text")?;
    state.open_file(&file).context("open active file")?;
    state.active_doc_mut().unwrap().insert_text("unsaved ");
    Ok((state, ext))
}

#[test]
fn workspace_contains_multi_checks_only_active_root_and_limits_all_payloads() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ext) = project(tmp.path())?;
    assert!(offers(&state)[ext.path.as_path()].contains(FILE));
    assert!(state.host.process.is_none() && !state.host.busy());
    assert!(review(&mut state).is_err(), "only the other folder matches");
    let chosen = state.folders[1].0.clone();
    fs::write(chosen.join(FILE), "marker-body")?;
    let launch = review(&mut state)?;
    let details = launch.description(&state);
    assert!(details.contains("Workspace B") && details.contains("No editor text"));
    assert!(!details.contains("Secret A") && !details.contains("private-other"));
    let Trigger::Workspace(marker) = &launch.selection.as_ref().unwrap().trigger else { panic!() };
    let (request, pending) = marker.activate(&state, launch.request.clone())?;
    let bound = marker.bound().unwrap();
    bound.check_request(&request, &pending)?;
    let root = node_path(&chosen)?;
    assert_eq!(request["root"], root);
    assert_eq!(request["folders"], json!([[root, "Workspace B"]]));
    for private in [
        "private-other",
        "Secret A",
        "secret.code-workspace",
        "draft.txt",
        "unsaved",
        "private text",
        "marker-body",
    ] {
        assert!(!request.to_string().contains(private));
    }

    state.host.workspace = Some(Workspace::capture(&state));
    state.host.marker_folder = Some(bound);
    for action in [json!({"command":"demo.scoped"}), json!({"treeCommand":{}}), json!({"tree":{}})]
    {
        let (body, pending) = host::payload(&state, action, None)?;
        assert_eq!(body["folders"], request["folders"]);
        assert_eq!(body["root"], root);
        let scope = state.host.marker_folder.as_ref().unwrap();
        scope.check_request(&body, &pending)?;
        for key in ["doc", "editorSettings", "test", "entry"] {
            let mut invalid = body.clone();
            invalid[key] = json!({});
            assert!(scope.check_request(&invalid, &pending).is_err());
        }
        let mut wrong = body;
        wrong["folders"][0][0] = json!("private-other");
        assert!(scope.check_request(&wrong, &pending).is_err());
    }
    // A separately reviewed replacement process still gets its own normal payload.
    let (other, _) = host::payload(&state, launch.request, None)?;
    assert_eq!(other["folders"].as_array().unwrap().len(), 2);
    assert_eq!(other["doc"]["text"], "unsaved private text");
    assert!(state.host.process.is_none());
    Ok(())
}

#[test]
fn workspace_contains_multi_requires_unambiguous_saved_folder_and_current_review() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, _) = project(tmp.path())?;
    let root = state.folders[1].0.clone();
    fs::write(root.join(FILE), "match")?;
    let workspace = state.workspace_file.take();
    assert!(offers(&state).is_empty());
    state.workspace_file = workspace;
    let first = state.folders[0].0.clone();
    for path in [root.clone(), root.join("nested")] {
        state.workspace_root = Some(path.clone());
        state.folders[0].0 = path.clone();
        state.saved_folders[0].0 = path;
        assert!(offers(&state).is_empty());
    }
    state.workspace_root = Some(first.clone());
    state.folders[0].0 = first.clone();
    state.saved_folders[0].0 = first.clone();
    let launch = review(&mut state)?;
    state.folders[1].1 = "Swapped".into();
    assert!(launch.approve(&mut state).is_err());
    state.folders[1].1 = "Workspace B".into();
    let launch = review(&mut state)?;
    state.open_file(&first.join(FILE)).context("switch folder")?;
    assert!(launch.approve(&mut state).is_err());
    let launch = review(&mut state)?;
    state.paths.data_dir = tmp.path().join("another-profile");
    assert!(launch.approve(&mut state).is_err());
    let outside = tmp.path().join("outside");
    fs::write(&outside, "x")?;
    state.open_file(&outside).context("external file")?;
    assert!(folder(&state).is_none());
    state.new_untitled_tab();
    assert!(folder(&state).is_none() && state.host.process.is_none());
    Ok(())
}

#[test]
fn workspace_contains_multi_rechecks_workspace_active_file_and_manifest() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ext) = project(tmp.path())?;
    let root = state.folders[1].0.clone();
    fs::write(root.join(FILE), "match")?;
    let launch = review(&mut state)?;
    fs::write(root.join("draft.txt"), "changed on disk")?;
    launch.approve(&mut state)?;
    assert!(checked(&mut state, Next::StartApproved).is_err());
    let workspace = state.workspace_file.clone().unwrap();
    let original = fs::read(&workspace)?;
    let launch = review(&mut state)?;
    fs::write(&workspace, r#"{"folders":[{"path":"private-other"}]}"#)?;
    launch.approve(&mut state)?;
    assert!(checked(&mut state, Next::StartApproved).is_err());
    assert!(review(&mut state).is_err());
    fs::write(workspace, original)?;
    let launch = review(&mut state)?;
    fs::write(ext.path.join("package.json"), "{}")?;
    launch.approve(&mut state)?;
    assert!(checked(&mut state, Next::StartApproved).is_err());
    assert!(state.host.process.is_none());
    Ok(())
}

#[test]
fn workspace_contains_multi_rejects_linked_active_file_or_project() -> Result<()> {
    for link_project in [false, true] {
        let tmp = tempfile::tempdir()?;
        let (mut state, _) = project(tmp.path())?;
        fs::write(state.folders[1].0.join(FILE), "match")?;
        let source = if link_project {
            state.workspace_file.as_ref().unwrap()
        } else {
            state.active_doc().unwrap().path.as_ref().unwrap()
        };
        fs::hard_link(source, tmp.path().join("link"))?;
        assert!(review(&mut state).is_err());
        assert!(state.host.process.is_none());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn workspace_contains_multi_rejects_folder_link_hidden_by_workspace_loading() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, _) = project(tmp.path())?;
    let root = state.folders[1].0.clone();
    fs::write(root.join(FILE), "match")?;
    std::os::unix::fs::symlink(&root, tmp.path().join("alias"))?;
    let path = state.workspace_file.as_ref().unwrap();
    fs::write(path, fs::read_to_string(path)?.replace("\"workspace\"", "\"alias\""))?;
    (state.folders, state.saved_folders) = crate::multi::read(path)?;
    assert_eq!(state.folders[1].0, root);
    assert!(review(&mut state).is_err());
    assert!(state.host.process.is_none());
    Ok(())
}

#[test]
fn workspace_contains_multi_live_node_limits_commands_and_stops_on_switch() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let (mut state, _) = project(tmp.path())?;
    let ctx = egui::Context::default();
    fs::write(state.folders[1].0.join(FILE), "marker")?;
    review(&mut state)?.approve(&mut state)?;
    checked(&mut state, Next::StartApproved)?.start_approved(&mut state)?;
    wait(&mut state, &ctx);
    assert_eq!(state.host.owner.as_deref(), Some("demo.project"), "{:?}", state.status_toast);
    host::registered(&mut state, "demo.scoped")?;
    assert!(state.host.command_settings.is_none());
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "Only workspace B");
    assert_eq!(state.active_doc().unwrap().buffer.text(), "unsaved private text");
    let first = state.folders[0].0.join(FILE);
    state.open_file(&first).context("switch folder")?;
    host::execute(&mut state, "demo.scoped");
    assert!(state.host.process.is_none() && state.host.commands.is_empty());
    Ok(())
}

#[test]
fn workspace_contains_multi_live_node_rejects_replaced_package_at_start() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    for source in ["package.json", "index.cjs"] {
        let tmp = tempfile::tempdir()?;
        let (mut state, ext) = project(tmp.path())?;
        let ctx = egui::Context::default();
        fs::write(state.folders[1].0.join(FILE), "marker")?;
        review(&mut state)?.approve(&mut state)?;
        let launch = checked(&mut state, Next::StartApproved)?;
        let path = ext.path.join(source);
        let mut bytes = fs::read(&path)?;
        bytes.push(b' ');
        fs::write(path, bytes)?;
        launch.start_approved(&mut state)?;
        wait(&mut state, &ctx);
        assert!(state.host.process.is_none() && state.host.commands.is_empty());
        assert!(state
            .status_toast
            .as_ref()
            .unwrap()
            .message
            .contains("Extension changed after review"));
    }
    Ok(())
}
