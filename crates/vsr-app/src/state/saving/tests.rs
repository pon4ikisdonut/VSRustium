use super::*;
use std::fs;
use std::sync::mpsc;
use std::time::Duration;
use vsr_core::AppPaths;
use vsr_workspace::FileSnapshot;

fn profile(base: &Path) -> AppPaths {
    AppPaths::from_root_dirs(base.join("config"), base.join("data"), base.join("cache"))
}

fn window(paths: AppPaths) -> anyhow::Result<VsrAppState> {
    VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)
}

#[test]
fn save_as_uses_profile_rules_outside_the_destination_workspace() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let root = base.join("project");
    fs::create_dir_all(root.join(".vscode"))?;
    fs::write(
        root.join(".vscode/settings.json"),
        r#"{"editor.formatOnSave":false,"files.insertFinalNewline":true}"#,
    )?;
    let paths = profile(&base);
    paths.ensure_dirs()?;
    fs::write(paths.settings_path(), r#"{"editor.formatOnSave":true}"#)?;
    let mut state = window(paths)?;
    state.open_folder(&root);
    let original = root.join("input.txt");
    let outside = base.join("copy.txt");
    let inside = root.join("copy.txt");
    let contents = "\u{feff}строка   \r\ntext  ";
    fs::write(&original, contents)?;
    let id = state.open_file(&original).unwrap();
    assert!(state.save_tab_as(id, outside.clone()));
    assert_eq!(fs::read_to_string(&outside)?, "\u{feff}строка\r\ntext");
    assert_eq!(fs::read_to_string(&original)?, contents);

    fs::write(state.paths.settings_path(), "{}")?;
    state.reload_workspace_settings();
    assert!(state.active_doc_mut().unwrap().undo());
    assert!(state.save_tab(id));
    assert_eq!(fs::read_to_string(&outside)?, contents);
    assert!(state.save_tab_as(id, inside.clone()));
    assert_eq!(fs::read_to_string(inside)?, format!("{contents}\r\n"));
    Ok(())
}

#[test]
fn failed_save_as_never_edits_the_original_buffer() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let original = base.join("a/note.md");
    let dest = base.join("b/existing-directory");
    fs::create_dir(base.join("a"))?;
    fs::create_dir_all(base.join("b/.vscode"))?;
    fs::create_dir(&dest)?;
    let contents = "\u{feff}текст  \r\nsecond   ";
    fs::write(&original, contents)?;
    fs::write(
        base.join("b/.vscode/settings.json"),
        r#"{"files.trimTrailingWhitespace":true,"files.insertFinalNewline":true}"#,
    )?;
    let workspace = base.join("folders.code-workspace");
    fs::write(&workspace, r#"{"folders":[{"path":"a"},{"path":"b"}]}"#)?;
    let mut state = window(profile(&base))?;
    state.open_workspace(&workspace);
    assert_eq!(state.resource_options(&dest).save_rules(), (true, true));
    let id = state.open_file(&original).unwrap();
    let doc = state.active_doc_mut().unwrap();
    doc.cursors = vec![vsr_editor::Cursor::collapsed(doc.buffer.len_chars())];
    let before = doc.clone();
    let snapshots = state.file_snapshots.clone();
    assert!(!state.save_tab_as(id, dest.clone()));
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.path, before.path);
    assert_eq!(doc.cursors, before.cursors);
    assert_eq!(doc.version, before.version);
    assert_eq!(doc.to_save_bytes(), contents.as_bytes());
    assert!(!doc.has_journal() && !doc.is_dirty() && !doc.undo());
    assert_eq!(snapshots, state.file_snapshots);
    assert!(dest.is_dir());
    let copy = base.join("b/saved.md");
    assert!(state.save_tab_as(id, copy.clone()));
    let expected = "\u{feff}текст\r\nsecond\r\n";
    assert_eq!(fs::read(&copy)?, expected.as_bytes());
    assert_eq!(fs::read(&original)?, contents.as_bytes());
    assert_eq!(state.file_snapshots.get(&copy), Some(&FileSnapshot::capture(&copy)?));
    assert!(!state.file_snapshots.contains_key(&original));
    let doc = state.active_doc_mut().unwrap();
    assert!(!doc.is_dirty() && doc.has_journal());
    assert_eq!(doc.to_save_bytes(), expected.as_bytes());
    assert!(doc.undo());
    assert_eq!(doc.to_save_bytes(), contents.as_bytes());
    assert!(doc.is_dirty());
    Ok(())
}

#[test]
fn save_as_cannot_take_over_a_second_editor_or_its_history() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let first = root.join("a.txt");
    let other = root.join("b.txt");
    fs::write(&first, "a")?;
    fs::write(&other, "b")?;
    let mut state = window(profile(&root))?;
    let id = state.open_file(&first).unwrap();
    let second = state.open_file(&other).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft ");
    let snapshots = state.file_snapshots.clone();
    assert!(!state.save_tab_as(id, dir.path().join("./b.txt")));
    #[cfg(windows)]
    assert!(!state.save_tab_as(id, dir.path().join("B.TXT")));
    #[cfg(unix)]
    {
        let alias = root.join("alias.txt");
        std::os::unix::fs::symlink(&other, &alias)?;
        assert!(!state.save_tab_as(id, alias.clone()));
        assert!(alias.is_symlink());
    }
    assert_eq!(fs::read_to_string(&other)?, "b");
    assert!(!state.paths.data_dir.join("history-v1").exists());
    assert_eq!(state.file_snapshots, snapshots);
    assert_eq!(state.tabs.len(), 2);
    assert_eq!(state.active_tab, Some(second));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft b");
    assert_eq!(state.open_file(&first), Some(id));
    assert!(state.save_tab(second));
    assert_eq!(fs::read_to_string(&other)?, "draft b");
    assert_eq!(fs::read_to_string(&first)?, "a");
    Ok(())
}

#[test]
fn save_as_same_path_checks_the_last_reviewed_revision() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join("note.txt");
    fs::write(&path, "initial")?;
    let mut state = window(profile(&root))?;
    let id = state.open_file(&path).unwrap();
    state.active_doc_mut().unwrap().insert_text("edited ");
    fs::write(&path, "first external")?;
    assert!(!state.save_tab_as(id, dir.path().join("note.txt")));
    fs::write(&path, "later external")?;
    assert!(state.overwrite_conflict_anyway(&path));
    assert!(!state.save_tab(id));
    assert!(state.active_doc().unwrap().is_dirty());
    assert_eq!(fs::read_to_string(&path)?, "later external");
    assert!(state.overwrite_conflict_anyway(&path));
    assert!(state.save_tab(id));
    assert_eq!(fs::read_to_string(&path)?, "edited initial");
    Ok(())
}

#[test]
fn concurrent_profile_saves_keep_the_losing_draft_dirty() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join("shared.txt");
    fs::write(&path, "base")?;
    let personal = profile(&root);
    personal.ensure_dirs()?;
    let team = personal.create_profile("Команда")?;
    let (first_tx, first_rx) = mpsc::channel();
    let (second_tx, second_rx) = mpsc::channel();
    let windows = [(personal, "A", first_tx, second_rx), (team, "B", second_tx, first_rx)];
    let workers = windows.map(|(paths, label, ready, other)| {
        let path = path.clone();
        std::thread::spawn(move || {
            let mut state = window(paths).unwrap();
            let id = state.open_file(&path).unwrap();
            state.active_doc_mut().unwrap().insert_text(label);
            ready.send(()).unwrap();
            other.recv_timeout(Duration::from_secs(30)).unwrap();
            let saved = state.save_tab_inner(id, false);
            let doc = state.active_doc().unwrap();
            assert_eq!(doc.is_dirty(), !saved);
            assert_eq!(doc.buffer.text(), format!("{label}base"));
            if !saved {
                // Even if the first attempt hit the live lock, a retry must
                // compare with the old baseline and refuse the newer bytes.
                assert!(!state.save_tab(id));
            }
            (saved, label)
        })
    });
    let results = workers.map(|h| h.join().unwrap());
    assert_ne!(results[0].0, results[1].0);
    let (_, winner) = results.into_iter().find(|r| r.0).unwrap();
    assert_eq!(fs::read_to_string(&path)?, format!("{winner}base"));
    Ok(())
}

#[test]
fn busy_destination_does_not_wait_or_record_history() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join("shared.txt");
    fs::write(&path, "base")?;
    let mut state = window(profile(&root))?;
    let id = state.open_file(&path).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft ");
    let writer = EditorWrite::try_begin(&path)?;
    assert!(!state.save_tab(id));
    assert!(state.active_doc().unwrap().is_dirty());
    assert!(!state.paths.data_dir.join("history-v1").exists());
    let snapshot = writer.commit(b"external")?;
    assert_eq!(snapshot, FileSnapshot::capture(&path)?);
    assert!(!state.save_tab(id));
    assert!(matches!(state.conflict_state(&path), Some(ConflictState::Modified(_))));
    assert_eq!(fs::read_to_string(&path)?, "external");
    Ok(())
}
