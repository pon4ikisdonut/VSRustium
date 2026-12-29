use super::*;
use egui::Key::{Enter, Escape, Home, E, F2};

#[test]
fn explorer_rename_f2_preserves_symbol_rename_dirty_buffer_unicode_stem_and_undo(
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    let old = root.join("🦀.версия.txt");
    let new = root.join("改名.txt");
    fs::write(&old, "disk")?;
    app.state.file_tree.as_mut().unwrap().refresh_dir(&root)?;
    let tab = app.state.open_file(&old).unwrap();
    let selection = vsr_editor::Cursor::selection(5, 1);
    let doc = app.state.active_doc_mut().unwrap();
    doc.insert_text("draft ");
    doc.cursors = vec![selection];
    batch(&mut app, &ctx, vec![key(F2)]);
    assert!(app.state.rename_picker.is_some());
    assert_eq!(app.state.overlay, Overlay::None);
    batch(&mut app, &ctx, vec![key(Escape), key(E), key(F2)]);
    assert_eq!(app.state.overlay, Overlay::RenameEntry { path: old.clone() });
    assert!(app.state.rename_picker.is_none());
    batch(&mut app, &ctx, vec![Event::Text("cancel".into())]);
    assert_eq!(app.state.overlay_query, "cancel.txt");
    batch(&mut app, &ctx, vec![]);
    batch(&mut app, &ctx, vec![Event::Text("led".into())]);
    assert_eq!(app.state.overlay_query, "cancelled.txt");
    batch(&mut app, &ctx, vec![key(Escape)]);
    assert!(explorer_focused(&app.state, &ctx));
    assert_eq!(selected(&app, &ctx), Some(old.clone()));
    assert!(!root.join("cancel.txt").exists());
    assert!(!root.join("cancelled.txt").exists());
    batch(&mut app, &ctx, vec![key(F2), Event::Text("改名".into()), key(Enter)]);
    assert_eq!(app.state.overlay, Overlay::None);
    assert!(explorer_focused(&app.state, &ctx));
    assert_eq!(selected(&app, &ctx), Some(new.clone()));
    assert!(!old.exists());
    assert_eq!(fs::read_to_string(&new)?, "disk");
    assert_eq!(app.state.active_tab, Some(tab));
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.path, Some(new));
    assert_eq!(doc.primary_cursor(), selection);
    assert_eq!(doc.buffer.text(), "draft disk");
    assert!(doc.is_dirty() && doc.undo());
    assert_eq!(doc.buffer.text(), "disk");
    Ok(())
}

#[test]
fn explorer_rename_palette_cancel_restores_the_original_row() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    let path = root.join("z.txt");
    batch(
        &mut app,
        &ctx,
        vec![
            key(E),
            key(Key::End),
            key(Key::F1),
            Event::Text("Rename File or Folder".into()),
            key(Enter),
        ],
    );
    assert_eq!(app.state.overlay, Overlay::RenameEntry { path: path.clone() });
    batch(&mut app, &ctx, vec![]);
    batch(&mut app, &ctx, vec![Event::Text("scratch".into())]);
    assert_eq!(app.state.overlay_query, "scratch.txt");
    batch(&mut app, &ctx, vec![key(Escape), key(Enter)]);
    assert_eq!(app.state.active_doc().unwrap().path, Some(path));
    assert!(!root.join("scratch.txt").exists());
    Ok(())
}

#[test]
fn explorer_rename_selects_entire_dotfile_and_dotted_directory() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    let ignore = root.join(".gitignore");
    let folder = root.join("a.b");
    fs::create_dir(&folder)?;
    fs::write(folder.join("child.txt"), "child")?;
    fs::write(&ignore, "ignored")?;
    app.state.file_tree.as_mut().unwrap().refresh_dir(&root)?;
    app.state.open_file(&ignore).unwrap();
    batch(&mut app, &ctx, vec![key(E), key(F2), Event::Text("all".into())]);
    assert_eq!(app.state.overlay_query, "all");
    batch(&mut app, &ctx, vec![key(Escape), key(Home), key(F2)]);
    assert_eq!(app.state.overlay, Overlay::RenameEntry { path: folder.clone() });
    batch(&mut app, &ctx, vec![Event::Text("moved".into()), key(Enter)]);
    assert_eq!(fs::read_to_string(root.join("moved/child.txt"))?, "child");
    assert_eq!(fs::read_to_string(ignore)?, "ignored");
    assert!(!folder.exists());
    assert_eq!(selected(&app, &ctx), Some(root.join("moved")));
    Ok(())
}

#[test]
fn explorer_rename_root_only_changes_its_workspace_label() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, first) = project(dir.path())?;
    let second = first.with_file_name("second");
    fs::create_dir(&second)?;
    fs::write(second.join("kept.txt"), "kept")?;
    app.state.folders = vec![(first, "First".into()), (second.clone(), "Second.Root".into())];
    let mut tree = FileTree::from_folders(&app.state.folders, &[])?;
    tree.collapse(&second);
    app.state.file_tree = Some(tree);
    batch(&mut app, &ctx, vec![key(E), key(Key::End), key(F2)]);
    assert_eq!(app.state.overlay, Overlay::RenameWorkspaceFolder { path: second.clone() });
    assert_eq!(app.state.overlay_query, "Second.Root");
    batch(&mut app, &ctx, vec![Event::Text("Два".into()), key(Enter)]);
    assert_eq!(app.state.folders[1], (second.clone(), "Два".into()));
    assert_eq!(fs::read_to_string(second.join("kept.txt"))?, "kept");
    assert!(!second.with_file_name("Два").exists());
    assert_eq!(selected(&app, &ctx), Some(second));
    Ok(())
}

#[test]
fn explorer_rename_refuses_stale_selection_and_respects_user_bindings() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut app, ctx, root) = project(dir.path())?;
    let neighbor = root.join("zz.txt");
    assert!(vsr_core::find_command("renameFile").is_some());
    batch(&mut app, &ctx, vec![key(E), key(Key::End)]);
    fs::write(&neighbor, "neighbor")?;
    app.state.file_tree = Some(FileTree::new(&root, &["z.txt".into()])?);
    batch(&mut app, &ctx, vec![key(F2)]);
    assert_eq!(app.state.overlay, Overlay::None);
    batch(&mut app, &ctx, vec![key(Key::End), key(F2)]);
    assert_eq!(app.state.overlay, Overlay::RenameEntry { path: neighbor.clone() });
    app.state.file_tree = Some(FileTree::new(&root, &["zz.txt".into()])?);
    batch(&mut app, &ctx, vec![Event::Text("wrong".into()), key(Enter)]);
    assert_eq!(app.state.overlay, Overlay::None);
    assert!(explorer_focused(&app.state, &ctx));
    assert_eq!(selected(&app, &ctx), None);
    assert_eq!(fs::read_to_string(neighbor)?, "neighbor");
    assert_eq!(fs::read_to_string(root.join("z.txt"))?, "z.txt");
    assert!(!root.join("wrong.txt").exists());
    app.state.keybindings.extend_from_jsonc(r#"[{"key":"f2","command":"-renameFile"}]"#)?;
    batch(&mut app, &ctx, vec![key(Key::End), key(F2)]);
    assert_eq!(selected(&app, &ctx), Some(root.join("z.txt")));
    assert_eq!(app.state.overlay, Overlay::None);
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"f2","command":"workbench.action.togglePanel","when":"filesExplorerFocus"}]"#,
    )?;
    batch(&mut app, &ctx, vec![key(F2)]);
    assert!(app.state.panel_visible);
    assert_eq!(app.state.overlay, Overlay::None);
    Ok(())
}
