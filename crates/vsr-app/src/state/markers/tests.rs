use super::*;
use std::fs;
use vsr_core::{AppPaths, DiagnosticSeverity as Level, Position, Range};

fn setup(folder: &std::path::Path) -> anyhow::Result<(VsrAppState, Context, PathBuf)> {
    let paths =
        AppPaths::from_root_dirs(folder.join("config"), folder.join("data"), folder.join("cache"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let root = folder.canonicalize()?.join("work");
    fs::create_dir(&root)?;
    state.workspace_root = Some(root.clone());
    let ctx = Context::default();
    let _ = ctx.run(Default::default(), |_| {});
    Ok((state, ctx, root))
}

fn issue(row: usize, level: Level, message: &str) -> Diagnostic {
    Diagnostic::new(Range::new(Position::new(row, 1), Position::new(row, 3)), level, message)
}

fn finish(state: &mut VsrAppState, ctx: &Context) {
    let start = Instant::now();
    while state.markers.pending.is_some() {
        let _ = ctx.run(Default::default(), |ctx| poll(state, ctx));
        assert!(start.elapsed() < TIMEOUT, "problem jump did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn marker_navigation_orders_duplicate_ranges_retains_back_and_resets_after_edits(
) -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut state, ctx, _) = setup(temp.path())?;
    let tab = state.new_untitled_tab();
    let doc = state.active_doc_mut().unwrap();
    doc.insert_text("abc\r\n🍎мир\r\nthird\r\n");
    doc.set_cursor_position(Position::new(1, 2));
    doc.set_diagnostics(vec![
        issue(0, Level::Hint, "hidden"),
        issue(2, Level::Information, "last"),
        issue(1, Level::Warning, "second"),
        issue(1, Level::Error, "first"),
    ]);
    for (forward, label, index) in [
        (true, "first", 1),
        (true, "second", 2),
        (true, "last", 3),
        (true, "first", 1),
        (false, "last", 3),
    ] {
        navigate(&mut state, &ctx, forward, false);
        let (report, n, count, all) = details(&state).unwrap();
        assert_eq!((report.message.as_str(), n, count, all), (label, index, 3, false));
        assert_eq!(state.active_doc().unwrap().cursor_position(), report.range.start);
    }
    state.navigate_history(crate::state::navigation::BACK, &ctx);
    assert_eq!(state.active_tab, Some(tab));
    assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(1, 1));
    poll(&mut state, &ctx);
    assert!(details(&state).is_none());
    navigate(&mut state, &ctx, true, false);
    state.active_doc_mut().unwrap().insert_text("x");
    assert!(details(&state).is_none());
    assert!(state.active_doc_mut().unwrap().undo());
    assert!(details(&state).is_none());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "abc\r\n🍎мир\r\nthird\r\n");
    Ok(())
}

#[test]
fn marker_navigation_uses_the_open_buffer_and_skips_an_external_report() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut state, ctx, root) = setup(temp.path())?;
    let a = root.join("a.txt");
    let b = root.join("b with spaces.txt");
    let c = root.join("c.txt");
    fs::write(&a, "aaaa")?;
    fs::write(&b, "one\r\n🍎xyz\r\n")?;
    fs::write(&c, "ccc")?;
    let third = state.open_file(&c).unwrap();
    state.active_doc_mut().unwrap().insert_text("draft ");
    state.active_doc_mut().unwrap().set_diagnostics(vec![issue(0, Level::Error, "draft error")]);
    let first = state.open_file(&a).unwrap();
    for path in
        [root.join("../out.txt"), root.parent().unwrap().join("outside"), a, c.clone(), b.clone()]
    {
        state
            .workspace_diagnostics
            .insert(path, vec![issue(1, Level::Warning, "workspace warning")]);
    }
    navigate(&mut state, &ctx, true, false);
    assert_eq!(state.active_tab, Some(first));
    assert!(details(&state).is_none() && state.markers.pending.is_none());
    navigate(&mut state, &ctx, true, true);
    finish(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().path.as_ref(), Some(&b));
    assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(1, 1));
    assert_eq!(details(&state).unwrap().2, 2);
    navigate(&mut state, &ctx, true, false);
    assert_eq!(details(&state).unwrap().2, 1);
    assert_eq!(state.active_doc().unwrap().path.as_ref(), Some(&b));
    navigate(&mut state, &ctx, true, true);
    assert_eq!(state.active_tab, Some(third));
    assert_eq!(details(&state).unwrap().0.message, "draft error");
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft ccc");
    assert_eq!(fs::read(&c)?, b"ccc");
    assert_eq!(state.tabs.len(), 3);
    Ok(())
}

#[test]
fn marker_navigation_continues_after_an_unreadable_file_and_large_messages() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut state, ctx, root) = setup(temp.path())?;
    let origin = state.new_untitled_tab();
    let good = root.join("b.txt");
    fs::write(&good, "text")?;
    for path in [root.join("a.txt"), good.clone()] {
        state.workspace_diagnostics.insert(
            path,
            vec![
                issue(0, Level::Warning, &"x".repeat(65537)),
                issue(0, Level::Error, "valid report"),
            ],
        );
    }
    navigate(&mut state, &ctx, true, true);
    finish(&mut state, &ctx);
    assert_eq!(state.active_tab, Some(origin));
    assert!(details(&state).is_none());
    navigate(&mut state, &ctx, true, true);
    finish(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().path.as_ref(), Some(&good));
    assert_eq!(details(&state).unwrap().0.message, "valid report");
    assert_eq!(details(&state).unwrap().1, 2);
    Ok(())
}

#[test]
fn marker_navigation_drops_late_reads_after_input_or_new_reports() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut state, ctx, root) = setup(temp.path())?;
    let a = state.new_untitled_tab();
    let b = root.join("b.txt");
    fs::write(&b, "unchanged")?;
    state.workspace_diagnostics.insert(b.clone(), vec![issue(0, Level::Error, "before")]);
    navigate(&mut state, &ctx, true, true);
    assert!(state.markers.pending.is_some());
    state.workspace_diagnostics.get_mut(&b).unwrap()[0].message = "after".into();
    finish(&mut state, &ctx);
    assert_eq!(state.active_tab, Some(a));
    navigate(&mut state, &ctx, true, true);
    state.active_doc_mut().unwrap().insert_text("draft");
    finish(&mut state, &ctx);
    assert_eq!(state.active_tab, Some(a));
    navigate(&mut state, &ctx, true, true);
    let _ = ctx.run(
        egui::RawInput { events: vec![Event::Text("x".into())], ..Default::default() },
        |ctx| poll(&mut state, ctx),
    );
    assert!(state.markers.pending.is_none());
    assert_eq!(state.active_tab, Some(a));
    fs::write(&b, b"no\0text")?;
    navigate(&mut state, &ctx, true, true);
    finish(&mut state, &ctx);
    assert_eq!(state.tabs.len(), 1);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    Ok(())
}

#[cfg(unix)]
#[test]
fn marker_navigation_refuses_a_replaced_parent_folder() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut state, ctx, root) = setup(temp.path())?;
    let external = root.parent().unwrap().join("other");
    fs::create_dir(&external)?;
    fs::write(external.join("link.txt"), "not a project file")?;
    std::os::unix::fs::symlink(&external, root.join("src"))?;
    state.new_untitled_tab();
    state
        .workspace_diagnostics
        .insert(root.join("src/link.txt"), vec![issue(0, Level::Error, "error")]);
    navigate(&mut state, &ctx, true, true);
    finish(&mut state, &ctx);
    assert_eq!(state.tabs.len(), 1);
    assert!(details(&state).is_none());
    Ok(())
}
