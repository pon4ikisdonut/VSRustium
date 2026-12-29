use super::*;
use anyhow::Result;
use egui::{Event, RawInput, Rect};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use vsr_editor::TextBuffer;

const OLD: &str = "\u{feff}old 日\r\nsame\r\nend\r\n";

fn saved(root: &Path) -> Result<(VsrAppState, PathBuf)> {
    let path = root.canonicalize()?.join("space 日.txt");
    fs::write(&path, OLD)?;
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.new_untitled_tab();
    assert!(eligible(&state).is_err());
    state.open_file(&path).unwrap();
    assert!(eligible(&state).is_err());
    state.active_doc_mut().unwrap().select_all();
    state.active_doc_mut().unwrap().paste_text("new 🦀\r\nsame\r\nend");
    Ok((state, path))
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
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
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        frame(state, ctx, vec![]);
        match &handle.lock().unwrap().phase {
            Phase::Ready { .. } => break,
            Phase::Error(e) => panic!("{e}"),
            _ => {}
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    handle
}

#[test]
fn palette_navigation_and_escape_leave_disk_selection_and_undo_intact() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut state, path) = saved(temp.path())?;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let editor = state.active_doc_mut().unwrap();
    editor.set_selection(vsr_core::Position::new(0, 1), vsr_core::Position::new(1, 2));
    let cursors = editor.cursors.clone();
    let version = editor.version;
    crate::actions::open_overlay(&mut state, Overlay::CommandPalette);
    frame(&mut state, &ctx, vec![]);
    frame(&mut state, &ctx, vec![Event::Text("Compare Active File with Saved".into())]);
    frame(&mut state, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert!(matches!(state.overlay, Overlay::CompareSaved { .. }));
    let handle = wait(&mut state, &ctx);
    let output = frame(&mut state, &ctx, vec![]);
    for label in ["Next", "Close", "Change 1 of 2", "old 日", "new 🦀"] {
        let visible = output.shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label
                && s.clip_rect.contains(t.visual_bounding_rect().center()))
        });
        assert!(visible, "missing or clipped {label}");
    }
    frame(&mut state, &ctx, vec![key(Key::F7, Modifiers::NONE)]);
    assert!(matches!(handle.lock().unwrap().phase, Phase::Ready { selected: 1, .. }));
    frame(&mut state, &ctx, vec![key(Key::F7, Modifiers::SHIFT)]);
    assert!(matches!(handle.lock().unwrap().phase, Phase::Ready { selected: 0, .. }));
    frame(&mut state, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
    assert_eq!(state.overlay, Overlay::None);
    assert!(state.editor_focused);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.version, version);
    assert_eq!(doc.cursors, cursors);
    assert!(doc.is_dirty() && doc.undo());
    assert_eq!(doc.to_save_bytes(), OLD.as_bytes());
    assert_eq!(fs::read_to_string(path)?, OLD);
    Ok(())
}

#[test]
fn navigation_between_uneven_changes_keeps_controls_in_place() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut state, _) = saved(temp.path())?;
    let doc = state.active_doc_mut().unwrap();
    doc.select_all();
    doc.paste_text("one\r\nsame\r\nnew\r\nmore\r\nlast\r\n");
    let ctx = Context::default();
    open(&mut state, &ctx);
    let handle = wait(&mut state, &ctx);
    {
        let view = handle.lock().unwrap();
        let Phase::Ready { diff, .. } = &view.phase else { panic!() };
        assert_eq!(diff.changes.len(), 2);
        assert!(diff.rows(0).len() < diff.rows(1).len());
        assert_eq!(diff.max_rows, diff.rows(1).len());
    }
    let positions = |state: &mut VsrAppState| {
        // Allow the centered area to use the previous frame's measured size.
        frame(state, &ctx, vec![]);
        let output = frame(state, &ctx, vec![]);
        ["Close", "Next", "Refresh"].map(|label| {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos),
                    _ => None,
                })
                .unwrap()
        })
    };
    let initial = positions(&mut state);
    for (modifiers, expected) in [(Modifiers::NONE, 1), (Modifiers::SHIFT, 0)] {
        frame(&mut state, &ctx, vec![key(Key::F7, modifiers)]);
        assert_eq!(initial, positions(&mut state));
        assert!(
            matches!(handle.lock().unwrap().phase, Phase::Ready { selected, .. } if selected == expected)
        );
    }
    Ok(())
}

#[test]
fn external_changes_are_compared_without_adopting_a_new_baseline() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut state, path) = saved(temp.path())?;
    let ctx = Context::default();
    let baseline = state.file_snapshots[&path];
    fs::write(&path, "external\n")?;
    assert!(state.check_file_conflict(&path));
    open(&mut state, &ctx);
    let handle = wait(&mut state, &ctx);
    {
        let view = handle.lock().unwrap();
        let Phase::Ready { diff, .. } = &view.phase else { panic!() };
        assert!(diff.external);
        assert_eq!(diff.rows(0).row(0).2, "external\n");
    }
    assert_eq!(state.file_snapshots[&path], baseline);
    assert!(matches!(state.conflict_state(&path), Some(ConflictState::Modified(_))));
    fs::write(&path, "external2\n")?;
    assert!(state.check_file_conflict(&path));
    frame(&mut state, &ctx, vec![]);
    assert!(matches!(handle.lock().unwrap().phase, Phase::Error(_)));
    open(&mut state, &ctx);
    state.active_doc_mut().unwrap().insert_text("x");
    frame(&mut state, &ctx, vec![]);
    let stale = ctx.data(|d| d.get_temp::<Handle>(id())).unwrap();
    assert!(matches!(stale.lock().unwrap().phase, Phase::Error(_)));
    open(&mut state, &ctx);
    state.new_untitled_tab();
    frame(&mut state, &ctx, vec![]);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(fs::read_to_string(path)?, "external2\n");
    Ok(())
}

#[test]
fn comparison_keeps_bom_unicode_eols_blank_and_missing_final_lines() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().canonicalize()?.join("input");
    let compare = |old: &str, new: &str| {
        fs::write(&path, old)?;
        diff::load(
            &path,
            FileSnapshot::from_bytes(old.as_bytes(), 0),
            TextBuffer::from_text(new),
            EncodingInfo::Utf8,
        )
    };
    let bom = compare(OLD, &OLD[3..])?;
    assert!(bom.changes.is_empty() && !bom.external);
    assert_ne!(bom.disk.encoding, bom.buffer.encoding);
    let changes = compare("α\r\nsame\u{2028}β\n\n", "α\nsame\u{2028}β")?;
    assert_eq!(
        changes.changes,
        [diff::Change { old: 0..1, new: 0..1 }, diff::Change { old: 2..4, new: 2..3 }]
    );
    assert_eq!(changes.rows(0).row(0), (Some(0), None, "α\r\n"));
    assert_eq!(changes.rows(0).row(1), (None, Some(0), "α\n"));
    assert_eq!(changes.rows(0).row(2), (Some(1), Some(1), "same\u{2028}"));
    assert_eq!(changes.rows(1).row(3), (None, Some(2), "β"));
    assert_eq!(display_line("x  \r\n"), ("x··".into(), "CRLF"));
    assert_eq!(display_line("β").1, "EOF");
    assert!(display_line("a\u{202e}b\n").0.contains("\\u{202e}"));
    assert_eq!(compare("", "\n")?.rows(0).row(0), (None, Some(0), "\n"));
    assert_eq!(compare("\n", "")?.rows(0).row(0), (Some(0), None, "\n"));
    Ok(())
}

#[test]
fn limits_invalid_data_and_large_change_fallback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let path = root.join("input");
    let read = |path: &Path| {
        diff::load(
            path,
            FileSnapshot::from_bytes(&[], 0),
            TextBuffer::from_text(&"b\n".repeat(1100)),
            EncodingInfo::Utf8,
        )
    };
    assert!(read(&path).is_err());
    fs::write(&path, "a\n".repeat(1100))?;
    let result = read(&path)?;
    assert!(result.approximate);
    assert_eq!(result.changes.len(), 1);
    assert_eq!(result.rows(0).len(), 2200);
    #[cfg(unix)]
    {
        let link = root.join("link");
        std::os::unix::fs::symlink(&path, &link)?;
        assert!(read(&link).is_err());
    }
    for bad in [
        vec![0xff],
        vec![0],
        vec![b'\n'; 20_001],
        vec![b'a'; 4097],
        vec![b'a'; diff::MAX_BYTES + 1],
    ] {
        fs::write(&path, bad)?;
        assert!(read(&path).is_err());
    }
    Ok(())
}
