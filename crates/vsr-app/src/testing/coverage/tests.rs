mod measured;

use super::*;
use crate::testing::Explorer;
use std::{fs, time::Duration};

fn fixture() -> Result<(tempfile::TempDir, PathBuf)> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("sample project");
    fs::create_dir_all(root.join("coverage"))?;
    for name in ["a.txt", "b file.txt", "empty.txt"] {
        fs::write(root.join(name), "first\nsecond\nthird\nfourth\n")?;
    }
    Ok((dir, root.canonicalize()?))
}

fn app(root: &Path) -> Result<VsrAppState> {
    let profile = root.parent().unwrap().join("profile");
    let paths = vsr_core::AppPaths::from_root_dirs(
        profile.join("config"),
        profile.join("data"),
        profile.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.workspace_root = Some(root.to_owned());
    Ok(state)
}

#[test]
fn distinct_lines_merge_across_suites_and_files_sort_by_misses() -> Result<()> {
    let (_dir, root) = fixture()?;
    let source = root.join("a.txt");
    let absolute = crate::tasks::variables::command_path(&source).unwrap();
    let report = root.join(DEFAULT_REPORT);
    let data = format!(
        "\u{feff}TN:first
SF:{absolute}
DA:1,0,c0ffee
DA:2,3
LF:2
LH:1
end_of_record
TN:second
SF:./a.txt
DA:1,7
DA:1,0
end_of_record
SF:b file.txt
DA:4,0
DA:1,0
DA:2,1
BRDA:1,0,1,-
end_of_record
SF:empty.txt
end_of_record
"
    );
    fs::write(&report, data.replace('\n', "\r\n"))?;
    let result = read(&root, &report, || false)?;
    assert_eq!(result.name, Path::new(DEFAULT_REPORT));
    assert_eq!((result.total, result.missed), (5, 2));
    assert_eq!((result.complete, result.unmeasured), (1, 1));
    assert_eq!(result.files.len(), 2);
    assert_eq!(result.files[0].relative, Path::new("a.txt"));
    assert_eq!(result.files[0].total, 2);
    assert!(result.files[0].missed.is_empty());
    assert_eq!(result.files[1].missed, [1, 4]);
    assert_eq!(result.by_missed, [1, 0]);
    assert_eq!(percent(3, 1), "66.6%");
    assert_eq!(percent(100_000, 1), "99.9%");
    assert!(read(&root, &report, || true).is_err());
    Ok(())
}

#[test]
fn rejects_incomplete_unmeasured_malformed_and_oversize_input() -> Result<()> {
    let (_dir, root) = fixture()?;
    let report = root.join(DEFAULT_REPORT);
    for text in [
        "",
        "TN:only",
        "DA:1,1\nend_of_record",
        "SF:a.txt\nend_of_record",
        "SF:a.txt\nLF:9\nLH:9\nend_of_record",
        "SF:a.txt\nDA:1,1",
        "SF:a.txt\nDA:1,1\nSF:b file.txt\nend_of_record",
        "SF:missing.txt\nDA:1,1\nend_of_record",
        "SF:.\nDA:1,1\nend_of_record",
        "SF:a.txt\nDA:1,1\nLF:1\nLF:1\nend_of_record",
        "SF:a.txt\nDA:1,0\nLH:1\nend_of_record",
        "SF:a.txt\nDA:1,1\nLF:3\nend_of_record",
    ] {
        assert!(parse(&root, report.clone(), text, || false).is_err(), "{text:?}");
    }
    for value in [
        "0,2",
        "1",
        "1,-1",
        "-1,1",
        "1,2,3,4",
        "a,1",
        "1,0.4",
        "4294967296,1",
        "1,18446744073709551616",
        "1,1,",
        "1,+2",
    ] {
        let text = format!("SF:a.txt\nDA:{value}\nend_of_record");
        assert!(parse(&root, report.clone(), &text, || false).is_err(), "{value}");
    }
    fs::write(&report, [0xff])?;
    assert!(read(&root, &report, || false).is_err());
    File::create(&report)?.set_len(MAX_BYTES + 1)?;
    assert!(read(&root, &report, || false).is_err());
    assert!(local_file(&root, Path::new(&"x".repeat(MAX_PATH + 1))).is_err());
    Ok(())
}

#[test]
fn report_and_all_sources_must_be_local_regular_files() -> Result<()> {
    let (dir, root) = fixture()?;
    let outside = dir.path().join("outside.txt");
    let report = root.join(DEFAULT_REPORT);
    let valid = "SF:a.txt\nDA:1,1\nend_of_record\n";
    fs::write(&outside, valid)?;
    assert!(read(&root, &outside, || false).is_err());
    for path in ["../outside.txt", outside.to_str().unwrap(), "coverage/../a.txt"] {
        fs::write(&report, format!("{valid}SF:{path}\nDA:2,1\nend_of_record"))?;
        assert!(read(&root, &report, || false).is_err(), "{path}");
    }
    #[cfg(windows)]
    {
        assert!(local_file(&root, Path::new("a.txt:hidden")).is_err());
        let result = std::os::windows::fs::symlink_dir(dir.path(), root.join("linked"));
        if result.as_ref().is_err_and(|e| {
            e.raw_os_error() == Some(1314) || e.kind() == std::io::ErrorKind::PermissionDenied
        }) {
            return Ok(()); // Creating symbolic links can require Developer Mode.
        }
        result?;
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path(), root.join("linked"))?;
    assert!(read(&root, Path::new("linked/outside.txt"), || false).is_err());
    fs::write(&report, "SF:linked/outside.txt\nDA:1,1\nend_of_record")?;
    assert!(read(&root, &report, || false).is_err());
    Ok(())
}

#[test]
fn switching_folders_drops_pending_import_and_status() -> Result<()> {
    let (_dir, root) = fixture()?;
    let mut app = app(&root)?;
    let mut model = Explorer::new(root.clone());
    let ctx = Context::default();
    fs::write(root.join(DEFAULT_REPORT), "SF:a.txt\nDA:1,1\nend_of_record")?;
    model.coverage.import(&app, &ctx, &root, DEFAULT_REPORT.into());
    assert!(model.coverage.pending.is_some());
    app.workspace_root = Some(root.join("coverage"));
    model.poll(&mut app);
    assert!(model.coverage.pending.is_none() && model.coverage.report.is_none());
    model.coverage.import(&app, &ctx, &root, DEFAULT_REPORT.into());
    assert!(model.coverage.pending.is_none(), "cannot start a stale import");
    model.coverage.error = Some("from previous folder".into());
    app.workspace_root = None;
    model.poll(&mut app);
    assert!(model.coverage.error.is_none());
    Ok(())
}

#[test]
fn real_python_lcov_when_requested() -> Result<()> {
    let Some(python) = std::env::var_os("VSRUSTIUM_TEST_COVERAGE_PYTHON") else { return Ok(()) };
    let (_dir, root) = fixture()?;
    fs::create_dir(root.join("src"))?;
    fs::write(
        root.join("src/sample.py"),
        "def choose(v):\n    if v:\n        return 'yes'\n    return 'no'\n\nchoose(True)\n",
    )?;
    fs::write(root.join("src/empty.py"), "# no executable lines\n")?;
    // coverage.py compares the current directory with source paths and can
    // report zero hits for a Windows device-prefixed working directory.
    let cwd = PathBuf::from(crate::tasks::variables::command_path(&root).unwrap().as_ref());
    for args in
        [&["run", "--branch", "--source=src", "src/sample.py"][..], &["lcov", "-o", DEFAULT_REPORT]]
    {
        let output = std::process::Command::new(&python)
            .current_dir(&cwd)
            .args(["-I", "-m", "coverage"])
            .args(args)
            .env("COVERAGE_FILE", cwd.join(".coverage"))
            .output()?;
        assert!(output.status.success(), "{output:?}");
    }
    let report = read(&root, Path::new(DEFAULT_REPORT), || false)?;
    assert_eq!(report.files.len(), 1);
    assert_eq!(report.files[0].relative, Path::new("src/sample.py"));
    assert_eq!(report.files[0].missed, [4]);
    assert_eq!((report.total, report.missed), (5, 1));
    Ok(())
}

#[test]
fn narrow_sidebar_opens_specific_missed_line_without_trusting_or_running_code() -> Result<()> {
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use std::sync::{Arc, Mutex};
    let (_dir, root) = fixture()?;
    fs::write(
        root.join(DEFAULT_REPORT),
        "SF:a.txt\nDA:1,0\nDA:2,2\nDA:4,0\nend_of_record\nSF:b file.txt\nDA:1,1\nend_of_record\n",
    )?;
    let mut app = app(&root)?;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    ctx.style_mut(|style| style.animation_time = 0.0);
    let stored = Arc::new(Mutex::new(Explorer::new(root.clone())));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    let frame = |app: &mut VsrAppState, events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(768., 880.))),
            events,
            ..RawInput::default()
        };
        ctx.run(input, |ctx| {
            egui::SidePanel::left("narrow")
                .frame(egui::Frame::NONE)
                .exact_width(210.)
                .show(ctx, |ui| crate::testing::sidebar(app, ui));
        })
    };
    let click = |app: &mut VsrAppState, label: &str| {
        frame(app, Vec::new());
        let output = frame(app, Vec::new());
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let center = t.visual_bounding_rect().center();
                    assert!(
                        shape.clip_rect.contains(center) && center.x < 210.,
                        "Clipped control {label}"
                    );
                    Some(center)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing coverage control {label}"));
        for pressed in [true, false] {
            frame(
                app,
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
    };
    click(&mut app, "Code Coverage");
    assert!(stored.lock().unwrap().coverage.pending.is_none());
    click(&mut app, "Load LCOV");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while stored.lock().unwrap().coverage.pending.is_some() {
        assert!(std::time::Instant::now() < deadline);
        crate::testing::poll(&mut app, &ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    {
        let model = stored.lock().unwrap();
        assert!(model.coverage.report.is_some(), "{:?}", model.coverage.error);
        assert!(!model.trusted && model.pending.is_none() && model.history.is_empty());
    }
    click(&mut app, "Lowest %");
    assert_eq!(stored.lock().unwrap().coverage.order, FileOrder::LowestRate);
    click(&mut app, "Path");
    assert_eq!(stored.lock().unwrap().coverage.order, FileOrder::Path);
    click(&mut app, "Line 4");
    let doc = app.active_doc().unwrap();
    assert_eq!(doc.path.as_ref(), Some(&root.join("a.txt")));
    assert_eq!(doc.cursor_position().line, 3);
    let lines = editor_coverage(&app, doc, &ctx).expect("matching editor coverage");
    assert_eq!(
        (0..4).map(|row| lines.at(row)).collect::<Vec<_>>(),
        [Some(false), Some(true), None, Some(false)]
    );
    click(&mut app, "Show in editor");
    assert!(editor_coverage(&app, app.active_doc().unwrap(), &ctx).is_none());
    crate::actions::execute_command(&mut app, &ctx, "testing.coverage.goToNextMissedLine");
    assert_eq!(app.active_doc().unwrap().cursor_position().line, 0);
    crate::actions::execute_command(&mut app, &ctx, "testing.coverage.goToPreviousMissedLine");
    assert_eq!(app.active_doc().unwrap().cursor_position().line, 3);
    app.navigate_history(crate::state::navigation::BACK, &ctx);
    assert_eq!(app.active_doc().unwrap().cursor_position().line, 0);
    click(&mut app, "Show in editor");
    assert!(editor_coverage(&app, app.active_doc().unwrap(), &ctx).is_some());
    click(&mut app, "Clear");
    assert!(stored.lock().unwrap().coverage.report.is_none());
    assert!(editor_coverage(&app, app.active_doc().unwrap(), &ctx).is_none());
    assert!(!stored.lock().unwrap().trusted);
    Ok(())
}

#[test]
fn editor_coverage_rejects_stale_conflicted_or_out_of_range_data() -> Result<()> {
    use crate::state::ConflictState;
    use std::sync::Mutex;
    let (_dir, root) = fixture()?;
    let file = root.join("a.txt");
    let report = root.join(DEFAULT_REPORT);
    fs::write(&report, "SF:a.txt\nDA:1,0\nDA:2,2\nDA:4,0\nend_of_record\n")?;
    let mut state = app(&root)?;
    state.open_file(&file).unwrap();
    let ctx = Context::default();
    let stored = Arc::new(Mutex::new(Explorer::new(root.clone())));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    let lookup = |app: &VsrAppState| editor_coverage(app, app.active_doc().unwrap(), &ctx);
    assert!(lookup(&state).is_none());
    stored.lock().unwrap().coverage.report = Some(read(&root, &report, || false)?);
    let view = lookup(&state).expect("saved coverage");
    assert_eq!(view.at(1), Some(true));
    assert_eq!(view.at(usize::MAX), None);
    state.active_doc_mut().unwrap().insert_text("draft");
    let caret = state.active_doc().unwrap().cursor_position();
    visit_missed(&mut state, &ctx, true);
    assert_eq!(state.active_doc().unwrap().cursor_position(), caret);
    assert!(lookup(&state).is_none());
    assert!(state.active_doc_mut().unwrap().undo());
    assert!(lookup(&state).is_some());
    state.conflict_states.insert(file.clone(), ConflictState::Deleted);
    assert!(lookup(&state).is_none());
    state.conflict_states.remove(&file);
    let saved = state.file_snapshots[&file];
    state.file_snapshots.get_mut(&file).unwrap().mtime_unix_nanos += 1;
    assert!(lookup(&state).is_none());
    state.file_snapshots.insert(file.clone(), saved);
    state.file_snapshots.get_mut(&file).unwrap().size += 1;
    assert!(lookup(&state).is_none());
    state.file_snapshots.insert(file.clone(), saved);
    let old = std::time::UNIX_EPOCH + Duration::from_secs(30);
    File::options().write(true).open(&report)?.set_modified(old)?;
    stored.lock().unwrap().coverage.report = Some(read(&root, &report, || false)?);
    assert!(lookup(&state).is_none(), "source newer than report");
    fs::write(&report, "SF:a.txt\nDA:1,1\nDA:99,0\nend_of_record\n")?;
    stored.lock().unwrap().coverage.report = Some(read(&root, &report, || false)?);
    assert!(lookup(&state).is_none(), "line 99 cannot exist here");
    stored.lock().unwrap().coverage.report =
        Some(parse(&root, report, "SF:a.txt\nDA:2,1\nend_of_record\n", || false)?);
    assert_eq!(lookup(&state).unwrap().at(1), Some(true));
    let caret = state.active_doc().unwrap().cursor_position();
    visit_missed(&mut state, &ctx, true);
    assert_eq!(state.active_doc().unwrap().cursor_position(), caret);
    stored.lock().unwrap().root = root.join("other");
    assert!(lookup(&state).is_none());
    assert_eq!(fs::read(&file)?, b"first\nsecond\nthird\nfourth\n");
    Ok(())
}

#[test]
fn checked_sources_and_reports_reject_replacement_during_read() -> Result<()> {
    let (_dir, root) = fixture()?;
    for name in ["a.txt", DEFAULT_REPORT] {
        let path = root.join(name);
        let other = path.with_extension("other");
        fs::write(&path, "abc")?;
        fs::write(&other, "def")?;
        let (checked, before) = inspect_local(&root, &path)?;
        File::options().write(true).open(&other)?.set_modified(before.modified()?)?;
        let file = open_checked(&checked, &before)?;
        // Windows permits a rename of an open file but not replacing it in place.
        fs::rename(&path, path.with_extension("old"))?;
        fs::rename(&other, &path)?;
        let mut stale = String::new();
        (&file).read_to_string(&mut stale)?;
        assert_eq!(stale, "abc");
        assert!(verify_file(&checked, &before, &file).is_err());
        #[cfg(unix)]
        assert!(open_checked(&checked, &before).is_err());
        let (current, meta) = inspect_local(&root, &path)?;
        assert_eq!(read_checked(&current, &meta, 3, "too large")?, b"def");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn checked_sources_and_reports_reject_links_and_pipes_after_validation() -> Result<()> {
    let (_dir, root) = fixture()?;
    for name in ["a.txt", DEFAULT_REPORT] {
        let path = root.join(name);
        fs::write(&path, "")?;
        let (checked, before) = inspect_local(&root, &path)?;
        open_checked(&checked, &before)?;
        fs::remove_file(&path)?;
        std::os::unix::fs::symlink(root.join("b file.txt"), &path)?;
        assert!(open_checked(&checked, &before).is_err());
        fs::remove_file(&path)?;
        rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR)?;
        assert!(open_checked(&checked, &before).is_err());
    }
    Ok(())
}

#[test]
fn lowest_coverage_orders_by_fraction_then_path_not_absolute_count() -> Result<()> {
    let data = BTreeMap::from([
        ("a".into(), BTreeMap::from([(1, false), (2, true)])),
        ("b".into(), BTreeMap::from([(1, false), (2, false), (3, true), (4, true)])),
        ("c".into(), BTreeMap::from([(1, false)])),
        ("d".into(), BTreeMap::from([(1, true)])),
    ]);
    let report = assemble("fixture".into(), data, BTreeMap::new())?;
    assert_eq!(report.by_missed, [1, 0, 2, 3]);
    assert_eq!(report.by_rate, [2, 0, 1, 3]);
    Ok(())
}
