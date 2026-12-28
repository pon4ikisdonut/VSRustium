use super::*;
use crate::{
    actions::{spawn_git_op, GitOp},
    state::TabContent,
    LogBuffer,
};
use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args([
            "-c",
            "user.name=VSRustium Test",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=hooks-disabled",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn repository(parent: &Path, name: &str) -> PathBuf {
    let path = parent.join(name);
    fs::create_dir_all(path.join("src")).unwrap();
    git(&path, &["init", "-b", name]);
    git(&path, &["remote", "add", "origin", &format!("../{name}.git")]);
    fs::write(path.join("src/same.txt"), "base\n").unwrap();
    git(&path, &["add", "src/same.txt"]);
    git(&path, &["commit", "-m", "fixture"]);
    fs::write(path.join("src/same.txt"), format!("work in {name}\n")).unwrap();
    path.canonicalize().unwrap()
}

fn wait(app: &mut VsrAppState, ready: impl Fn(&WorkspaceGit) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        app.drain_async_messages();
        if !app.git.discovering && app.git.all().all(|r| !r.busy) && ready(&app.git) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for Git, {:?}",
            app.git.current.error
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn app_in(parent: &Path) -> VsrAppState {
    let mut app = VsrAppState::new(None, LogBuffer::default()).unwrap();
    app.paths = vsr_core::AppPaths::from_root_dirs(
        parent.join("config"),
        parent.join("data"),
        parent.join("cache"),
    );
    app.paths.ensure_dirs().unwrap();
    app
}

#[test]
fn independent_remotes_drafts_decorations_and_staging_survive_async_switch() {
    let tmp = tempfile::tempdir().unwrap();
    let a = repository(tmp.path(), "front");
    let b = repository(tmp.path(), "back");
    let mut app = app_in(tmp.path());
    app.activate_folders(vec![(a.clone(), "Website".into()), (b.clone(), "API".into())], None);
    wait(&mut app, |git| git.multiple() && git.changes() == 2);
    assert_eq!(app.git.current.root.as_ref(), Some(&a));
    assert_ne!(
        git(&a, &["remote", "get-url", "origin"]),
        git(&b, &["remote", "get-url", "origin"])
    );
    assert_eq!(app.git.badge(&a.join("src/same.txt"), false), Some("M"));
    assert_eq!(app.git.badge(&b.join("src/same.txt"), false), Some("M"));
    assert!(app.git.badge(&b.join("src"), true).is_some());
    app.git.current.commit_message = "front draft".to_owned();
    app.git.current.amend = true;
    assert!(app.git.select(&b));
    assert_eq!(app.git.current.label, "API");
    assert_eq!(app.git.current.snapshot.status.branch.as_deref(), Some("back"));
    assert!(app.git.current.commit_message.is_empty());
    assert!(!app.git.current.amend);
    app.git.current.commit_message = "back draft".into();
    spawn_git_op(&app, GitOp::Stage("src/same.txt".into()));
    assert!(app.git.select(&a));
    assert!(app.git.current.amend);
    assert_eq!(app.git.current.commit_message, "front draft");
    wait(&mut app, |git| git.for_path(&b).unwrap().1.snapshot.status.staged.len() == 1);
    assert!(git(&a, &["diff", "--cached", "--name-only"]).is_empty());
    assert_eq!(git(&b, &["diff", "--cached", "--name-only"]), "src/same.txt");
    assert!(app.git.current.snapshot.status.staged.is_empty());
    assert_eq!(app.git.current.snapshot.status.branch.as_deref(), Some("front"));
    assert!(app.git.select(&b));
    assert_eq!(app.git.current.commit_message, "back draft");
    assert_eq!(app.git.ordered()[0].label, "Website");
    app.spawn_git_discover();
    // The pending discovery still carries the old order. The selected
    // repository and both drafts must survive its response and the move.
    app.move_workspace_folder(&b, crate::multi::FolderMove::Up).unwrap();
    assert_eq!(app.workspace_root.as_ref(), Some(&b));
    assert_eq!(app.workspace_id(), Some(&a));
    assert_eq!(app.git.ordered()[0].label, "API");
    wait(&mut app, |git| git.multiple());
    assert_eq!(app.git.ordered()[0].label, "API");
    assert_eq!(app.git.current.root.as_ref(), Some(&b));
    assert_eq!(app.git.current.commit_message, "back draft");
    app.remove_folder(&b);
    wait(&mut app, |git| !git.multiple());
    assert_eq!(app.git.current.root.as_ref(), Some(&a));
    assert_eq!(app.git.current.commit_message, "front draft");
    assert!(app.git.for_path(&b).is_none());
}

#[test]
fn sibling_folders_share_one_worktree_and_stale_results_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let a = repository(tmp.path(), "mono");
    let b = repository(tmp.path(), "other");
    fs::create_dir(a.join("docs")).unwrap();
    let mut app = app_in(tmp.path());
    app.activate_folders(
        vec![(a.join("src"), "Code".into()), (a.join("docs"), "Docs".into())],
        None,
    );
    wait(&mut app, |git| git.current.root.is_some());
    assert!(!app.git.multiple());
    assert_eq!(app.git.current.root.as_ref(), Some(&a));
    let stale = app.git.session();
    app.spawn_git_status();
    app.spawn_git_status();
    assert!(app.git.current.refresh_pending);
    app.open_folder(&b);
    app.git_discovered(stale.clone(), vec![(a.clone(), "old".into())]);
    wait(&mut app, |git| git.current.root.as_ref() == Some(&b));
    app.git_status_ready(stale, b.clone(), Err("old error".into()));
    assert!(app.git.current.error.is_none());
    assert!(app.git.badge(&a.join("src/same.txt"), false).is_none());
    assert!(!app.git.select(&a));
    assert_eq!(app.git.current.root.as_ref(), Some(&b));
}

#[test]
fn source_control_picker_changes_the_target_and_restores_drafts() {
    use egui::{vec2, Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
    fn click(ctx: &Context, app: &mut VsrAppState, label: &str) {
        let mut frame = |events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 600.))),
                    events,
                    ..RawInput::default()
                },
                |ctx| {
                    egui::SidePanel::left("source-control")
                        .frame(egui::Frame::NONE)
                        .exact_width(215.)
                        .show(ctx, |ui| crate::ui::sidebar::show(app, ui));
                },
            )
        };
        frame(vec![]);
        let frame_out = frame(vec![]);
        let pos = frame_out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let pos = t.visual_bounding_rect().center();
                    assert!(shape.clip_rect.contains(pos));
                    Some(pos)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing picker entry {label}"));
        for pressed in [true, false] {
            frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let mut app = app_in(tmp.path());
    app.active_view = crate::state::ActivityView::SourceControl;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let a = tmp.path().join("web");
    let b = tmp.path().join("api");
    app.git.reconcile(vec![(a.clone(), "Web".into()), (b.clone(), "API".into())]);
    app.git.current.commit_message = "draft one".into();
    click(&ctx, &mut app, "Web  (0)");
    click(&ctx, &mut app, "API · HEAD  (0)");
    assert_eq!(app.git.current.root.as_ref(), Some(&b));
    assert!(app.git.current.commit_message.is_empty());
    app.git.current.commit_message = "draft two".into();
    click(&ctx, &mut app, "API  (0)");
    click(&ctx, &mut app, "Web · HEAD  (0)");
    assert_eq!(app.git.current.root.as_ref(), Some(&a));
    assert_eq!(app.git.current.commit_message, "draft one");
    app.git.commit_completed(&b, "older message");
    assert_eq!(app.git.for_path(&b).unwrap().1.commit_message, "draft two");
    app.git.commit_completed(&b, "draft two");
    assert!(app.git.for_path(&b).unwrap().1.commit_message.is_empty());
    assert_eq!(app.git.current.commit_message, "draft one");
}

#[test]
fn matching_relative_paths_have_independent_diff_tabs() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = app_in(tmp.path());
    for name in ["one", "two", "one"] {
        let path = tmp.path().join(name).join("same.txt");
        let diff = vsr_git::FileDiff {
            path: "same.txt".into(),
            staged: false,
            raw: name.into(),
            hunks: vec![],
        };
        app.open_diff_tab(path, "same.txt".into(), false, diff);
    }
    let diffs = app
        .tabs
        .iter()
        .filter_map(|tab| match &tab.content {
            TabContent::Diff { diff, .. } => Some(diff.raw.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(diffs, ["one", "two"]);
}
