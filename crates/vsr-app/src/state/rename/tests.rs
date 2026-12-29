use super::*;
use crate::state::{ConflictState, LspRequestKind, PendingLspRequest};
use vsr_core::{AppPaths, Diagnostic, DiagnosticSeverity, Range};
use vsr_workspace::FileTree;

// Only the local tree and editor are needed. Do not start watchers, Git or servers.
fn project() -> Result<(tempfile::TempDir, PathBuf, VsrAppState)> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let paths =
        AppPaths::from_root_dirs(base.join("config"), base.join("data"), base.join("cache"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let root = base.join("workspace");
    fs::create_dir(&root)?;
    state.workspace_root = Some(root.clone());
    // Install the same document routes as a real folder switch without
    // starting watchers or granting permission to run local servers.
    state.folders = vec![(root.clone(), "workspace".into())];
    state.reset_lsp_folders();
    Ok((dir, root, state))
}

#[test]
fn rename_keeps_dirty_mirrors_and_reopens_language_at_the_new_path() -> Result<()> {
    let (_dir, root, mut state) = project()?;
    let old = root.join("first.txt");
    let new = root.join("заметка 2.md");
    let source = "\u{feff}one\r\ntwo\r\n";
    fs::write(&old, source)?;
    state.file_tree = Some(FileTree::new(&root, &[])?);
    let diagnostic = Diagnostic::new(Range::default(), DiagnosticSeverity::Error, "old");
    state.workspace_diagnostics.insert(old.clone(), vec![diagnostic]);
    let id = state.open_file(&old).unwrap();
    state.toggle_split();
    let doc = state.active_doc_mut().unwrap();
    doc.insert_text("draft ");
    doc.toggle_breakpoint(1);
    let before = doc.clone();
    let baseline = state.file_snapshots[&old];
    assert!(state.lsp_host.tracks(&old, LanguageId::PlainText));
    let request = PendingLspRequest {
        request_id: 3,
        kind: LspRequestKind::DocumentSymbol,
        path: old.clone(),
        document_version: before.version,
        expected_versions: state.open_document_versions(),
        new_name: None,
    };
    state.pending_lsp_requests.insert(3, request);
    state.rename_explorer_entry(&old, "заметка 2.md")?;
    assert_eq!(state.split_tabs(), Some([id, id]));
    assert_eq!(state.tabs[0].title(), "заметка 2.md");
    assert!(!old.exists());
    assert_eq!(fs::read_to_string(&new)?, source);
    assert!(state.file_tree.as_ref().unwrap().find_node(&new).is_some());
    assert_eq!(state.file_snapshots[&new], baseline);
    assert!(!state.file_snapshots.contains_key(&old));
    assert!(!state.lsp_host.tracks(&old, LanguageId::PlainText));
    assert!(state.lsp_host.tracks(&new, LanguageId::Markdown));
    assert!(state.pending_lsp_requests.is_empty() && state.workspace_diagnostics.is_empty());
    assert_eq!(state.open_file(&new), Some(id));
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.id, before.id);
    assert_eq!(doc.version, before.version);
    assert_eq!(doc.cursors, before.cursors);
    assert_eq!(doc.breakpoints, before.breakpoints);
    assert!(doc.is_dirty() && doc.diagnostics.is_empty());
    assert!(doc.undo() && !doc.is_dirty() && doc.redo());
    assert!(state.save_tab(id));
    assert_eq!(fs::read(&new)?, before.to_save_bytes());
    assert!(!old.exists());
    Ok(())
}

#[test]
fn folder_rename_updates_open_children_and_reopen_history_only_in_that_folder() -> Result<()> {
    let (_dir, root, mut state) = project()?;
    let from = root.join("src");
    let to = root.join("lib");
    let neighbor = root.join("src-other");
    fs::create_dir_all(from.join("nested"))?;
    fs::create_dir(&neighbor)?;
    for path in [
        from.join("a.txt"),
        from.join("nested/b.txt"),
        from.join("closed.txt"),
        neighbor.join("a.txt"),
    ] {
        fs::write(path, "disk")?;
    }
    let mut tree = FileTree::new(&root, &[])?;
    tree.expand(&from)?;
    tree.expand(&from.join("nested"))?;
    state.file_tree = Some(tree);
    let closed = state.open_file(&from.join("closed.txt")).unwrap();
    state.close_tab(closed);
    let first = state.open_file(&from.join("a.txt")).unwrap();
    state.active_doc_mut().unwrap().insert_text("dirty ");
    let second = state.open_file(&from.join("nested/b.txt")).unwrap();
    let other = state.open_file(&neighbor.join("a.txt")).unwrap();
    state.rename_explorer_entry(&from, "lib")?;
    assert!(state.file_tree.as_ref().unwrap().find_node(&to.join("nested/b.txt")).is_some());
    assert_eq!(state.active_tab, Some(other));
    assert_eq!(state.open_file(&neighbor.join("a.txt")), Some(other));
    assert_eq!(state.open_file(&to.join("nested/b.txt")), Some(second));
    assert!(!state.active_doc().unwrap().is_dirty());
    state.active_doc_mut().unwrap().insert_text("my edit ");
    fs::write(to.join("nested/b.txt"), "external")?;
    assert!(!state.save_tab(second));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "my edit disk");
    assert_eq!(fs::read_to_string(to.join("nested/b.txt"))?, "external");
    assert_eq!(state.open_file(&to.join("a.txt")), Some(first));
    assert_eq!(fs::read_to_string(to.join("a.txt"))?, "disk");
    assert!(state.save_tab(first));
    assert_eq!(fs::read_to_string(to.join("a.txt"))?, "dirty disk");
    assert_eq!(fs::read_to_string(neighbor.join("a.txt"))?, "disk");
    state.reopen_closed_file();
    assert_eq!(state.active_doc().unwrap().path, Some(to.join("closed.txt")));
    assert!(!from.exists());
    Ok(())
}

#[test]
fn locked_or_externally_changed_child_stops_the_folder_move_before_mutation() -> Result<()> {
    let (_dir, root, mut state) = project()?;
    let folder = root.join("src");
    fs::create_dir(&folder)?;
    let path = folder.join("file.txt");
    fs::write(&path, "one")?;
    state.open_file(&path).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft ");
    let snapshots = state.file_snapshots.clone();
    let guard = EditorWrite::try_begin(&path)?;
    assert!(state.rename_explorer_entry(&folder, "new").is_err());
    drop(guard);
    fs::write(&path, "two")?;
    assert!(state.rename_explorer_entry(&folder, "new").is_err());
    assert!(matches!(state.conflict_state(&path), Some(ConflictState::Modified(_))));
    assert_eq!(state.file_snapshots, snapshots);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft one");
    assert_eq!(fs::read_to_string(path)?, "two");
    assert!(!root.join("new").exists());
    Ok(())
}

#[test]
fn refuses_traversal_existing_files_and_deleted_destinations_with_live_drafts() -> Result<()> {
    let (_dir, root, mut state) = project()?;
    let source = root.join("a.txt");
    let other = root.join("b.txt");
    fs::write(&source, "first")?;
    fs::write(&other, "second")?;
    for name in [
        "",
        ".",
        "..",
        "../outside",
        "a/b",
        r"a\b",
        "/abs",
        "C:stream",
        "aux.txt",
        "file. ",
        "b.txt",
    ] {
        assert!(state.rename_explorer_entry(&source, name).is_err(), "{name}");
    }
    assert_eq!(fs::read_to_string(&other)?, "second");
    state.workspace_file = Some(source.clone());
    assert!(state.rename_explorer_entry(&source, "moved").is_err());
    state.workspace_file = None;
    assert!(state.rename_explorer_entry(&root, "outside").is_err());
    let id = state.open_file(&other).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft ");
    fs::remove_file(&other)?;
    assert!(state.rename_explorer_entry(&source, "b.txt").is_err());
    #[cfg(windows)]
    assert!(state.rename_explorer_entry(&source, "B.TXT").is_err());
    assert_eq!(state.active_tab, Some(id));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft second");
    assert_eq!(fs::read_to_string(source)?, "first");
    assert!(!other.exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn rejects_dangling_destinations_and_redirected_source_directories() -> Result<()> {
    use std::os::unix::fs::symlink;
    let (dir, root, mut state) = project()?;
    let source = root.join("a.txt");
    let link = root.join("broken");
    fs::write(&source, "first")?;
    symlink("missing", &link)?;
    assert!(state.rename_explorer_entry(&source, "broken").is_err());
    assert!(link.is_symlink());
    let outside = dir.path().join("external");
    fs::write(&outside, "untouched")?;
    symlink(dir.path(), root.join("alias"))?;
    assert!(state.rename_explorer_entry(&root.join("alias/external"), "moved").is_err());
    assert_eq!(fs::read_to_string(outside)?, "untouched");
    Ok(())
}

#[test]
fn explorer_creates_and_deletes_only_inside_an_open_folder() -> Result<()> {
    let (_dir, root, mut state) = project()?;
    let other = root.with_file_name("other");
    fs::create_dir(&other)?;
    assert!(state.create_explorer_entry(&other, "new", true).is_err());
    assert!(!other.join("new").exists());
    for name in ["", ".", "..", "../new", "nested/new", r"nested\new", "NUL", "a:stream"] {
        assert!(state.create_explorer_entry(&root, name, false).is_err());
    }
    assert_eq!(fs::read_dir(&root)?.count(), 0);
    state.folders = vec![(root, "First".into()), (other.clone(), "Second".into())];
    state.file_tree = Some(FileTree::from_folders(&state.folders, &[])?);
    let folder = state.create_explorer_entry(&other, "notes", true)?;
    state.file_tree.as_mut().unwrap().expand(&folder)?;
    let file = state.create_explorer_entry(&folder, "new.txt", false)?;
    assert!(state.file_tree.as_ref().unwrap().find_node(&file).is_some());
    assert!(state.delete_explorer_entry(&folder, false).is_err());
    assert!(file.is_file());
    state.delete_explorer_entry(&file, false)?;
    assert!(!file.exists());
    assert!(state.file_tree.as_ref().unwrap().find_node(&file).is_none());
    assert!(state.delete_explorer_entry(&other, true).is_err());
    let nested = state.create_explorer_entry(&folder, "nested", true)?;
    state.folders.push((nested.clone(), "Nested".into()));
    assert!(state.delete_explorer_entry(&folder, true).is_err());
    assert!(state.delete_explorer_entry(&nested, true).is_err());
    assert!(nested.is_dir());
    state.folders.pop();
    state.delete_explorer_entry(&folder, true)?;
    assert!(!folder.exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn explorer_rejects_redirected_parent() -> Result<()> {
    let (_dir, root, mut state) = project()?;
    let other = root.with_file_name("other");
    fs::create_dir(&other)?;
    fs::write(other.join("keep"), "original")?;
    let linked = root.join("linked");
    std::os::unix::fs::symlink(&other, &linked)?;
    assert!(state.create_explorer_entry(&linked, "new", true).is_err());
    assert!(state.delete_explorer_entry(&linked.join("keep"), false).is_err());
    assert_eq!(fs::read_to_string(other.join("keep"))?, "original");
    assert!(!other.join("new").exists());
    Ok(())
}

#[test]
fn explorer_delete_respects_workspace_file_and_editor_writers() -> Result<()> {
    let (_dir, root, mut state) = project()?;
    let folder = state.create_explorer_entry(&root, "nested", true)?;
    let path = state.create_explorer_entry(&folder, "work.code-workspace", false)?;
    state.workspace_file = Some(path.clone());
    assert!(state.delete_explorer_entry(&path, false).is_err());
    assert!(state.delete_explorer_entry(&folder, true).is_err());
    state.workspace_file = None;
    let writer = EditorWrite::try_begin(&path)?;
    assert!(state.delete_explorer_entry(&path, false).is_err());
    assert!(path.is_file());
    drop(writer);
    state.delete_explorer_entry(&folder, true)?;
    assert!(!folder.exists());
    Ok(())
}
