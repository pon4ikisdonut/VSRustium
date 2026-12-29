use super::*;
use crate::git_roots::stash::tests::{git as run, repository, setup};
use std::fs;

const FILE: &str = "note.txt";

fn index(root: &Path) -> Vec<u8> {
    fs::read(root.join(".git/index")).expect("fixture index")
}

#[cfg(unix)]
#[test]
fn private_hunk_directory_is_owner_only_before_the_first_write() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir()?;
    let dir = index::private(tmp.path())?;
    assert_eq!(dir.path().metadata()?.permissions().mode() & 0o777, 0o700);
    assert!(dir.path().read_dir()?.next().is_none());
    Ok(())
}

fn profile(root: &Path, auto: &str, rule: &str) -> Result<()> {
    run(root, &["config", "--local", "core.autocrlf", auto]);
    run(root, &["config", "--local", "core.safecrlf", "false"]);
    run(root, &["config", "--local", "core.attributesFile", ".git/test-attributes"]);
    fs::write(root.join(".git/test-attributes"), "")?;
    fs::create_dir_all(root.join(".git/info"))?;
    // Override system attributes for this path without touching process-wide
    // environment variables or any other test's configuration.
    fs::write(
        root.join(".git/info/attributes"),
        format!("note.txt !filter !ident !diff !working-tree-encoding !crlf {rule}\n"),
    )?;
    Ok(())
}

#[tokio::test]
async fn crlf_worktree_stages_lf_and_unstages_without_writing_the_file() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let saved = "привет 😀\r\nline 2\r\n";
    for (name, auto, rule) in [
        ("implicit", "true", "!text !eol"),
        ("checkout-crlf", "false", "text eol=crlf"),
        ("checkout-lf", "false", "text eol=lf"),
        ("automatic", "true", "text=auto !eol"),
    ] {
        let root = repository(tmp.path(), name)?;
        profile(&root, auto, rule)?;
        let path = root.join(FILE);
        fs::write(&path, saved)?;
        for staged in [false, true] {
            let preview = load(&root, FILE, staged, Weak::new()).await?;
            assert_eq!(preview.problem(), None, "{name}");
            assert_eq!(preview.hunks.len(), 1);
            let plan = preview.review.as_ref().expect("eligible");
            let change = plan.prepare(&preview, 0).await?;
            assert_eq!((change.staged, change.unstaged), (!staged, staged));
            plan.commit(FILE, change)?;
            let blob = git::read(&root, &["cat-file", "blob", ":note.txt"]).await?;
            let expected = if staged { "base\n" } else { "привет 😀\nline 2\n" };
            assert_eq!(blob, expected.as_bytes());
            assert_eq!(fs::read_to_string(&path)?, saved);
        }
    }
    Ok(())
}

#[tokio::test]
async fn crlf_rejects_mixed_endings_stale_raw_bytes_and_changed_conversion_rules() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "rules")?;
    let path = root.join(FILE);
    profile(&root, "true", "!text !eol")?;
    let before = index(&root);
    for invalid in ["a\r\nb\n", "a\rb\r\n", "a\r\r\n", "a\0\r\n"] {
        fs::write(&path, invalid)?;
        assert!(load(&root, FILE, false, Weak::new()).await?.problem().is_some());
    }
    fs::write(&path, "edited\r\n")?;
    let preview = load(&root, FILE, false, Weak::new()).await?;
    let plan = preview.review.as_ref().expect("eligible");
    fs::write(&path, "edited\n")?;
    assert!(plan.prepare(&preview, 0).await.is_err());
    fs::write(&path, "edited\r\n")?;
    let pending = plan.prepare(&preview, 0).await?;
    profile(&root, "true", "text eol=crlf")?;
    assert!(plan.commit(FILE, pending).is_err());
    assert!(!root.join(".git/index.lock").exists());
    assert!(plan.prepare(&preview, 0).await.is_err());
    profile(&root, "false", "!text !eol")?;
    assert!(plan.prepare(&preview, 0).await.is_err());
    assert!(load(&root, FILE, false, Weak::new()).await?.problem().is_some());
    profile(&root, "true", "-text !eol")?;
    assert!(load(&root, FILE, false, Weak::new()).await?.problem().is_some());
    profile(&root, "false", "text eol=lf")?;
    run(&root, &["config", "--local", "core.safecrlf", "true"]);
    assert!(plan.prepare(&preview, 0).await.is_err());
    if let Ok(unsafe_round_trip) = load(&root, FILE, false, Weak::new()).await {
        assert!(unsafe_round_trip.problem().is_some());
    }
    assert_eq!(index(&root), before);
    assert_eq!(fs::read_to_string(path)?, "edited\r\n");
    Ok(())
}

#[test]
fn inline_and_side_by_side_buttons_publish_and_refresh_only_the_selected_diff() -> Result<()> {
    use egui::{vec2, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use std::time::{Duration, Instant};
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, b) = setup(tmp.path())?;
    let path = a.join(FILE);
    let gap = "unchanged\n".repeat(12);
    let base = format!("one\n{gap}two\n{gap}three");
    let saved = format!("ONE\n{gap}TWO\n{gap}THREE");
    fs::write(&path, format!("{base}\n"))?;
    run(&a, &["add", "--", FILE]);
    run(&a, &["commit", "-m", "three separate hunks"]);
    fs::write(&path, format!("{saved}\n"))?;
    let other = index(&b);
    app.spawn_git_status();
    crate::git_roots::stash::tests::wait(&mut app);
    for (staged, label, expected) in [(false, "Stage Hunk", &saved), (true, "Unstage Hunk", &base)]
    {
        let preview = app.runtime.block_on(load(&a, FILE, staged, app.git.session()))?;
        assert_eq!(preview.problem(), None);
        assert_eq!(preview.hunks.len(), 3);
        app.open_diff_tab(path.clone(), FILE.into(), staged, preview);
        app.diff_side_by_side = staged;
        let active = app.active_tab;
        let frame = |app: &mut VsrAppState, time, events| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(760., 540.))),
                    time: Some(time),
                    events,
                    ..RawInput::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| crate::ui::editor_area::show(app, ui));
                },
            )
        };
        let start = if staged { 5.0 } else { 1.0 };
        let mut click = |time: f64, row: Option<usize>, remaining: Option<usize>| {
            // Prime the newly refreshed widget IDs, then drive actual pointer
            // events on egui's clock independently of the Git worker's speed.
            frame(&mut app, start + time - 0.03, vec![]);
            let output = frame(&mut app, start + time - 0.02, vec![]);
            let pos = row.map_or(Pos2::new(700., 490.), |row| {
                output
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => {
                            Some(t.visual_bounding_rect().center())
                        }
                        _ => None,
                    })
                    .nth(row)
                    .expect("hunk button")
            });
            for pressed in [true, false] {
                frame(
                    &mut app,
                    start + time - if pressed { 0.01 } else { 0. },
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
            // The async reply retains the write lock until drained.
            let Some(remaining) = remaining else {
                assert!(app.git.current.mutation.try_lock().is_ok(), "{label} repeated at {time}");
                return pos;
            };
            assert!(app.git.current.mutation.try_lock().is_err(), "{label} ignored at {time}");
            let until = Instant::now() + Duration::from_secs(30);
            loop {
                app.drain_async_messages();
                if let Some(toast) = app.status_toast.as_ref() {
                    assert!(
                        !matches!(toast.level, NotificationLevel::Error),
                        "{label} at {time}: {}",
                        toast.message
                    );
                }
                if app.tabs.iter().any(|t| {
                    Some(t.id) == active
                        && matches!(&t.content, TabContent::Diff { diff, .. } if diff.hunks.len() == remaining)
                }) {
                    break;
                }
                assert!(
                    Instant::now() < until,
                    "{}",
                    app.status_toast.as_ref().map_or(label, |t| &t.message)
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            pos
        };
        let first = click(0., Some(0), Some(2));
        assert_eq!(first, click(0.205, Some(0), None));
        assert_eq!(first, click(0.350, Some(0), None));
        if staged {
            // The same spot works again after a pause or an unrelated click.
            assert_eq!(first, click(1.0, Some(0), Some(1)));
            click(1.6, None, None);
            assert_eq!(first, click(1.7, Some(0), Some(0)));
        } else {
            // Rapid clicks on different rows are separate actions.
            assert_ne!(first, click(0.48, Some(1), Some(1)));
            assert_eq!(first, click(0.60, Some(0), Some(0)));
        }
        assert_eq!(app.active_tab, active);
        assert_eq!(run(&a, &["show", ":note.txt"]), *expected);
        assert_eq!(fs::read_to_string(&path)?, format!("{saved}\n"));
        assert_eq!(index(&b), other);
        let status = &app.git.current.snapshot.status;
        assert_eq!(status.staged.is_empty(), staged);
        assert_eq!(status.unstaged.is_empty(), !staged);
    }
    Ok(())
}

async fn apply(root: &Path, name: &str, staged: bool, n: usize) -> Result<()> {
    let preview = load(root, name, staged, Weak::new()).await?;
    let review = preview.review.as_ref().map_err(|why| anyhow::anyhow!("{why}"))?;
    let change = review.prepare(&preview, n).await?;
    review.commit(name, change)
}

#[tokio::test]
async fn stage_and_unstage_one_hunk_preserve_the_other_index_and_worktree_changes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "with spaces")?;
    let name = "тест [1].txt";
    let path = root.join(name);
    let middle = "untouched\n".repeat(12);
    let base = format!("first\n{middle}last\n");
    let first = format!("первый\nextra\n{middle}last\n");
    let saved = format!("первый\nextra\n{middle}😀\n");
    fs::write(&path, &base)?;
    run(&root, &["add", "--", name]);
    run(&root, &["commit", "-m", "two regions"]);
    fs::write(root.join(FILE), "separate staged change\n")?;
    run(&root, &["add", "--", FILE]);
    fs::write(&path, &saved)?;
    let before = index(&root);
    let preview = load(&root, name, false, Weak::new()).await?;
    assert_eq!(preview.problem(), None);
    assert_eq!(preview.hunks.len(), 2);
    assert_eq!(index(&root), before);
    let show = || run(&root, &["show", &format!(":{name}")]);
    let plan = preview.review.as_ref().expect("eligible");
    let update = plan.prepare(&preview, 0).await?;
    assert_eq!(index(&root), before);
    plan.commit(name, update)?;
    assert_eq!(show(), first.trim_end());
    assert_eq!(fs::read_to_string(&path)?, saved);
    apply(&root, name, false, 0).await?;
    assert_eq!(show(), saved.trim_end());
    fs::write(&path, "different unstaged file\n")?;
    apply(&root, name, true, 1).await?;
    assert_eq!(show(), first.trim_end());
    apply(&root, name, true, 0).await?;
    assert_eq!(show(), base.trim_end());
    assert_eq!(run(&root, &["show", ":note.txt"]), "separate staged change");
    assert_eq!(fs::read_to_string(&path)?, "different unstaged file\n");
    assert!(!root.join(".git/index.lock").exists());
    Ok(())
}

#[tokio::test]
async fn stale_head_index_worktree_or_busy_lock_never_publish_the_private_index() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "local")?;
    let path = root.join(FILE);
    let lock = root.join(".git/index.lock");
    for reason in ["file", "index", "head", "lock"] {
        fs::write(&path, "saved\n")?;
        let preview = load(&root, FILE, false, Weak::new()).await?;
        let plan = preview.review.as_ref().expect("eligible");
        let update = plan.prepare(&preview, 0).await?;
        match reason {
            "file" => fs::write(&path, "other\n")?,
            "index" => {
                fs::write(root.join("other.txt"), "another entry\n")?;
                run(&root, &["add", "--", "other.txt"]);
            }
            "head" => {
                run(&root, &["commit", "-m", "unrelated file"]);
            }
            "lock" => fs::write(&lock, "different owner")?,
            _ => unreachable!(),
        }
        let before = index(&root);
        assert!(plan.commit(FILE, update).is_err(), "{reason}");
        assert!(plan.prepare(&preview, 0).await.is_err(), "{reason}");
        assert_eq!(index(&root), before);
        if reason == "lock" {
            assert_eq!(fs::read_to_string(&lock)?, "different owner");
        } else {
            assert!(!lock.exists());
        }
    }
    Ok(())
}

#[tokio::test]
async fn binary_links_modes_additions_and_filter_drivers_have_no_hunk_action() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "local")?;
    profile(&root, "false", "!text !eol")?;
    let path = root.join(FILE);
    for data in ["binary\0file\n", "windows\r\n", "no newline"] {
        fs::write(&path, data)?;
        assert!(load(&root, FILE, false, Weak::new()).await?.problem().is_some());
    }
    fs::remove_file(&path)?;
    assert!(load(&root, FILE, false, Weak::new()).await?.problem().is_some());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(".gitignore", &path)?;
        assert!(load(&root, FILE, false, Weak::new()).await?.problem().is_some());
        fs::remove_file(&path)?;
    }
    fs::write(&path, "saved\n")?;
    run(&root, &["update-index", "--chmod=+x", "--", FILE]);
    assert!(load(&root, FILE, false, Weak::new()).await?.problem().is_some());
    run(&root, &["update-index", "--chmod=-x", "--", FILE]);
    fs::write(root.join("new.txt"), "new\n")?;
    run(&root, &["add", "--", "new.txt"]);
    assert!(load(&root, "new.txt", true, Weak::new()).await?.problem().is_some());
    run(&root, &["config", "filter.trap.clean", "echo unexpected > helper-ran"]);
    run(&root, &["config", "diff.trap.textconv", "echo unexpected > helper-ran"]);
    fs::write(root.join(".git/info/attributes"), "note.txt filter=trap diff=trap\n")?;
    let before = index(&root);
    assert!(load(&root, FILE, false, Weak::new()).await.is_err());
    fs::create_dir(root.join("folder"))?;
    assert!(load(&root, "folder", false, Weak::new()).await.is_err());
    assert!(!root.join("helper-ran").exists());
    assert_eq!(index(&root), before);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn linked_object_directory_cannot_redirect_a_hunk_write() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "web")?;
    fs::write(root.join(FILE), "private working copy\n")?;
    let preview = load(&root, FILE, false, Weak::new()).await?;
    let plan = preview.review.as_ref().expect("eligible");
    let before = index(&root);
    let objects = root.join(".git/objects");
    let redirect = root.join("redirect");
    fs::rename(&objects, &redirect)?;
    std::os::unix::fs::symlink(&redirect, &objects)?;
    let oid = run(&root, &["hash-object", "--no-filters", "--", FILE]);
    assert!(plan.prepare(&preview, 0).await.is_err());
    assert!(!redirect.join(&oid[..2]).join(&oid[2..]).exists());
    assert_eq!(index(&root), before);
    Ok(())
}

#[test]
fn background_refresh_preserves_the_published_hunk_and_unrelated_paths() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, b) = setup(tmp.path())?;
    let path = a.join(FILE);
    fs::write(&path, "reviewed\n")?;
    let neighbor = a.join("other.txt");
    fs::write(&neighbor, "untracked\n")?;
    let session = app.git.session();
    let preview = app.runtime.block_on(load(&a, FILE, false, session.clone()))?;
    app.open_diff_tab(path.clone(), FILE.into(), false, preview);
    let tab = app.active_tab.expect("diff tab");
    let preview = app
        .tabs
        .iter()
        .find_map(|tab| match &tab.content {
            TabContent::Diff { diff, .. } => Some(diff.clone()),
            _ => None,
        })
        .unwrap();
    let plan = preview.check(&app, &ctx, tab)?;
    let prepared = app.runtime.block_on(plan.prepare(&preview, 0))?;
    // A watcher starts reading status while the hunk is being prepared.
    // Delay the reply until after publication and a repository switch.
    let old = app.runtime.block_on(crate::git_roots::Snapshot::read(&a)).unwrap();
    assert_eq!(old.status.unstaged.len(), 1);
    app.git.current.busy = true;
    let write = app.git.current.mutation.clone().try_lock_owned().unwrap();
    deliver(&mut app, Reply { preview, tab, ctx, _write: write, result: Ok(prepared) });
    assert_eq!(run(&a, &["show", ":note.txt"]), "reviewed");
    assert_eq!(app.git.current.snapshot.status.staged.len(), 1);
    assert!(app.git.select(&b));
    app.git_status_ready(session.clone(), a.clone(), Ok(Box::new(old)));
    assert!(app.git.current.snapshot.status.staged.is_empty());
    assert!(app.git.select(&a));
    let status = &app.git.current.snapshot.status;
    assert!(status.unstaged.is_empty());
    assert_eq!(status.staged[0].path, FILE);
    assert_eq!(status.untracked[0].path, "other.txt");
    assert!(app.git.badge(&neighbor, false).is_some());
    assert!(!app.git.current.busy);
    // A subsequent read is authoritative, even on the same path.
    fs::write(path, "newer\n")?;
    let current = app.runtime.block_on(crate::git_roots::Snapshot::read(&a)).unwrap();
    app.git_status_ready(session, a, Ok(Box::new(current)));
    assert_eq!(app.git.current.snapshot.status.unstaged[0].path, FILE);
    Ok(())
}

#[test]
fn selected_repository_active_preview_and_dirty_tabs_are_rechecked_before_publish() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, b) = setup(tmp.path())?;
    let path = a.join(FILE);
    fs::write(&path, "reviewed\n")?;
    let preview = app.runtime.block_on(load(&a, FILE, false, app.git.session()))?;
    app.open_diff_tab(path.clone(), FILE.into(), false, preview);
    let tab = app.active_tab.expect("diff tab");
    let preview = app
        .tabs
        .iter()
        .find_map(|tab| match &tab.content {
            TabContent::Diff { diff, .. } => Some(diff.clone()),
            _ => None,
        })
        .expect("diff");
    let plan = preview.check(&app, &ctx, tab)?;
    let prepared = app.runtime.block_on(plan.prepare(&preview, 0))?;
    let before = index(&a);
    assert!(app.git.select(&b));
    assert!(preview.check(&app, &ctx, tab).is_err());
    assert!(app.git.select(&a));
    app.open_file(&path).expect("editor");
    assert!(preview.check(&app, &ctx, tab).is_err());
    app.active_doc_mut().expect("editor").insert_text("dirty ");
    app.select_tab(tab);
    let write = app.git.current.mutation.clone().try_lock_owned().expect("mutation");
    deliver(&mut app, Reply { preview, tab, ctx, _write: write, result: Ok(prepared) });
    assert_eq!(index(&a), before);
    assert_eq!(fs::read_to_string(&path)?, "reviewed\n");
    assert!(app.tabs.iter().any(|t| t.is_dirty()));
    Ok(())
}
