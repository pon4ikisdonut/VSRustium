use super::*;
use crate::actions::execute_command;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

mod safeguards;
mod ui;

pub(crate) fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .args([
            "-c",
            "user.name=VSRustium Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=fixture-no-hooks",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim_end().to_owned()
}

pub(crate) fn repository(parent: &Path, name: &str) -> Result<PathBuf> {
    let path = parent.join(name);
    fs::create_dir(&path)?;
    git(&path, &["init", "-b", "main"]);
    git(&path, &["config", "--local", "core.autocrlf", "false"]);
    git(&path, &["config", "--local", "core.hooksPath", "fixture-no-hooks"]);
    fs::write(path.join("note.txt"), "base\n")?;
    fs::write(path.join(".gitignore"), "*.ignored\n")?;
    git(&path, &["add", "--", "note.txt", ".gitignore"]);
    git(&path, &["commit", "-m", "base"]);
    Ok(path.canonicalize()?)
}

pub(crate) fn wait(state: &mut VsrAppState) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        state.drain_async_messages();
        if !state.git.discovering
            && state.git.all().all(|repo| !repo.busy && repo.stash.pending.is_none())
        {
            return;
        }
        assert!(Instant::now() < deadline, "Git worker timed out");
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn setup(base: &Path) -> Result<(VsrAppState, Context, PathBuf, PathBuf)> {
    let a = repository(base, "frontend")?;
    let b = repository(base, "api work")?;
    let paths = vsr_core::AppPaths::from_root_dirs(
        base.join("config"),
        base.join("data"),
        base.join("cache"),
    );
    let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    ctx.style_mut(|style| style.animation_time = 0.);
    app.activate_folders(vec![(a.clone(), "Web".into()), (b.clone(), "API".into())], None);
    wait(&mut app);
    assert!(app.git.multiple());
    Ok((app, ctx, a, b))
}

fn command(state: &mut VsrAppState, ctx: &Context, name: &str) {
    execute_command(state, ctx, name);
    wait(state);
    let panel = &state.git.current.stash;
    assert!(panel.book.is_some(), "{:?}", panel.notice.as_ref().map(|n| &n.text));
}

fn prepare(state: &mut VsrAppState, ctx: &Context, intent: Intent) {
    preview(state, ctx, intent);
    wait(state);
    let panel = &state.git.current.stash;
    assert!(panel.review.is_some(), "{:?}", panel.notice.as_ref().map(|n| &n.text));
}

fn notice(state: &VsrAppState, failed: bool) -> &str {
    let reply = state.git.current.stash.notice.as_ref().expect("stash result");
    assert_eq!(reply.error, failed, "{}", reply.text);
    &reply.text
}

#[test]
fn selected_repository_stashes_tracked_then_untracked_and_applies_older_oid() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, b) = setup(tmp.path())?;
    app.open_file(&a.join("note.txt")).unwrap();
    app.active_doc_mut().unwrap().insert_text("unsaved ");
    app.git.current.stash.message = "Web draft".into();
    assert!(app.git.select(&b));
    let path = b.join("note.txt");
    let extra = b.join("- extra ☂.txt");
    fs::write(&extra, "keep")?;
    fs::write(b.join("secret.ignored"), "private")?;
    fs::write(&path, "staged\n")?;
    git(&b, &["add", "note.txt"]);
    fs::write(&path, "unstaged\n")?;
    app.open_diff_tab(
        path.clone(),
        "note.txt".into(),
        false,
        vsr_git::FileDiff {
            path: "note.txt".into(),
            staged: false,
            raw: String::new(),
            hunks: vec![],
        },
    );
    app.open_file(&path).unwrap();
    command(&mut app, &ctx, "git.stash");
    app.git.current.stash.message = "--include-untracked & Проба".into();
    let intent = app.git.current.stash.save_intent();
    prepare(&mut app, &ctx, intent);
    let review = app.git.current.stash.review.as_ref().unwrap();
    assert_eq!(review.files.len(), 1);
    assert!(review.files["note.txt"].staged);
    assert!(git(&b, &["stash", "list"]).is_empty());
    confirm(&mut app, &ctx);
    wait(&mut app);
    notice(&app, false);
    assert_eq!(app.active_doc().unwrap().buffer.text(), "base\n");
    assert_eq!(fs::read_to_string(&extra)?, "keep");
    assert!(git(&b, &["stash", "list"]).contains("--include-untracked & Проба"));
    let first = git(&b, &["rev-parse", "stash@{0}"]);

    command(&mut app, &ctx, "git.stash");
    app.git.current.stash.untracked = true;
    let intent = app.git.current.stash.save_intent();
    prepare(&mut app, &ctx, intent);
    confirm(&mut app, &ctx);
    wait(&mut app);
    notice(&app, false);
    assert!(!extra.exists(), "Git left the reviewed untracked file on disk");
    assert!(!app.git.current.stash.untracked);
    assert_eq!(fs::read_to_string(b.join("secret.ignored"))?, "private");
    let list = git(&b, &["stash", "list"]);
    assert_eq!(list.lines().count(), 2);

    command(&mut app, &ctx, "git.stashPop");
    assert!(notice(&app, false).contains("keeps"));
    assert_eq!(app.git.current.stash.book.as_ref().unwrap().entries[1].oid, first);
    prepare(&mut app, &ctx, Intent::Apply(1));
    assert_eq!(fs::read_to_string(&path)?, "base\n");
    assert_eq!(git(&b, &["stash", "list"]), list);
    confirm(&mut app, &ctx);
    wait(&mut app);
    notice(&app, false);
    assert_eq!(git(&b, &["show", ":note.txt"]), "staged");
    assert_eq!(fs::read_to_string(&path)?, "unstaged\n");
    assert_eq!(app.active_doc().unwrap().buffer.text(), "unstaged\n");
    assert_eq!(git(&b, &["stash", "list"]), list);
    assert!(!extra.exists());
    app.reset_git_workspace();
    wait(&mut app);
    assert!(app.git.select(&a));
    assert_eq!(app.git.current.stash.message, "Web draft");
    assert_eq!(fs::read_to_string(a.join("note.txt"))?, "base\n");
    assert!(git(&a, &["stash", "list"]).is_empty());
    assert!(app.tabs.iter().any(|tab| tab.is_dirty()));
    Ok(())
}

#[test]
fn changed_content_selection_and_open_drafts_block_a_write() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, _) = setup(tmp.path())?;
    let path = a.join("note.txt");
    fs::write(&path, "first\n")?;
    command(&mut app, &ctx, "git.stash");
    let intent = app.git.current.stash.save_intent();
    prepare(&mut app, &ctx, intent.clone());
    app.git.current.stash.untracked = true;
    confirm(&mut app, &ctx);
    assert!(notice(&app, true).contains("selection changed"));
    app.git.current.stash.untracked = false;
    prepare(&mut app, &ctx, intent.clone());
    fs::write(&path, "later\n")?;
    confirm(&mut app, &ctx);
    wait(&mut app);
    assert!(notice(&app, true).contains("since review"));
    assert_eq!(fs::read_to_string(&path)?, "later\n");
    prepare(&mut app, &ctx, intent.clone());
    app.open_file(&path).unwrap();
    app.active_doc_mut().unwrap().insert_text("unsaved ");
    confirm(&mut app, &ctx);
    assert!(notice(&app, true).contains("unsaved"));
    preview(&mut app, &ctx, intent);
    assert!(app.git.current.stash.pending.is_none());
    assert_eq!(app.active_doc().unwrap().buffer.text(), "unsaved later\n");
    assert_eq!(fs::read_to_string(path)?, "later\n");
    assert!(git(&a, &["stash", "list"]).is_empty());
    Ok(())
}

#[test]
fn applying_to_a_diverged_head_exposes_conflicts_and_preserves_the_stash() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, _) = setup(tmp.path())?;
    let path = a.join("note.txt");
    fs::write(&path, "from stash\n")?;
    git(&a, &["stash", "push", "-m", "incoming"]);
    fs::write(&path, "from branch\n")?;
    git(&a, &["add", "note.txt"]);
    git(&a, &["commit", "-m", "diverge"]);
    app.open_file(&path).unwrap();
    command(&mut app, &ctx, "git.stashApply");
    prepare(&mut app, &ctx, Intent::Apply(0));
    confirm(&mut app, &ctx);
    wait(&mut app);
    let message = notice(&app, true);
    assert!(message.contains("Merge Changes"), "{message}");
    assert_eq!(app.git.current.snapshot.status.conflicted.len(), 1);
    assert!(app.active_doc().unwrap().buffer.text().contains("<<<<<<<"));
    assert!(!git(&a, &["ls-files", "-u"]).is_empty());
    assert_eq!(git(&a, &["stash", "list"]).lines().count(), 1);
    Ok(())
}
