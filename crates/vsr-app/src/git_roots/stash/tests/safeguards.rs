use super::*;

#[test]
fn apply_refuses_an_implicit_rename_to_an_unreviewed_path() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, root, _) = setup(tmp.path())?;
    let path = root.join("note.txt");
    fs::write(&path, "edit\n")?;
    git(&root, &["stash", "push", "-m", "prior location"]);
    git(&root, &["mv", "--", "note.txt", "moved.txt"]);
    git(&root, &["commit", "-m", "file moved"]);
    command(&mut app, &ctx, "git.stashApply");
    preview(&mut app, &ctx, Intent::Apply(0));
    wait(&mut app);
    let message = notice(&app, true);
    assert!(message.contains("moved"), "{message}");
    assert_eq!(fs::read_to_string(root.join("moved.txt"))?, "base\n");
    assert!(!path.exists());
    assert_eq!(git(&root, &["stash", "list"]).lines().count(), 1);
    Ok(())
}

#[test]
fn explicit_paths_save_unstaged_removals_and_staged_new_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, root, _) = setup(tmp.path())?;
    git(&root, &["mv", "--", "note.txt", "moved.txt"]);
    git(&root, &["restore", "--staged", "--", "note.txt"]);
    command(&mut app, &ctx, "git.stash");
    let intent = app.git.current.stash.save_intent();
    prepare(&mut app, &ctx, intent);
    let files = &app.git.current.stash.review.as_ref().unwrap().files;
    assert_eq!(files.len(), 2);
    assert!(!files["note.txt"].staged);
    assert!(files["moved.txt"].staged);
    confirm(&mut app, &ctx);
    wait(&mut app);
    notice(&app, false);
    assert_eq!(fs::read_to_string(root.join("note.txt"))?, "base\n");
    assert!(!root.join("moved.txt").exists());
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
    Ok(())
}

#[test]
fn moving_reflog_and_new_head_invalidate_the_selected_stash() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, root, _) = setup(tmp.path())?;
    let path = root.join("note.txt");
    fs::write(&path, "selected\n")?;
    git(&root, &["stash", "push", "-m", "same name"]);
    command(&mut app, &ctx, "git.stashApply");
    prepare(&mut app, &ctx, Intent::Apply(0));
    fs::write(&path, "newer\n")?;
    git(&root, &["stash", "push", "-m", "same name"]);
    let entries = git(&root, &["stash", "list", "--format=%H"]);
    confirm(&mut app, &ctx);
    wait(&mut app);
    assert!(notice(&app, true).contains("stash changed"));
    assert_eq!(fs::read_to_string(&path)?, "base\n");
    command(&mut app, &ctx, "git.stashApply");
    prepare(&mut app, &ctx, Intent::Apply(1));
    git(&root, &["commit", "--allow-empty", "-m", "changed HEAD"]);
    confirm(&mut app, &ctx);
    wait(&mut app);
    assert!(notice(&app, true).contains("stash changed"));
    assert_eq!(fs::read_to_string(&path)?, "base\n");
    assert_eq!(git(&root, &["stash", "list", "--format=%H"]), entries);
    Ok(())
}

#[test]
fn reservation_does_not_outlive_selection_or_workspace_session() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, b) = setup(tmp.path())?;
    fs::write(a.join("note.txt"), "draft\n")?;
    command(&mut app, &ctx, "git.stash");
    let intent = app.git.current.stash.save_intent();
    prepare(&mut app, &ctx, intent.clone());
    confirm(&mut app, &ctx);
    // Even an already queued reservation must not become a write after switching.
    assert!(app.git.select(&b));
    assert!(app.git.select(&a));
    assert!(app.git.current.stash.pending.is_none());
    command(&mut app, &ctx, "git.stash");
    prepare(&mut app, &ctx, intent);
    confirm(&mut app, &ctx);
    app.reset_git_workspace();
    wait(&mut app);
    assert!(app.git.current.stash.review.is_none());
    assert!(app.git.current.stash.pending.is_none());
    assert_eq!(fs::read_to_string(a.join("note.txt"))?, "draft\n");
    assert!(git(&a, &["stash", "list"]).is_empty());
    assert!(git(&b, &["stash", "list"]).is_empty());
    Ok(())
}

#[test]
fn reservation_rechecks_drafts_and_rejects_another_writer() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, root, _) = setup(tmp.path())?;
    let path = root.join("note.txt");
    fs::write(&path, "draft\n")?;
    app.open_file(&path).unwrap();
    command(&mut app, &ctx, "git.stash");
    let intent = app.git.current.stash.save_intent();
    prepare(&mut app, &ctx, intent.clone());
    let active = app.git.current.mutation.clone().try_lock_owned().unwrap();
    confirm(&mut app, &ctx);
    assert!(notice(&app, true).contains("Git operation"));
    drop(active);

    prepare(&mut app, &ctx, intent.clone());
    let lock = vsr_workspace::FileLockGuard::try_lock_exclusive(
        &vsr_workspace::coordination_lock_path(&path),
    )?;
    confirm(&mut app, &ctx);
    wait(&mut app);
    assert!(notice(&app, true).contains("Another write"));
    drop(lock);

    prepare(&mut app, &ctx, intent);
    confirm(&mut app, &ctx);
    app.active_doc_mut().unwrap().insert_text("unsaved ");
    wait(&mut app);
    assert!(notice(&app, true).contains("unsaved"));
    assert_eq!(app.active_doc().unwrap().buffer.text(), "unsaved draft\n");
    assert_eq!(fs::read_to_string(path)?, "draft\n");
    assert!(git(&root, &["stash", "list"]).is_empty());
    Ok(())
}

#[test]
fn another_git_process_keeps_its_index_lock() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, root, _) = setup(tmp.path())?;
    let path = root.join("note.txt");
    let lock = root.join(".git/index.lock");
    fs::write(&path, "draft\n")?;
    command(&mut app, &ctx, "git.stash");
    let intent = app.git.current.stash.save_intent();
    prepare(&mut app, &ctx, intent);
    fs::write(&lock, "owned by a different process")?;
    confirm(&mut app, &ctx);
    wait(&mut app);
    let message = notice(&app, true);
    assert!(message.contains("index.lock"), "{message}");
    assert_eq!(fs::read_to_string(lock)?, "owned by a different process");
    assert_eq!(fs::read_to_string(path)?, "draft\n");
    assert!(git(&root, &["stash", "list"]).is_empty());
    Ok(())
}

#[test]
fn explicit_untracked_stash_refuses_collisions_and_retains_its_entry() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, root, _) = setup(tmp.path())?;
    let path = root.join("scratch.txt");
    fs::write(&path, "untracked")?;
    command(&mut app, &ctx, "git.stash");
    let intent = app.git.current.stash.save_intent();
    preview(&mut app, &ctx, intent);
    wait(&mut app);
    assert!(notice(&app, true).contains("No changes"));
    git(&root, &["stash", "push", "-u", "-m", "scratch"]);
    command(&mut app, &ctx, "git.stashApply");
    prepare(&mut app, &ctx, Intent::Apply(0));
    assert!(app.git.current.stash.review.as_ref().unwrap().files["scratch.txt"].untracked);
    fs::write(&path, "new owner")?;
    confirm(&mut app, &ctx);
    wait(&mut app);
    assert!(notice(&app, true).contains("collide"));
    assert_eq!(fs::read_to_string(path)?, "new owner");
    assert_eq!(git(&root, &["stash", "list"]).lines().count(), 1);
    Ok(())
}

#[test]
fn unsupported_intent_to_add_bad_message_and_staged_deletion_are_explicit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, root, _) = setup(tmp.path())?;
    let path = root.join("new file");
    fs::write(&path, "work")?;
    git(&root, &["add", "-N", "--", "new file"]);
    command(&mut app, &ctx, "git.stash");
    for (message, reason) in [("first\nsecond", "one-line"), ("ok", "intent-to-add")] {
        app.git.current.stash.message = message.into();
        let intent = app.git.current.stash.save_intent();
        preview(&mut app, &ctx, intent);
        wait(&mut app);
        assert!(notice(&app, true).contains(reason));
    }
    git(&root, &["add", "--", "new file"]);
    git(&root, &["rm", "--cached", "note.txt"]);
    let intent = app.git.current.stash.save_intent();
    preview(&mut app, &ctx, intent);
    wait(&mut app);
    assert!(notice(&app, true).contains("staged deletion"));
    assert_eq!(fs::read_to_string(path)?, "work");
    assert_eq!(fs::read_to_string(root.join("note.txt"))?, "base\n");
    assert!(git(&root, &["stash", "list"]).is_empty());
    Ok(())
}
