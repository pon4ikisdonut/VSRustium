use super::*;
use crate::{
    actions::execute_command,
    git_roots::stash::tests::{git, repository, setup},
};
use anyhow::Result;
use egui::{vec2, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect};
use std::fs;
use std::time::{Duration, Instant};

fn wait(app: &mut VsrAppState, ready: impl Fn(&VsrAppState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        app.drain_async_messages();
        if ready(app) {
            return;
        }
        assert!(Instant::now() < deadline, "Git timed out: {:?}", app.status_toast);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn prepare(app: &mut VsrAppState, ctx: &Context, name: &str) {
    execute_command(app, ctx, "git.branch");
    assert_eq!(app.overlay, Overlay::CreateBranch);
    app.git.current.branch.name = name.into();
    review(app, ctx);
    wait(app, |s| !s.git.current.branch.checking);
    let draft = &app.git.current.branch;
    assert!(draft.review.is_some(), "{:?}", draft.error);
}

#[tokio::test]
async fn rejects_ambiguous_names_unborn_and_busy_worktrees() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "web")?;
    git(&root, &["tag", "stable"]);
    let head = git(&root, &["rev-parse", "HEAD"]);
    for name in [
        "",
        " ",
        " branch",
        "branch ",
        "a b",
        "-f",
        "--help",
        "@",
        "@{-1}",
        "HEAD",
        "refs/heads/path",
        "a..b",
        "b.lock",
        "demo\u{202e}",
        "main",
        "MAIN",
        "stable",
        &head[..9],
    ] {
        assert!(Plan::read(&root, name).await.is_err(), "{name:?}");
    }
    let marker = root.join(".git/MERGE_HEAD");
    fs::write(&marker, &head)?;
    assert!(Plan::read(&root, "topic").await.unwrap_err().to_string().contains("MERGE_HEAD"));
    assert_eq!(fs::read_to_string(marker)?, head);

    let empty = tmp.path().join("unborn");
    fs::create_dir(&empty)?;
    git(&empty, &["init", "-b", "main"]);
    assert!(Plan::read(&empty.canonicalize()?, "topic").await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_stale_branch_commit_or_repository_never_redirects_creation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "work")?;
    let old = Plan::read(&root, "topic").await?;
    git(&root, &["checkout", "-b", "same-head"]);
    assert!(old.create(|| true).await.is_err());
    let old = Plan::read(&root, "topic").await?;
    git(&root, &["commit", "--allow-empty", "-m", "advance"]);
    assert!(old.create(|| true).await.is_err());
    assert!(git(&root, &["branch", "--list", "topic"]).is_empty());

    git(&root, &["checkout", "--detach"]);
    let detached = Plan::read(&root, "topic").await?;
    assert_eq!(detached.source, None);
    assert!(detached.create(|| false).await.is_err());
    assert!(git(&root, &["branch", "--list", "topic"]).is_empty());
    detached.create(|| true).await?;
    assert_eq!(git(&root, &["branch", "--show-current"]), "topic");

    let old = Plan::read(&root, "other").await?;
    git(&root, &["branch", "other", "HEAD~1"]);
    assert!(old.create(|| true).await.is_err());
    assert_eq!(git(&root, &["rev-parse", "other"]), git(&root, &["rev-parse", "HEAD~1"]));
    assert_eq!(git(&root, &["branch", "--show-current"]), "topic");
    Ok(())
}

#[test]
fn switching_repositories_or_starting_another_operation_invalidates_review() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, b) = setup(tmp.path())?;
    prepare(&mut app, &ctx, "one");
    assert!(app.git.select(&b));
    confirm(&mut app, &ctx);
    assert!(app.git.current.branch.name.is_empty());
    assert!(app.git.select(&a));
    assert!(app.git.current.branch.review.is_none());
    assert_eq!(app.git.current.branch.name, "one");
    prepare(&mut app, &ctx, "one");
    let writer = app.git.current.mutation.clone().try_lock_owned().unwrap();
    confirm(&mut app, &ctx);
    assert_eq!(app.git.current.branch.error.as_deref(), Some(BUSY));
    drop(writer);
    prepare(&mut app, &ctx, "one");
    app.reset_git_workspace();
    confirm(&mut app, &ctx);
    crate::git_roots::stash::tests::wait(&mut app);
    assert_eq!(app.git.current.branch.name, "one");
    for root in [&a, &b] {
        assert!(git(root, &["branch", "--list", "one"]).is_empty());
    }
    Ok(())
}

fn frame(app: &mut VsrAppState, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(300., 310.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| crate::ui::overlays::show(app, ctx))
}

fn click(app: &mut VsrAppState, ctx: &Context, button: &str) {
    frame(app, ctx, vec![]);
    let output = frame(app, ctx, vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|s| {
            let egui::Shape::Text(t) = &s.shape else { return None };
            if t.galley.text() != button {
                return None;
            }
            let bounds = t.visual_bounding_rect();
            assert!(
                s.clip_rect.contains(bounds.center())
                    && bounds.left() >= 0.
                    && bounds.right() <= 300.
            );
            Some(bounds.center())
        })
        .unwrap_or_else(|| panic!("Missing {button}"));
    for pressed in [true, false] {
        frame(
            app,
            ctx,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
}

fn key(key: Key) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
}

pub(super) fn cached_branch(root: &std::path::Path) -> String {
    // Populate a cache directly. Neither the test nor the action requests
    // upload-pack, a credential helper, a fetch or an upstream write.
    git(root, &["init", "--bare", "../fixture.git"]);
    let oid = git(root, &["rev-parse", "HEAD"]);
    for remote in ["origin", "team"] {
        git(root, &["remote", "add", remote, "../fixture.git"]);
        git(root, &["update-ref", &format!("refs/remotes/{remote}/feature/бета"), &oid]);
    }
    git(root, &["symbolic-ref", "refs/remotes/team/HEAD", "refs/remotes/team/feature/бета"]);
    oid
}

#[test]
fn local_checkout_keeps_drafts_in_both_repositories_and_refreshes_clean_editors() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, b) = setup(tmp.path())?;
    git(&a, &["branch", "older"]);
    fs::write(a.join("note.txt"), "newer\n")?;
    git(&a, &["commit", "-am", "second version"]);
    app.refresh_git(Some(&a));
    crate::git_roots::stash::tests::wait(&mut app);
    let other = app.open_file(&b.join("note.txt")).unwrap();
    app.active_doc_mut().unwrap().insert_text("api ");
    app.open_file(&a.join("note.txt")).unwrap();
    app.git.select(&a);
    app.git.current.commit_message = "keep this".into();
    app.active_doc_mut().unwrap().insert_text("pending ");
    checkout(&mut app, &ctx, "older".into());
    assert!(app.status_toast.as_ref().is_some_and(|t| t.message.contains("unsaved")));
    assert_eq!(git(&a, &["branch", "--show-current"]), "main");
    assert_eq!(app.active_doc().unwrap().buffer.text(), "pending newer\n");
    app.active_doc_mut().unwrap().undo();
    checkout(&mut app, &ctx, "older".into());
    wait(&mut app, |s| s.active_doc().unwrap().buffer.text() == "base\n");
    crate::git_roots::stash::tests::wait(&mut app);
    assert_eq!(git(&a, &["branch", "--show-current"]), "older");
    assert_eq!(app.git.current.commit_message, "keep this");
    // An edit started while Git was running survives delivery.
    checkout(&mut app, &ctx, "main".into());
    app.active_doc_mut().unwrap().insert_text("while switching ");
    wait(&mut app, |s| s.conflict_state(&a.join("note.txt")).is_some());
    assert_eq!(app.active_doc().unwrap().buffer.text(), "while switching base\n");
    assert_eq!(fs::read_to_string(a.join("note.txt"))?, "newer\n");
    app.select_tab(other);
    assert_eq!(app.active_doc().unwrap().buffer.text(), "api base\n");
    assert_eq!(git(&b, &["branch", "--show-current"]), "main");
    Ok(())
}

#[test]
fn branch_labels_open_the_same_searchable_picker_in_the_selected_repository() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, b) = setup(tmp.path())?;
    app.active_view = crate::state::ActivityView::SourceControl;
    for (root, render) in [
        (&a, crate::ui::status_bar::show as fn(&mut VsrAppState, &mut egui::Ui)),
        (&b, crate::ui::sidebar::show),
    ] {
        app.git.select(root);
        assert_eq!(app.git.current.root.as_ref(), Some(root));
        let panel = |app: &mut VsrAppState, events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(430., 460.))),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| render(app, ui));
            })
        };
        panel(&mut app, vec![]);
        let painted = panel(&mut app, vec![]);
        let pos = painted
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "main" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("branch label");
        for pressed in [true, false] {
            panel(
                &mut app,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(app.overlay, Overlay::BranchPicker);
        assert_eq!(app.git.current.root.as_ref(), Some(root));
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![key(Key::Escape)]);
        assert_eq!(app.overlay, Overlay::None);
        crate::git_roots::stash::tests::wait(&mut app);
        assert_eq!(git(root, &["branch", "--show-current"]), "main");
    }
    Ok(())
}

#[test]
fn tracking_picker_rechecks_unsaved_editors_preserves_drafts_and_switches_exactly_once(
) -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, b) = setup(tmp.path())?;
    let expected = cached_branch(&a);
    fs::write(a.join("note.txt"), "later\n")?;
    git(&a, &["commit", "-am", "later"]);
    app.refresh_git(Some(&a));
    crate::git_roots::stash::tests::wait(&mut app);
    assert!(app.open_file(&a.join("note.txt")).is_some());
    app.git.current.branch.name = "draft/new".into();
    app.git.current.commit_message = "message".into();
    let pick = |app: &mut VsrAppState| {
        execute_command(app, &ctx, "git.checkout");
        app.overlay_query = "team/feature".into();
        frame(app, &ctx, vec![]);
        frame(app, &ctx, vec![key(Key::Enter)]);
        assert_eq!(app.overlay, Overlay::CreateBranch);
        wait(app, |s| !s.git.current.branch.checking);
        let draft = &app.git.current.branch;
        assert!(draft.review.is_some(), "{:?}", draft.error);
        frame(app, &ctx, vec![key(Key::Enter)]);
        assert_eq!(app.overlay, Overlay::CreateBranch);
    };
    pick(&mut app);
    frame(&mut app, &ctx, vec![key(Key::Escape)]);
    assert_eq!(app.overlay, Overlay::None);
    assert_eq!(git(&a, &["branch", "--show-current"]), "main");
    pick(&mut app);
    click(&mut app, &ctx, "Track and Switch");
    app.active_doc_mut().unwrap().insert_text("draft ");
    wait(&mut app, |s| !s.git.current.branch.checking);
    assert!(app.git.current.branch.error.as_deref().unwrap().contains("unsaved"));
    assert_eq!(app.active_doc().unwrap().buffer.text(), "draft later\n");
    assert_eq!(git(&a, &["branch", "--show-current"]), "main");
    frame(&mut app, &ctx, vec![key(Key::Escape)]);
    app.active_doc_mut().unwrap().undo();
    assert!(!app.active_doc().unwrap().is_dirty());
    pick(&mut app);
    click(&mut app, &ctx, "Track and Switch");
    // A watcher can report the new HEAD while Git is still verifying the
    // upstream. The branch reply closes the modal and refreshes clean tabs.
    wait(&mut app, |s| {
        s.git.current.branch.error.is_some()
            || (s.git.current.branch.remote.is_none()
                && s.overlay == Overlay::None
                && s.git.current.snapshot.status.branch.as_deref() == Some("feature/бета"))
    });
    assert_eq!(app.git.current.branch.error, None);
    assert_eq!(git(&a, &["rev-parse", "HEAD"]), expected);
    assert_eq!(
        git(&a, &["rev-parse", "--symbolic-full-name", "@{upstream}"]),
        "refs/remotes/team/feature/бета"
    );
    assert_eq!(fs::read_to_string(a.join("note.txt"))?, "base\n");
    assert_eq!(app.active_doc().unwrap().buffer.text(), "base\n");
    assert_eq!(app.git.current.branch.name, "draft/new");
    assert_eq!(app.git.current.commit_message, "message");
    assert_eq!(git(&b, &["branch", "--show-current"]), "main");
    Ok(())
}

// A file watcher may see Git's new HEAD before the branch worker finishes
// its post-check and the UI receives GitBranch. Only the matching reply
// retires the reviewed ticket. Keep the final draft assertions independent.
fn creation_processed(app: &VsrAppState, name: &str) -> bool {
    app.git.current.snapshot.status.branch.as_deref() == Some(name)
        && app.git.current.branch.ticket.is_none()
}

#[test]
fn branch_creation_waits_for_its_reply_after_an_early_status_refresh() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, _) = setup(tmp.path())?;
    let name = "feature/early";
    prepare(&mut app, &ctx, name);
    let draft = &mut app.git.current.branch;
    let plan = draft.review.take().unwrap();
    let ticket = Arc::downgrade(draft.ticket.as_ref().unwrap());
    app.overlay = Overlay::None;
    // Force the observable ordering without a clock delay or a mock Git.
    app.runtime.block_on(plan.create(|| true))?;
    app.refresh_git(Some(&a));
    wait(&mut app, |s| s.git.current.snapshot.status.branch.as_deref() == Some(name));
    assert_eq!(app.git.current.branch.name, name);
    assert!(!creation_processed(&app, name));
    let reply =
        Reply { session: app.git.session(), ticket, result: Ok(plan), created: true, ready: None };
    app.async_tx.send(AsyncMessage::GitBranch(Box::new(reply))).unwrap();
    wait(&mut app, |s| creation_processed(s, name));
    assert!(app.git.current.branch.name.is_empty());
    assert_eq!(git(&a, &["branch", "--show-current"]), name);
    Ok(())
}

#[test]
fn picker_and_palette_keep_drafts_and_require_explicit_confirmation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, b) = setup(tmp.path())?;
    app.git.current.commit_message = "commit draft".into();
    app.git.current.stash.message = "stash draft".into();
    let path = a.join("note.txt");
    fs::write(&path, "staged\n")?;
    git(&a, &["add", "note.txt"]);
    fs::write(&path, "work\n")?;
    app.open_file(&path).unwrap();
    app.active_doc_mut().unwrap().insert_text("unsaved ");
    let head = git(&a, &["rev-parse", "HEAD"]);
    execute_command(&mut app, &ctx, "git.checkout");
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![key(Key::Enter)]);
    assert_eq!(app.overlay, Overlay::CreateBranch);
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![Event::Text("feature/δοκιμή".into())]);
    assert!(ctx.memory(|m| m.has_focus(Id::new("new-local-branch"))));
    assert_eq!(app.git.current.branch.name, "feature/δοκιμή");
    assert!(!app.git.current.branch.checking);
    frame(&mut app, &ctx, vec![key(Key::Enter)]);
    assert!(app.git.current.branch.checking);
    wait(&mut app, |s| !s.git.current.branch.checking);
    let draft = &app.git.current.branch;
    let plan = draft.review.as_ref().unwrap_or_else(|| panic!("{:?}", draft.error));
    assert_eq!(plan.name, "feature/δοκιμή");
    assert_eq!(plan.tree.root, a);
    assert_eq!(plan.source.as_deref(), Some("main"));
    assert_eq!(plan.tree.head, head);
    frame(&mut app, &ctx, vec![key(Key::Enter)]);
    assert_eq!(app.overlay, Overlay::CreateBranch);
    assert!(app.git.current.branch.review.is_some());
    assert!(git(&a, &["branch", "--list", "feature/δοκιμή"]).is_empty());
    click(&mut app, &ctx, "Back");
    click(&mut app, &ctx, "Cancel");
    assert_eq!(app.overlay, Overlay::None);
    execute_command(&mut app, &ctx, "git.branch");
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![key(Key::Escape)]);
    assert_eq!(app.overlay, Overlay::None);
    assert_eq!(git(&a, &["branch", "--show-current"]), "main");
    crate::actions::open_overlay(&mut app, Overlay::CommandPalette);
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![Event::Text("git.branch".into())]);
    frame(&mut app, &ctx, vec![key(Key::Enter)]);
    assert_eq!(app.overlay, Overlay::CreateBranch);
    assert_eq!(app.git.current.branch.name, "feature/δοκιμή");
    click(&mut app, &ctx, "Review Branch");
    wait(&mut app, |s| !s.git.current.branch.checking);
    click(&mut app, &ctx, "Create and Switch");
    assert_eq!(app.overlay, Overlay::None);
    wait(&mut app, |s| creation_processed(s, "feature/δοκιμή"));
    assert_eq!(git(&a, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&a, &["show", ":note.txt"]), "staged");
    assert_eq!(fs::read_to_string(path)?, "work\n");
    assert_eq!(git(&b, &["branch", "--show-current"]), "main");
    assert!(app.git.current.branch.name.is_empty());
    assert_eq!(app.git.current.commit_message, "commit draft");
    assert_eq!(app.git.current.stash.message, "stash draft");
    assert_eq!(app.active_doc().unwrap().buffer.text(), "unsaved work\n");
    Ok(())
}
