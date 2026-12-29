use super::super::tests::{git, repository, setup, wait};
use super::*;
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
use std::fs;
use std::time::Instant;

fn frame(state: &mut VsrAppState, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(820., 540.))),
            events,
            ..Default::default()
        },
        |ctx| crate::ui::overlays::show(state, ctx),
    )
}

fn visible(state: &mut VsrAppState, ctx: &Context, label: &str) -> Pos2 {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut previous = None;
    let mut settled = 0;
    loop {
        let out = frame(state, ctx, vec![]);
        let labels = out
            .shapes
            .iter()
            .filter_map(|s| {
                let egui::Shape::Text(t) = &s.shape else { return None };
                let pos = t.visual_bounding_rect().center();
                s.clip_rect.contains(pos).then_some((t.galley.text(), pos))
            })
            .collect::<Vec<_>>();
        let pos = labels.iter().find_map(|&(text, pos)| (text == label).then_some(pos));
        if let Some(position) = pos {
            if previous == pos {
                return position;
            }
        }
        previous = pos;
        let pending = ctx.data(|d| d.get_temp::<Handle>(id())).is_some_and(|handle| {
            let view = handle.lock().unwrap();
            matches!(view.files, Load::Pending(_))
                || matches!(&view.selected, Some((_, Load::Pending(_))))
        });
        settled = if pending { 0 } else { settled + 1 };
        if settled >= 8 || Instant::now() >= deadline {
            let clipped = out
                .shapes
                .iter()
                .filter_map(|s| {
                    let egui::Shape::Text(t) = &s.shape else { return None };
                    let bounds = t.visual_bounding_rect();
                    (!s.clip_rect.contains(bounds.center())).then_some((
                        t.galley.text(),
                        bounds,
                        s.clip_rect,
                    ))
                })
                .collect::<Vec<_>>();
            panic!("Missing {label:?} in {labels:?}, clipped {clipped:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn click(state: &mut VsrAppState, ctx: &Context, label: &str) {
    let pos = visible(state, ctx, label);
    for pressed in [true, false] {
        frame(
            state,
            ctx,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
}

#[test]
fn stash_view_compares_both_versions_and_untracked_against_original_base() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, _, b) = setup(tmp.path())?;
    assert!(state.git.select(&b));
    let path = b.join("note.txt");
    fs::write(&path, "index version\n")?;
    git(&b, &["add", "note.txt"]);
    fs::write(&path, "working version\n")?;
    fs::write(b.join("- extra [1].txt"), "new text\n")?;
    git(&b, &["stash", "push", "-u", "-m", "inspect"]);
    fs::write(&path, "new HEAD\n")?;
    git(&b, &["commit", "-am", "advance"]);
    fs::write(&path, "local edits\n")?;
    git(&b, &["add", "note.txt"]);
    fs::write(b.join("- extra [1].txt"), "collision\n")?;
    state.refresh_git(Some(&b));
    wait(&mut state);
    let tab = state.open_file(&path).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft ");
    let cursors = state.active_doc().unwrap().cursors.clone();
    let head = git(&b, &["rev-parse", "HEAD"]);
    let index = fs::read(b.join(".git/index"))?;
    let stash = git(&b, &["stash", "list", "--format=%H"]);
    super::super::open(&mut state, &ctx, "git.stashApply");
    wait(&mut state);
    open(&mut state, &ctx, 0);
    click(&mut state, &ctx, "Worktree · Modified · note.txt");
    visible(&mut state, &ctx, "base");
    visible(&mut state, &ctx, "working version");
    click(&mut state, &ctx, "Back to Files");
    click(&mut state, &ctx, "Index · Modified · note.txt");
    visible(&mut state, &ctx, "index version");
    click(&mut state, &ctx, "Back to Files");
    click(&mut state, &ctx, "Untracked · Added · - extra [1].txt");
    visible(&mut state, &ctx, "new text");
    frame(
        &mut state,
        &ctx,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(state.overlay, Overlay::None);
    assert!(state.git.current.stash.review.is_none());
    assert_eq!(state.active_tab, Some(tab));
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.to_save_bytes(), b"draft local edits\n");
    assert_eq!(doc.cursors, cursors);
    assert!(doc.is_dirty() && doc.undo());
    assert_eq!(fs::read(path)?, b"local edits\n");
    assert_eq!(fs::read(b.join("- extra [1].txt"))?, b"collision\n");
    assert_eq!(fs::read(b.join(".git/index"))?, index);
    assert_eq!(git(&b, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&b, &["stash", "list", "--format=%H"]), stash);
    Ok(())
}

#[test]
fn stash_view_rejects_reordered_entries_and_cancels_on_repository_switch() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, a, b) = setup(tmp.path())?;
    let path = a.join("note.txt");
    fs::write(&path, "first\n")?;
    git(&a, &["stash", "push", "-m", "first"]);
    super::super::open(&mut state, &ctx, "git.stashApply");
    wait(&mut state);
    open(&mut state, &ctx, 0);
    visible(&mut state, &ctx, "Worktree · Modified · note.txt");
    fs::write(&path, "second\n")?;
    git(&a, &["stash", "push", "-m", "second"]);
    click(&mut state, &ctx, "Worktree · Modified · note.txt");
    visible(&mut state, &ctx, "Repository or stash changed. Refresh Stashes and choose again.");
    assert!(state.git.select(&b));
    frame(&mut state, &ctx, vec![]);
    assert_eq!(state.overlay, Overlay::None);
    assert!(ctx.data(|d| d.get_temp::<Handle>(id())).is_none());
    assert_eq!(fs::read(path)?, b"base\n");
    Ok(())
}

#[tokio::test]
async fn stash_view_bounds_text_and_never_opens_worktree_destinations() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = repository(tmp.path(), "files")?;
    fs::write(root.join("binary"), b"a\0b")?;
    fs::write(root.join("invalid"), [0xff])?;
    fs::write(root.join("large"), vec![b'x'; Snapshots::MAX_BYTES + 1])?;
    fs::write(root.join("pipe"), "regular in stash\n")?;
    fs::write(root.join("staged"), "same version\n")?;
    git(&root, &["add", "staged"]);
    git(&root, &["rm", "note.txt"]);
    git(&root, &["stash", "push", "-u", "-m", "limits"]);
    #[cfg(unix)]
    rustix::fs::mkfifoat(rustix::fs::CWD, root.join("pipe"), rustix::fs::Mode::RUSR)?;
    let book = Inventory::read(&root).await?;
    let files = source::files(&book, 0).await?;
    assert_eq!(files.rows.len(), 6);
    for file in files.rows {
        let result = file.compare(&book).await;
        let reason = match file.name.as_str() {
            "binary" => "binary",
            "invalid" => "UTF-8",
            "large" => "1 MiB",
            "pipe" | "staged" | "note.txt" => {
                result?;
                if file.name == "note.txt" {
                    assert_eq!(file.status(), "Deleted");
                } else if file.name == "staged" {
                    assert_eq!(file.version, "Worktree + index");
                }
                continue;
            }
            _ => panic!("unexpected path"),
        };
        let Err(error) = result else { panic!("accepted {}", file.name) };
        assert!(error.to_string().contains(reason), "{error:#}");
    }
    Ok(())
}
