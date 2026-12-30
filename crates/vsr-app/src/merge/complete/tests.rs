use super::*;
use crate::git_roots::stash::tests::{git, repository, wait};
use crate::merge::{self, Pick};
use egui::{Event, Key, Modifiers, RawInput};
use std::{fs, path::Path, time::Instant};

const NAME: &str = "δ [1] file.txt";

fn conflict(base: &Path) -> Result<(VsrAppState, Context, PathBuf, PathBuf)> {
    let other = repository(base, "left")?;
    let root = repository(base, "right")?;
    let write = |side: &str| -> Result<()> {
        fs::write(root.join(NAME), format!("\u{feff}title\n{side} 雪\n"))?;
        fs::write(root.join("note.txt"), format!("{side}\n"))?;
        git(&root, &["--literal-pathspecs", "add", "--", NAME, "note.txt"]);
        git(&root, &["commit", "-m", side]);
        Ok(())
    };
    write("original")?;
    git(&root, &["checkout", "-b", "topic"]);
    write("incoming")?;
    git(&root, &["checkout", "main"]);
    write("current")?;
    let result = std::process::Command::new("git")
        .current_dir(&root)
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
            "merge.conflictStyle=merge",
            "-c",
            "rerere.enabled=false",
            "merge",
            "--no-edit",
            "topic",
        ])
        .output()?;
    assert_eq!(result.status.code(), Some(1), "{}", String::from_utf8_lossy(&result.stderr));
    fs::write(root.join("prior.txt"), "staged\n")?;
    git(&root, &["add", "--", "prior.txt"]);
    fs::write(root.join("prior.txt"), "later\n")?;
    let paths =
        vsr_core::AppPaths::from_root_dirs(base.join("cfg"), base.join("data"), base.join("cache"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    // Load the conflict before attaching Git. Opening it afterwards schedules
    // a gutter diff which can still be mapping the file on Windows when the
    // fixture simulates an external edit. These tests exercise index review.
    let opened = state.open_file(&root.join(NAME)).unwrap();
    assert!(state.activate_folders(
        vec![(other.clone(), "Left".into()), (root.clone(), "Right".into())],
        None
    ));
    wait(&mut state);
    state.git.select(&root);
    assert_eq!(state.git.current.root.as_ref(), Some(&root));
    assert_eq!(state.active_tab, Some(opened));
    state.overlay = Overlay::MergeEditor;
    let ctx = Context::default();
    ctx.style_mut(|s| s.animation_time = 0.);
    Ok((state, ctx, other, root))
}

fn wait_completion(session: &mut Session, state: &mut VsrAppState, ctx: &Context) -> bool {
    let deadline = Instant::now() + Duration::from_secs(32);
    while session.completion.pending.is_some() {
        if session.poll_completion(state, ctx) {
            return true;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

fn review(session: &mut Session, state: &mut VsrAppState, ctx: &Context) {
    session.start_completion(state, ctx, false);
    assert!(!wait_completion(session, state, ctx));
    assert!(session.completion.review.is_some(), "{:?}", session.completion.error);
}

fn frame(state: &mut VsrAppState, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024., 720.));
    ctx.run(RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
        crate::ui::overlays::show(state, ctx);
    })
}

fn click(state: &mut VsrAppState, ctx: &Context, label: &str) {
    frame(state, ctx, vec![]);
    let out = frame(state, ctx, vec![]);
    let pos = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                let center = t.visual_bounding_rect().center();
                assert!(s.clip_rect.contains(center), "clipped {label}");
                Some(center)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {label}"));
    frame(state, ctx, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        frame(
            state,
            ctx,
            vec![Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
}

#[test]
fn complete_merge_reviews_saved_result_then_stages_only_the_selected_path() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, other, root) = conflict(tmp.path())?;
    let index = || fs::read(root.join(".git/index")).unwrap();
    let initial = index();
    let head = git(&root, &["rev-parse", "HEAD"]);
    let incoming = fs::read(root.join(".git/MERGE_HEAD"))?;
    let untouched = || git(&root, &["ls-files", "-s", "--", "note.txt", "prior.txt"]);
    let rest = untouched();
    assert_eq!(rest.lines().count(), 4);
    let path = root.join(NAME);
    let before = fs::read(&path)?;
    let handle = || ctx.data(|d| d.get_temp::<merge::Handle>(merge::id()).unwrap());
    click(&mut state, &ctx, "Include Incoming");
    click(&mut state, &ctx, "Apply Resolution");
    assert!(state.active_doc().unwrap().is_dirty());
    assert!(handle().lock().unwrap().available(&state).is_err());
    assert_eq!(fs::read(&path)?, before);
    assert_eq!(index(), initial);
    click(&mut state, &ctx, "Save Result");
    wait(&mut state);
    let saved = "\u{feff}title\ncurrent 雪\nincoming 雪\n";
    assert_eq!(fs::read_to_string(&path)?, saved);
    assert_eq!(state.overlay, Overlay::MergeEditor);
    let saved_index = index();
    assert_eq!(git(&root, &["ls-files", "-u"]).lines().count(), 6);
    click(&mut state, &ctx, "Complete Merge…");
    let editor = handle();
    {
        let mut session = editor.lock().unwrap();
        assert!(!wait_completion(&mut session, &mut state, &ctx));
        assert!(session.completion.review.is_some(), "{:?}", session.completion.error);
    }
    assert_eq!(index(), saved_index);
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
    assert!(!editor.lock().unwrap().completion.active());
    assert_eq!(state.overlay, Overlay::MergeEditor);
    assert_eq!(index(), saved_index);
    review(&mut editor.lock().unwrap(), &mut state, &ctx);
    click(&mut state, &ctx, "Stage Resolution");
    let deadline = Instant::now() + Duration::from_secs(32);
    while state.overlay == Overlay::MergeEditor {
        let session = editor.lock().unwrap();
        assert!(session.completion.pending.is_some(), "{:?}", session.completion.error);
        drop(session);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
        frame(&mut state, &ctx, vec![]);
    }
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(git(&root, &["show", &format!(":{NAME}")]), saved.trim_end());
    assert_eq!(untouched(), rest);
    assert_eq!(fs::read_to_string(root.join("prior.txt"))?, "later\n");
    assert_eq!(fs::read_to_string(other.join("note.txt"))?, "base\n");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(root.join(".git/MERGE_HEAD"))?, incoming);
    assert_eq!(fs::read_to_string(&path)?, saved);
    assert!(state.active_doc().unwrap().history.can_undo());
    let status = &state.git.current.snapshot.status;
    assert!(status.conflicted.iter().all(|e| e.path != NAME));
    assert!(status.staged.iter().any(|e| e.path == NAME));
    Ok(())
}

#[test]
fn complete_merge_refuses_stale_disk_index_root_and_late_approval() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, other, root) = conflict(tmp.path())?;
    let mut session = Session::new(&state).unwrap();
    assert!(session.available(&state).is_err());
    session.choose(Pick::Incoming);
    assert!(session.apply(&mut state));
    assert!(session.finish(&mut state));
    wait(&mut state);
    let path = root.join(NAME);
    let saved = fs::read(&path)?;
    let index = || fs::read(root.join(".git/index")).unwrap();
    let initial = index();
    review(&mut session, &mut state, &ctx);
    assert!(state.git.select(&other));
    session.start_completion(&state, &ctx, true);
    assert!(!session.completion.active());
    assert!(state.git.select(&root));
    assert_eq!(index(), initial);
    review(&mut session, &mut state, &ctx);
    fs::write(&path, "outside edit\n")?;
    session.start_completion(&state, &ctx, true);
    assert!(!wait_completion(&mut session, &mut state, &ctx));
    assert!(session.completion.error.is_some());
    assert_eq!(index(), initial);
    assert_eq!(fs::read_to_string(&path)?, "outside edit\n");
    fs::write(&path, &saved)?;
    review(&mut session, &mut state, &ctx);
    fs::write(root.join("another.txt"), "added\n")?;
    git(&root, &["add", "--", "another.txt"]);
    let changed = index();
    assert_ne!(initial, changed);
    session.start_completion(&state, &ctx, true);
    assert!(!wait_completion(&mut session, &mut state, &ctx));
    assert!(session.completion.error.is_some());
    assert_eq!(index(), changed);
    review(&mut session, &mut state, &ctx);
    let (_, review) = session.completion.review.as_ref().unwrap();
    let prepared = state.runtime.block_on(review.prepare())?;
    let marker = root.join(".git/MERGE_HEAD");
    let incoming = fs::read(&marker)?;
    fs::write(&marker, format!("{}\n", git(&root, &["rev-parse", "HEAD"])))?;
    assert!(review.install(prepared, &mut state.git.current).is_err());
    assert_eq!(index(), changed);
    fs::write(&marker, incoming)?;
    let prepared = state.runtime.block_on(review.prepare())?;
    fs::write(root.join(".git/index.lock"), "busy")?;
    assert!(review.install(prepared, &mut state.git.current).is_err());
    assert_eq!(fs::read_to_string(root.join(".git/index.lock"))?, "busy");
    assert_eq!(index(), changed);
    state.active_doc_mut().unwrap().insert_text("unsaved ");
    session.start_completion(&state, &ctx, true);
    assert!(!session.completion.active());
    assert!(state.active_doc().unwrap().is_dirty());
    assert_eq!(fs::read(&path)?, saved);
    Ok(())
}

#[test]
fn complete_merge_rechecks_attributes_and_rejects_replaced_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, _, root) = conflict(tmp.path())?;
    let path = root.join(NAME);
    let mut session = Session::new(&state).unwrap();
    assert!(session.apply(&mut state));
    assert!(session.finish(&mut state));
    wait(&mut state);
    let initial = fs::read(root.join(".git/index"))?;
    review(&mut session, &mut state, &ctx);
    let (_, resolution) = session.completion.review.as_ref().unwrap();
    let prepared = state.runtime.block_on(resolution.prepare())?;
    let saved = fs::read(&path)?;
    let replacement = tempfile::NamedTempFile::new_in(&root)?;
    fs::write(replacement.path(), &saved)?;
    // The review holds the old file open to retain its identity. Windows
    // permits renaming it but can deny replacing that open destination.
    // Move the old entry aside so both identities exist during validation.
    fs::rename(&path, tmp.path().join("before-replacement.txt"))?;
    replacement.persist(&path)?;
    assert!(resolution.install(prepared, &mut state.git.current).is_err());
    session.completion.cancel();
    review(&mut session, &mut state, &ctx);
    let (_, resolution) = session.completion.review.as_ref().unwrap();
    let prepared = state.runtime.block_on(resolution.prepare())?;
    fs::write(root.join(".gitattributes"), "*.txt filter=blocked\n")?;
    assert!(resolution.install(prepared, &mut state.git.current).is_err());
    assert!(state.runtime.block_on(resolution.prepare()).is_err());
    session.completion.cancel();
    session.start_completion(&state, &ctx, false);
    assert!(!wait_completion(&mut session, &mut state, &ctx));
    assert!(session.completion.error.as_deref().is_some_and(|s| s.contains("filter")));
    assert_eq!(fs::read(root.join(".git/index"))?, initial);
    assert_eq!(fs::read(&path)?, saved);
    Ok(())
}

#[test]
fn complete_merge_window_close_revokes_a_prepared_crlf_resolution() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx, _, root) = conflict(tmp.path())?;
    let path = root.join(NAME);
    git(&root, &["config", "--local", "core.autocrlf", "true"]);
    let saved = "\u{feff}title\r\ncurrent 雪\r\n";
    fs::write(&path, saved)?;
    assert!(state.check_file_conflict(&path));
    assert!(state.reload_clean_buffer(&path));
    let mut session = Session::new(&state).unwrap();
    let index = fs::read(root.join(".git/index"))?;
    review(&mut session, &mut state, &ctx);
    assert!(session.completion.review.as_ref().unwrap().1.normalized());
    session.start_completion(&state, &ctx, true);
    // Place a real, fully prepared reply in the modal's inbox and close the
    // native window before another frame has a chance to install the index.
    let pending = session.completion.pending.take().unwrap();
    let ready = state.runtime.block_on(pending.rx)?.expect("approval failed");
    assert!(matches!(ready, Outcome::Install(..)));
    let (tx, rx) = oneshot::channel();
    assert!(tx.send(Ok(ready)).is_ok());
    session.completion.pending = Some(Pending { target: pending.target, rx });
    let handle = Arc::new(std::sync::Mutex::new(session));
    ctx.data_mut(|d| d.insert_temp(merge::id(), handle.clone()));
    assert!(!merge::intercept_close(&ctx));
    assert!(!handle.lock().unwrap().completion.active());
    assert_eq!(fs::read(root.join(".git/index"))?, index);
    assert_eq!(fs::read_to_string(path)?, saved);
    assert!(state.git.current.mutation.try_lock().is_ok());
    Ok(())
}
