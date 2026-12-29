use super::super::{diff, id, Handle, Phase};
use super::source::{self, Choice};
use super::timeline;
use crate::actions::execute_command;
use crate::git_roots::stash::tests::{git, repository, setup};
use crate::state::{Overlay, VsrAppState};
use anyhow::Result;
use egui::{Context, Event, Key, Modifiers, RawInput, Rect};
use std::fs;
use std::time::{Duration, Instant};
use vsr_editor::{EncodingInfo, TextBuffer};

fn key(key: Key) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
}

fn frame(state: &mut VsrAppState, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(460., 360.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| crate::ui::overlays::show(state, ctx))
}

fn wait(state: &mut VsrAppState, ctx: &Context) -> Handle {
    let handle = ctx.data(|d| d.get_temp::<Handle>(id())).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        frame(state, ctx, vec![]);
        if !matches!(handle.lock().unwrap().phase, Phase::Loading(_)) {
            frame(state, ctx, vec![]);
            return handle;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn timeline_rows(state: &VsrAppState) -> Result<Vec<timeline::Entry>> {
    let doc = state.active_doc().unwrap();
    state
        .runtime
        .block_on(timeline::load(state, doc.path.as_ref().unwrap()))
        .map_err(anyhow::Error::msg)
}

#[test]
fn timeline_compare_follows_rename_in_file_repository_and_preserves_draft() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, a, b) = setup(tmp.path())?;
    fs::write(b.join("note.txt"), "API version\n")?;
    git(&b, &["commit", "-am", "version in API"]);
    let original = git(&b, &["rev-parse", "HEAD"]);
    let name = "日 note [1].txt";
    let path = b.join(name);
    git(&b, &["mv", "note.txt", name]);
    git(&b, &["commit", "-m", "rename"]);
    fs::write(&path, "disk\n")?;
    // Both names now exist. A fallback to the current name or the currently
    // selected repository would be a different comparison.
    fs::write(b.join("note.txt"), "unrelated\n")?;
    git(&b, &["add", "-A"]);
    git(&b, &["commit", "-m", "new\u{1f} subject\u{1e}"]);
    let index = git(&b, &["ls-files", "--stage"]);
    let head = git(&b, &["rev-parse", "HEAD"]);
    state.refresh_git(Some(&b));
    crate::git_roots::stash::tests::wait(&mut state);
    let tab = state.open_file(&path).unwrap();
    let rows = timeline_rows(&state)?;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].oid(), head);
    assert!(!rows[0].subject.chars().any(char::is_control));
    assert_eq!(rows[1].path(), name);
    assert_eq!(rows[2].oid(), original);
    assert_eq!(rows[2].path(), "note.txt");
    state.active_doc_mut().unwrap().insert_text("draft ");
    let cursors = state.active_doc().unwrap().cursors.clone();
    super::super::open_commit(&mut state, &ctx, &rows[2]);
    assert_eq!(state.overlay, Overlay::CompareSaved { tab_id: tab });
    let handle = wait(&mut state, &ctx);
    {
        let view = handle.lock().unwrap();
        assert!(view.timeline());
        let Phase::Ready { diff, .. } = &view.phase else {
            if let Phase::Error(e) = &view.phase {
                panic!("{e}");
            }
            panic!("expected comparison");
        };
        assert_eq!(diff.rows(0).row(0).2, "API version\n");
        assert_eq!(diff.rows(0).row(1).2, "draft disk\n");
        assert_eq!(view.branch.as_ref().unwrap().selected.as_ref().unwrap().oid, original);
    }
    frame(&mut state, &ctx, vec![key(Key::Escape)]);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.git.current.root.as_ref(), Some(&a));
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.cursors, cursors);
    assert!(doc.is_dirty() && doc.undo());
    assert_eq!(doc.to_save_bytes(), b"disk\n");
    assert_eq!(fs::read(path)?, b"disk\n");
    assert_eq!(git(&b, &["ls-files", "--stage"]), index);
    assert_eq!(git(&b, &["rev-parse", "HEAD"]), head);
    Ok(())
}

#[test]
fn timeline_compare_rejects_changed_document_repository_and_head() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, a, b) = setup(tmp.path())?;
    let path = a.join("note.txt");
    state.open_file(&path).unwrap();
    let rows = timeline_rows(&state)?;
    state.open_file(&b.join("note.txt")).unwrap();
    super::super::open_commit(&mut state, &ctx, &rows[0]);
    assert_eq!(state.overlay, Overlay::None);
    state.open_file(&path).unwrap();
    let rows = timeline_rows(&state)?;
    super::super::open_commit(&mut state, &ctx, &rows[0]);
    state.active_doc_mut().unwrap().insert_text("draft ");
    let stale = wait(&mut state, &ctx);
    assert!(matches!(stale.lock().unwrap().phase, Phase::Error(_)));
    frame(&mut state, &ctx, vec![key(Key::Escape)]);
    // No status refresh yet. The worker must notice the new HEAD itself.
    git(&a, &["commit", "--allow-empty", "-m", "move head"]);
    super::super::open_commit(&mut state, &ctx, &rows[0]);
    let stale = wait(&mut state, &ctx);
    assert!(matches!(&stale.lock().unwrap().phase, Phase::Error(e) if e.contains("HEAD changed")));
    assert_eq!(state.active_doc().unwrap().to_save_bytes(), b"draft base\n");
    assert_eq!(fs::read(path)?, b"base\n");
    Ok(())
}

#[test]
#[cfg(unix)]
fn timeline_compare_rejects_an_editor_path_replaced_by_a_link() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, a, b) = setup(tmp.path())?;
    let path = a.join("note.txt");
    state.open_file(&path).unwrap();
    let rows = timeline_rows(&state)?;
    fs::rename(&path, a.join("previous.txt"))?;
    std::os::unix::fs::symlink(b.join("note.txt"), &path)?;
    super::super::open_commit(&mut state, &ctx, &rows[0]);
    let stale = wait(&mut state, &ctx);
    assert!(
        matches!(&stale.lock().unwrap().phase, Phase::Error(e) if e.contains("regular local file"))
    );
    assert_eq!(fs::read(b.join("note.txt"))?, b"base\n");
    Ok(())
}

#[test]
fn branch_compare_uses_selected_repository_literal_path_and_unsaved_text() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, a, b) = setup(tmp.path())?;
    let name = "dir 日/- note [1].txt";
    let path = b.join(name);
    fs::create_dir(path.parent().unwrap())?;
    fs::write(&path, "\u{feff}old 日\r\nsame\r\nend\r\n")?;
    git(&b, &["--literal-pathspecs", "add", "--", name]);
    git(&b, &["commit", "-m", "snapshot"]);
    git(&b, &["branch", "topic/бета"]);
    let oid = git(&b, &["rev-parse", "HEAD"]);
    let disk = "disk\r\nsame\r\nchanged\r\n";
    fs::write(&path, disk)?;
    git(&b, &["commit", "-am", "current"]);
    git(&b, &["branch", "topic/alpha"]);
    let index = git(&b, &["ls-files", "--stage"]);
    let head = git(&b, &["rev-parse", "HEAD"]);
    let tab = state.open_file(&path).unwrap();
    assert_eq!(state.git.current.root.as_ref(), Some(&a));
    execute_command(&mut state, &ctx, "git.compareWithBranch");
    assert_eq!(state.overlay, Overlay::None);
    assert!(state.git.select(&b));
    state.active_doc_mut().unwrap().insert_text("draft ");
    let cursors = state.active_doc().unwrap().cursors.clone();
    crate::actions::open_overlay(&mut state, Overlay::CommandPalette);
    frame(&mut state, &ctx, vec![]);
    frame(&mut state, &ctx, vec![Event::Text("Compare Active File with Branch".into())]);
    frame(&mut state, &ctx, vec![key(Key::Enter)]);
    assert_eq!(state.overlay, Overlay::CompareSaved { tab_id: tab });
    let handle = wait(&mut state, &ctx);
    assert!(matches!(handle.lock().unwrap().phase, Phase::Choosing(_)));
    frame(&mut state, &ctx, vec![Event::Text("topic/".into())]);
    frame(&mut state, &ctx, vec![key(Key::ArrowDown)]);
    let output = frame(&mut state, &ctx, vec![]);
    let label = format!("{}  topic/бета", &oid[..12]);
    assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
        if t.galley.text() == label && s.clip_rect.contains(t.visual_bounding_rect().center()))));
    frame(&mut state, &ctx, vec![key(Key::Enter)]);
    wait(&mut state, &ctx);
    {
        let view = handle.lock().unwrap();
        let Phase::Ready { diff, .. } = &view.phase else {
            if let Phase::Error(e) = &view.phase {
                panic!("{e}")
            }
            panic!("expected comparison")
        };
        assert_eq!(diff.disk.encoding, EncodingInfo::Utf8Bom);
        assert_eq!(diff.changes.len(), 2);
        assert_eq!(diff.rows(0).row(0).2, "old 日\r\n");
        assert_eq!(diff.rows(0).row(1).2, "draft disk\r\n");
        assert_eq!(view.branch.as_ref().unwrap().selected.as_ref().unwrap().oid, oid);
    }
    frame(&mut state, &ctx, vec![key(Key::F7)]);
    assert!(matches!(handle.lock().unwrap().phase, Phase::Ready { selected: 1, .. }));
    frame(&mut state, &ctx, vec![key(Key::Escape)]);
    assert_eq!(state.overlay, Overlay::None);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.cursors, cursors);
    assert!(doc.is_dirty() && doc.undo());
    assert_eq!(doc.to_save_bytes(), disk.as_bytes());
    assert_eq!(fs::read_to_string(path)?, disk);
    assert_eq!(git(&b, &["ls-files", "--stage"]), index);
    assert_eq!(git(&b, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&b, &["branch", "--show-current"]), "main");
    Ok(())
}

#[test]
fn branch_compare_accepts_filter_text_in_the_inventory_reply_frame() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, a, _) = setup(tmp.path())?;
    git(&a, &["branch", "topic/бета"]);
    let path = a.join("note.txt");
    state.open_file(&path).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft ");
    execute_command(&mut state, &ctx, "git.compareWithBranch");
    let handle = ctx.data(|d| d.get_temp::<Handle>(id())).unwrap();
    // Keep the spinner visible until the modal has settled, then deliver
    // the real worker response and keyboard input together, without sleeps.
    let (tx, rx) = tokio::sync::oneshot::channel();
    let phase = std::mem::replace(&mut handle.lock().unwrap().phase, Phase::Loading(rx));
    let Phase::Loading(worker) = phase else { panic!("expected inventory request") };
    frame(&mut state, &ctx, vec![]);
    frame(&mut state, &ctx, vec![]);
    assert!(tx.send(state.runtime.block_on(worker)?).is_ok());
    frame(&mut state, &ctx, vec![Event::Text("бета".into())]);
    {
        let view = handle.lock().unwrap();
        let Phase::Choosing(picker) = &view.phase else { panic!("expected branch list") };
        assert_eq!(picker.query, "бета");
    }
    frame(&mut state, &ctx, vec![key(Key::Enter)]);
    wait(&mut state, &ctx);
    {
        let view = handle.lock().unwrap();
        assert!(matches!(view.phase, Phase::Ready { .. }));
        assert_eq!(view.branch.as_ref().unwrap().selected.as_ref().unwrap().name, "topic/бета");
    }
    frame(&mut state, &ctx, vec![key(Key::Escape)]);
    assert_eq!(state.active_doc().unwrap().to_save_bytes(), b"draft base\n");
    assert_eq!(fs::read(path)?, b"base\n");
    Ok(())
}

#[test]
fn branch_compare_refuses_stale_choice_repository_and_document() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, a, b) = setup(tmp.path())?;
    git(&a, &["branch", "before"]);
    let path = a.join("note.txt");
    fs::write(&path, "current\n")?;
    git(&a, &["commit", "-am", "current"]);
    state.open_file(&path).unwrap();
    execute_command(&mut state, &ctx, "git.compareWithBranch");
    let handle = wait(&mut state, &ctx);
    assert!(matches!(handle.lock().unwrap().phase, Phase::Choosing(_)));
    git(&a, &["branch", "-f", "before", "HEAD"]);
    frame(&mut state, &ctx, vec![key(Key::Enter)]);
    wait(&mut state, &ctx);
    assert!(
        matches!(&handle.lock().unwrap().phase, Phase::Error(e) if e.contains("branch changed"))
    );
    execute_command(&mut state, &ctx, "git.compareWithBranch");
    assert!(state.git.select(&b));
    let stale = wait(&mut state, &ctx);
    assert!(matches!(stale.lock().unwrap().phase, Phase::Error(_)));
    assert!(state.git.select(&a));
    execute_command(&mut state, &ctx, "git.compareWithBranch");
    state.active_doc_mut().unwrap().insert_text("draft ");
    let stale = wait(&mut state, &ctx);
    assert!(matches!(stale.lock().unwrap().phase, Phase::Error(_)));
    assert_eq!(fs::read_to_string(path)?, "current\n");
    Ok(())
}

#[tokio::test]
async fn branch_compare_rejects_missing_binary_invalid_and_oversized_blobs() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "blobs")?;
    fs::write(root.join("binary"), b"a\0b")?;
    fs::write(root.join("invalid"), [0xff])?;
    fs::write(root.join("large"), vec![b'x'; diff::MAX_BYTES + 1])?;
    git(&root, &["add", "--", "binary", "invalid", "large"]);
    git(&root, &["commit", "-m", "blobs"]);
    let list = source::list(&root).await?;
    assert_eq!(list.branches.len(), 1);
    for (name, reason) in [
        ("missing", "does not exist"),
        ("binary", "binary"),
        ("invalid", "UTF-8"),
        ("large", "1 MiB"),
    ] {
        let choice = Choice { tree: list.tree.clone(), branch: list.branches[0].clone() };
        let result =
            source::compare(choice, name.into(), TextBuffer::new(), EncodingInfo::Utf8).await;
        let Err(error) = result else { panic!("accepted {name}") };
        assert!(error.to_string().contains(reason), "{name}: {error:#}");
    }
    Ok(())
}
