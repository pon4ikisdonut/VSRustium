use super::*;
use std::fs;
use vsr_core::AppPaths;

const PROJECT: &str = r#"{
    // Use the same folder parser as Open Workspace.
    "folders": [{"name": "Web", "path":"web"}, {"name":"Сервис", "path":"server"}],
    "settings": {"editor.tabSize": 3, },
}"#;

fn setup(root: &Path) -> anyhow::Result<VsrAppState> {
    fs::create_dir(root.join("web"))?;
    fs::create_dir(root.join("server"))?;
    let file = root.join("project.code-workspace");
    fs::write(&file, PROJECT)?;
    VsrAppState::new_with_paths(
        Some(file),
        crate::LogBuffer::default(),
        AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache")),
    )
}

fn fixture(state: &VsrAppState, root: &Path) -> Mount {
    let local = root.join("mount");
    fs::create_dir(&local).unwrap();
    Mount::fixture(local, Workspace::capture(state).unwrap(), None)
}

#[test]
fn refuses_unsaved_folders_and_changed_or_dirty_windows_during_connect() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut state = setup(&root)?;
    let pending = fixture(&state, &root);
    let other = root.join("other.code-workspace");
    fs::write(&other, PROJECT)?;
    state.open_workspace(&other);
    assert!(attach(&mut state, pending).unwrap_err().contains("Workspace changed"));
    assert!(!root.join("mount").exists());
    assert_eq!(state.workspace_id(), Some(&other));

    let pending = fixture(&state, &root);
    state.remove_folder(&root.join("server"));
    assert!(Workspace::capture(&state).is_err());
    assert!(attach(&mut state, pending).unwrap_err().contains("Save the workspace"));
    state.open_workspace(&other);
    let pending = fixture(&state, &root);
    fs::write(&other, PROJECT.replace("Сервис", "API"))?;
    state.open_workspace(&other);
    assert!(attach(&mut state, pending).unwrap_err().contains("Workspace changed"));
    let pending = fixture(&state, &root);
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("unsaved");
    assert!(attach(&mut state, pending).unwrap_err().contains("Save edits"));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "unsaved");
    assert!(!state.remote.is_mounted());

    state.close_tab(state.active_tab.unwrap());
    state.activate_folders(state.folders.clone(), None);
    assert!(Workspace::capture(&state).is_err());
    assert!(!root.join("mount").exists());
    Ok(())
}

#[test]
fn mounted_workspace_cannot_run_a_named_local_terminal_profile() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut state = setup(&root)?;
    let mount = fixture(&state, &root);
    let local = mount.local.clone();
    state.remote.mounted = Some(mount);
    state.open_folder(&local);
    for platform in ["linux", "osx", "windows"] {
        state.settings.extra.insert(
            format!("terminal.integrated.defaultProfile.{platform}"),
            serde_json::json!("Configured Shell"),
        );
    }
    state.spawn_terminal_tab();
    assert!(state.terminal_manager.is_empty());
    assert!(state.status_toast.as_ref().unwrap().message.contains("Local terminal profiles"));
    Ok(())
}

#[test]
fn disconnect_restores_the_named_workspace_and_keeps_unrelated_settings_edits() -> anyhow::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut state = setup(&root)?;
    let workspace = state.workspace_file.clone().unwrap();
    let folders = state.folders.clone();
    let local_file = root.join("web/local.txt");
    fs::write(&local_file, "local")?;
    let local_id = state.open_file(&local_file).unwrap();
    let mount = fixture(&state, &root);
    let local = mount.local.clone();
    let remote_file = local.join("note.txt");
    fs::write(&remote_file, "fixture")?;
    state.remote.mounted = Some(mount);
    state.open_folder(&local);
    state.open_file(&remote_file).unwrap();
    assert!(state.recent_workspaces.entries().iter().all(|entry| entry.path != local));
    fs::write(&workspace, PROJECT.replace("Сервис", "unreviewed"))?;
    assert!(disconnect(&mut state).unwrap_err().contains("changed on disk"));
    assert_eq!(state.workspace_root.as_ref(), Some(&local));
    assert!(state.remote.is_mounted());
    fs::write(&workspace, PROJECT.replace(": 3", ": 7"))?;
    disconnect(&mut state).unwrap();
    assert!(!state.remote.is_mounted());
    assert_eq!(state.workspace_file, Some(workspace));
    assert_eq!(state.folders, folders);
    assert!(!state.workspace_folders_changed());
    assert_eq!(state.settings.editor_tab_size, 7);
    assert_eq!(state.tabs.len(), 1);
    assert_eq!(state.active_tab, Some(local_id));
    assert_eq!(fs::read_to_string(remote_file)?, "fixture");
    Ok(())
}

#[test]
fn mixed_roots_block_detach_but_a_different_local_project_is_kept() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut state = setup(&root)?;
    let mount = fixture(&state, &root);
    let local = mount.local.clone();
    state.remote.mounted = Some(mount);
    state.activate_folders(
        vec![(root.join("server"), "server".into()), (local.clone(), "mounted".into())],
        None,
    );
    assert!(disconnect(&mut state).is_err());
    assert_eq!(state.folders.len(), 2);
    assert!(state.remote.is_mounted());
    // This fixture uses an ordinary directory. On Windows the Git probe
    // holds its cwd open and a queued watcher can still own the directory.
    // Poll the workbench until it can drop both on the folder switch.
    #[cfg(windows)]
    {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        while state.git.discovering || state.watcher.is_none() {
            state.drain_async_messages();
            anyhow::ensure!(
                start.elapsed() < Duration::from_secs(15),
                "Mixed workspace startup timed out (Git active: {}, watcher ready: {})",
                state.git.discovering,
                state.watcher.is_some()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    state.open_folder(&root.join("server"));
    disconnect(&mut state).unwrap();
    assert_eq!(state.workspace_id(), Some(&root.join("server")));
    assert!(!state.remote.is_mounted());
    assert!(!local.try_exists()?);
    Ok(())
}

#[test]
fn lost_mount_blocks_explorer_creation_and_deletion() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut state = setup(&root)?;
    let local = root.join("server");
    let file = local.join("keep.txt");
    fs::write(&file, "before")?;
    state.remote.mounted = Some(Mount::fixture(local.clone(), Workspace::default(), Some(123)));
    assert!(state.create_explorer_entry(&local, "new", true).is_err());
    assert!(state.delete_explorer_entry(&file, false).is_err());
    assert!(!local.join("new").exists());
    assert_eq!(fs::read_to_string(&file)?, "before");
    Ok(())
}

#[test]
fn lost_mount_blocks_editor_writes_and_allows_an_explicit_local_copy() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut state = setup(&root)?;
    let local = root.join("missing");
    fs::create_dir(&local)?;
    let path = local.join("original.txt");
    fs::write(&path, "before")?;
    let id = state.open_file(&path).unwrap();
    state.active_doc_mut().unwrap().insert_text("changed ");
    // A valid-looking file under a detached path must not bypass the check.
    state.remote.mounted = Some(Mount::fixture(local.clone(), Workspace::default(), Some(123)));
    assert!(!state.save_tab_inner(id, false));
    assert!(!state.save_tab_as(id, local.join("new.txt")));
    assert_eq!(fs::read_to_string(&path)?, "before");
    assert!(!local.join("new.txt").exists());
    assert!(state.has_dirty_tabs());
    let copy = root.join("missing-backup.txt");
    assert!(state.save_tab_as(id, copy.clone()));
    assert_eq!(fs::read_to_string(copy)?, "changed before");
    Ok(())
}

#[test]
fn worker_failure_leaves_the_original_workspace_and_recovery_owner_in_place() -> anyhow::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut state = setup(&root)?;
    crate::session::begin(&mut state);
    let (tx, rx) = mpsc::channel();
    state.remote.pending = Some(rx);
    drop(tx);
    poll(&mut state, &Context::default());
    assert!(state.remote.pending.is_none());
    assert!(!state.remote.is_mounted());
    assert_eq!(state.folders.len(), 2);
    assert!(state.hot_exit_enabled && state.session_lock.is_some());
    assert_eq!(state.status_toast.unwrap().message, "SSHFS worker exited");
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn live_sshfs_round_trip_when_requested() -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    if std::env::var("VSRUSTIUM_TEST_SSHFS").as_deref() != Ok("1") {
        return Ok(());
    }
    // A disposable loopback-only SSH host and its own test account are
    // prerequisites. The editor keeps strict host-key checking enabled.
    let folder = PathBuf::from(std::env::var("VSRUSTIUM_TEST_SSHFS_PATH")?);
    assert!(folder.is_absolute() && folder.canonicalize()? == folder && folder.is_dir());
    let mode = folder.metadata()?.mode();
    let server = folder.join("note.txt");
    assert!(server.is_file() && !server.is_symlink());
    let original = fs::read_to_string(&server)?;
    assert!(matches!(original.as_str(), "original" | "original\n"));
    let spec = source("vsrfixture@vsr-loopback", folder.to_str().unwrap()).unwrap();

    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut state = setup(&root)?;
    crate::session::begin(&mut state);
    let before = Workspace::capture(&state).unwrap();
    let ctx = Context::default();
    let message = |s: &VsrAppState| s.status_toast.as_ref().map(|t| t.message.clone());
    let connect = |state: &mut VsrAppState| {
        begin(state, spec.clone()).unwrap();
        let start = Instant::now();
        while state.remote.pending.is_some() {
            assert!(start.elapsed() < Duration::from_secs(35), "SSHFS timeout");
            poll(state, &ctx);
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(state.remote.is_mounted(), "{:?}", message(state));
        assert!(!state.hot_exit_enabled && state.session_lock.is_none());
        let local = state.workspace_root.clone().unwrap();
        assert_eq!(state.folders.len(), 1);
        assert!(!state.recent_workspaces.entries().iter().any(|entry| entry.path == local));
        local
    };
    let local = connect(&mut state);
    assert_eq!(folder.metadata()?.mode(), mode);
    let path = local.join("note.txt");
    let id = state.open_file(&path).unwrap();
    assert_eq!(state.active_doc().unwrap().buffer.text(), original);
    state.active_doc_mut().unwrap().insert_text("remote ");
    assert!(disconnect(&mut state).unwrap_err().contains("Save your edits"));
    assert_eq!(fs::read_to_string(&server)?, original);
    assert!(state.save_tab(id), "{:?}", message(&state));
    assert_eq!(fs::read_to_string(&server)?, format!("remote {original}"));
    assert!(state.active_doc_mut().unwrap().undo());
    assert!(state.save_tab(id), "{:?}", message(&state));
    assert_eq!(fs::read_to_string(&server)?, original);
    disconnect(&mut state).unwrap();
    assert!(!state.remote.is_mounted());
    assert!(!local.exists());
    assert!(state.tabs.iter().all(|t| t.id != id));
    assert_eq!(Workspace::capture(&state).unwrap(), before);
    assert!(!state.workspace_folders_changed());
    crate::session::begin(&mut state);
    assert!(state.hot_exit_enabled && state.session_lock.is_some());

    // Detach a second connection outside the editor while a tab is dirty.
    // Even a privileged test runner must refuse Save As into the empty
    // underlying directory, while preserving a local escape path.
    let local = connect(&mut state);
    let id = state.open_file(&local.join("note.txt")).unwrap();
    state.active_doc_mut().unwrap().insert_text("rescued ");
    let start = Instant::now();
    loop {
        state.remote.mounted.as_ref().unwrap().ensure_attached().unwrap();
        let output = mount::unmount_command(&local).map_err(anyhow::Error::msg)?.output()?;
        if output.status.success() {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "Cannot detach the temporary test mount: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!state.save_tab(id));
    assert!(!state.save_tab_as(id, local.join("accidental-copy.txt")));
    assert!(state.has_dirty_tabs());
    assert!(fs::read_dir(&local)?.next().is_none());
    assert!(disconnect(&mut state).is_err());
    let rescued = root.join("rescued.txt");
    assert!(state.save_tab_as(id, rescued.clone()));
    assert_eq!(fs::read_to_string(&rescued)?, format!("rescued {original}"));
    disconnect(&mut state).unwrap();
    assert_eq!(Workspace::capture(&state).unwrap(), before);
    assert_eq!(fs::read_to_string(&server)?, original);
    assert_eq!(folder.metadata()?.mode(), mode);
    assert!(!local.exists() && !state.remote.is_mounted());
    assert_eq!(state.active_doc().unwrap().path.as_ref(), Some(&rescued));
    Ok(())
}

#[test]
fn workspace_edits_check_unopened_remote_files_before_editing_open_tabs() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let mut state = setup(&root)?;
    let open = root.join("a-local.txt");
    fs::write(&open, "before")?;
    state.open_file(&open).unwrap();
    let mount = fixture(&state, &root);
    let closed = mount.local.join("remote.txt");
    fs::write(&closed, "before")?;
    state.remote.mounted = Some(mount);

    let edit = vsr_core::TextEdit::new(
        vsr_core::Range::new(vsr_core::Position::new(0, 0), vsr_core::Position::new(0, 6)),
        "after",
    );
    let change = vsr_lsp::LspWorkspaceEdit {
        changes: [
            (vsr_lsp::path_to_file_uri(&open), vec![edit.clone()]),
            (vsr_lsp::path_to_file_uri(&closed), vec![edit]),
        ]
        .into(),
    };
    let plan = state.validate_workspace_edit(&change, &Default::default()).unwrap();
    assert_eq!(plan.documents[0].path, open);
    assert!(state.apply_validated_workspace_edit(&plan).is_err());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "before");
    assert_eq!(fs::read_to_string(closed)?, "before");
    Ok(())
}
