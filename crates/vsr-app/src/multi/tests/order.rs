use super::*;
use crate::launch::Start;
use FolderMove::{Down, Up};

#[test]
fn move_roots_preserves_expansion_dirty_editor_and_jsonc_on_save_and_save_as() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let a = base.join("a");
    let b = base.join("Вторая папка");
    let src = a.join("src");
    fs::create_dir_all(&src)?;
    fs::create_dir(&b)?;
    fs::create_dir(base.join("copies"))?;
    let file = base.join("project.code-workspace");
    let copy = base.join("copies/copy.code-workspace");
    let left = r#"{/* A */"pa\u0074h":".\/a","name":"Same","tool":{"n":1e+1}}"#;
    let right = r#"{/* B */"uri":"URI","name":"Same","extra":[1,2,]}"#
        .replace("URI", &vsr_lsp::path_to_file_uri(&b).replace('/', r"\/"));
    let layout = |first: &str, second: &str| {
        format!(
            r#"{{"folders":[{first}, // gap
  {second},], "settings":{{"editor.fontSize":17}}}}"#
        )
        .replace('\n', "\r\n")
    };
    let original = layout(left, &right);
    fs::write(&file, &original)?;
    let edited = src.join("main.txt");
    fs::write(&edited, "disk")?;
    let mut state = isolated(&base)?;
    assert!(state.open_workspace(&file));
    let id = state.open_file(&edited).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft ");
    let tree = state.file_tree.as_mut().unwrap();
    tree.expand(&src)?;
    tree.collapse(&b);

    for (path, direction) in [(&a, Up), (&b, Down), (&src, Down)] {
        assert!(state.move_workspace_folder(path, direction).is_err());
    }
    assert!(!state.workspace_folders_changed());
    state.move_workspace_folder(&b, Up)?;
    assert_eq!(state.workspace_root.as_ref(), Some(&b));
    assert_eq!(state.active_root(), Some(&a));
    assert_eq!(state.workspace_id(), Some(&file));
    assert!(state.workspace_folders_changed());
    let tree = state.file_tree.as_ref().unwrap();
    assert_eq!(tree.root().children[0].path, b);
    assert!(!tree.root().children[0].expanded);
    assert!(tree.find_node(&src).unwrap().expanded);
    assert_eq!(fs::read_to_string(&file)?, original);
    state.move_workspace_folder(&b, Down)?;
    assert!(!state.workspace_folders_changed());
    state.move_workspace_folder(&a, Down)?;
    command(&mut state, &egui::Context::default(), "workbench.action.saveWorkspace");
    let saved = layout(&right, left);
    assert_eq!(fs::read_to_string(&file)?, saved);
    assert!(!state.workspace_folders_changed());
    let mut reopened = isolated(&base)?;
    assert!(reopened.open_workspace(&file));
    assert_eq!(reopened.folders, state.folders);
    assert_eq!(reopened.workspace_root.as_ref(), Some(&b));

    state.move_workspace_folder(&a, Up)?;
    state.save_workspace(&copy)?;
    assert_eq!(fs::read_to_string(&copy)?, original.replace(r#".\/a"#, "../a"));
    assert_eq!(read(&copy)?.0, state.folders);
    assert_eq!(fs::read_to_string(&file)?, saved);
    assert_eq!(state.active_tab, Some(id));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft disk");
    assert!(state.active_tab_ref().unwrap().is_dirty());
    assert_eq!(fs::read_to_string(&edited)?, "disk");
    Ok(())
}

#[test]
fn reorder_does_not_overwrite_a_workspace_draft_or_an_external_folder_change() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    fs::create_dir(base.join("a"))?;
    fs::create_dir(base.join("b"))?;
    let file = base.join("test.code-workspace");
    let copy = base.join("existing.code-workspace");
    let source = r#"{"folders":[{"path":"a","rev":1},{"path":"b"}]}"#;
    fs::write(&file, source)?;
    fs::write(&copy, "unchanged")?;
    let mut state = isolated(&base)?;
    assert!(state.open_workspace(&file));
    state.open_file(&file).unwrap();
    state.active_doc_mut().unwrap().insert_text("// draft\n");
    state.move_workspace_folder(&base.join("a"), Down)?;
    for target in [&file, &copy] {
        assert!(state.save_workspace(target).is_err());
    }
    assert!(state.active_doc_mut().unwrap().undo());
    assert!(!state.active_tab_ref().unwrap().is_dirty());
    let changed = source.replace(":1", ":2");
    fs::write(&file, &changed)?;
    for target in [&file, &copy] {
        assert!(state.save_workspace(target).is_err());
    }
    assert!(state.workspace_folders_changed());
    assert_eq!(state.workspace_id(), Some(&file));
    assert_eq!(fs::read_to_string(file)?, changed);
    assert_eq!(fs::read_to_string(copy)?, "unchanged");
    Ok(())
}

fn poll_launch(state: &mut VsrAppState) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while state.debug.launch.loading() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
        state.debug.launch.poll();
    }
}

#[test]
fn order_keeps_the_selected_launch_source_but_invalidates_approval() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    let file = base.join("project.code-workspace");
    let copy = base.join("copy.code-workspace");
    let config = r#"{"configurations":[{"name":"Run","type":"debugpy","request":"launch","program":"run.py"}]}"#;
    for name in ["a", "b"] {
        let root = base.join(name);
        fs::create_dir_all(root.join(".vscode"))?;
        fs::write(root.join(".vscode/launch.json"), config)?;
    }
    fs::write(
        &file,
        format!(
            r#"{{"folders":[{{"name":"Same","path":"a"}},{{"name":"Same","path":"b"}}],"launch":{config}}}"#
        ),
    )?;
    let mut state = isolated(&base)?;
    assert!(state.open_workspace(&file));
    poll_launch(&mut state);
    assert!(matches!(state.resolve_launch_profile(), Ok(Start::Pending)));
    state.debug.launch.approve();
    state.move_workspace_folder(&base.join("a"), Down)?;
    assert!(!state.debug.launch.reviewing());
    poll_launch(&mut state);
    assert_eq!(state.debug.launch.selected_name(), "Run (Same · folder 2)");
    assert!(matches!(state.resolve_launch_profile(), Ok(Start::Pending)));
    assert_eq!(state.debug.launch.review().unwrap().0, base.join("a/.vscode/launch.json"));
    state.debug.launch.cancel_review();
    let workspace_choice = state.debug.launch.choices().last().unwrap().0;
    state.debug.launch.selection = workspace_choice;
    state.save_workspace(&copy)?;
    poll_launch(&mut state);
    assert_eq!(state.debug.launch.selected_name(), "Run (Workspace)");
    assert!(state.terminal_manager.is_empty());
    Ok(())
}

#[test]
fn move_to_edges_preserves_middle_order_and_round_trips() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    for name in ["a", "b", "c", "d"] {
        fs::create_dir(base.join(name))?;
    }
    let file = base.join("edges.code-workspace");
    fs::write(&file, r#"{"folders":[{"path":"a"},{"path":"b"},{"path":"c"},{"path":"d"}]}"#)?;
    let mut state = isolated(&base)?;
    assert!(state.open_workspace(&file));
    state.move_workspace_folder(&base.join("d"), FolderMove::First)?;
    assert_eq!(
        state.folders.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>(),
        ["d", "a", "b", "c"]
    );
    state.move_workspace_folder(&base.join("d"), FolderMove::Last)?;
    assert!(!state.workspace_folders_changed());
    assert_eq!(state.folders, read(&file)?.0);
    Ok(())
}
