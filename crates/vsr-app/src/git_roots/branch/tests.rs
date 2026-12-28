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
    wait(&mut app, |s| s.git.current.snapshot.status.branch.as_deref() == Some("feature/δοκιμή"));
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
