use super::*;
use crate::state::PanelTab;
use crate::tasks::problems::{can_jump, owns};
use egui::{vec2, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
use vsr_core::{Diagnostic, DiagnosticSeverity, Position, Range};

/// Fixed commands only. Both write a diagnostic to stderr, then exit with a
/// compiler-style nonzero status, without invoking a compiler or any profile.
fn compiler() -> Value {
    #[cfg(unix)]
    let (program, args) = ("/bin/sh", json!(["-c",
        "echo 'unit.txt:2:3: warning: build warning'; echo 'unit.txt:2:4 - error TS2345: build failure' >&2; exit 7"
    ]));
    #[cfg(windows)]
    let (program, args) = ("cmd.exe", json!(["/d","/q","/c",
        "echo unit.txt:2:3: warning: build warning& echo unit.txt:2:4 - error TS2345: build failure 1>&2 & exit /b 7"
    ]));
    json!({
        "label":"compile",
        "type":"process",
        "command":program,
        "args":args,
        "problemMatcher":["$gcc","$tsc"]
    })
}

fn click_issue(f: &mut Fixture, message: &str) {
    crate::fonts::install_fonts(&f.ctx, None);
    f.state.active_panel_tab = PanelTab::Problems;
    f.state.panel_visible = true;
    let mut frame = |events| {
        f.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(750., 380.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| crate::ui::panel::show(&mut f.state, ui));
            },
        )
    };
    frame(vec![]);
    let rendered = frame(vec![]);
    let pos = rendered
        .shapes
        .iter()
        .find_map(|shape| {
            let egui::Shape::Text(text) = &shape.shape else { return None };
            (text.galley.text() == message).then(|| text.visual_bounding_rect().center())
        })
        .expect("The Problems panel should show the compiler message");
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

#[test]
fn approved_failing_pty_feeds_problems_on_the_selected_root_and_jumps_to_utf16_column() {
    let mut f = Fixture::new();
    f.state.terminal_last_size = (30, 120);
    let other = f.root.parent().unwrap().join("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("unit.txt"), "one\nwrong\n").unwrap();
    f.state.folders.insert(0, (other.clone(), "Other".into()));
    f.state.workspace_root = Some(other.clone());
    f.state.open_file(&other.join("unit.txt")).unwrap();
    let path = f.root.join("unit.txt");
    fs::write(&path, "\u{feff}one\r\n🦀abc\r\n").unwrap();
    f.write(compiler());
    let id = f.start();
    let other_id = f.unrelated_terminal();
    f.drain();
    let tab = f.state.terminal_manager.get(id).unwrap();
    assert_eq!(tab.session.exit_status().unwrap().exit_code, 7);
    assert_eq!(f.state.terminal_manager.active_id(), Some(other_id));
    assert!(!f.root.join("trace.txt").exists());
    assert!(!f.state.workspace_diagnostics.contains_key(&other.join("unit.txt")));
    let diags = f.state.workspace_diagnostics.get(&path).unwrap_or_else(|| {
        panic!(
            "No task problems. PTY: {:?}, toast: {:?}",
            tab.session.plain_text(),
            f.state.status_toast.as_ref().map(|toast| &toast.message)
        );
    });
    assert_eq!(diags.len(), 2, "{diags:?}");
    assert!(diags.iter().all(owns));
    assert_eq!(diags[0].severity, DiagnosticSeverity::Warning);
    assert_eq!(diags[1].code.as_deref(), Some("TS2345"));
    assert_eq!(diags[1].range.start, Position::new(1, 2));
    assert_eq!(f.state.total_diagnostics(), (1, 1));
    click_issue(&mut f, "build failure");
    let doc = f.state.active_doc().unwrap();
    assert_eq!(doc.path.as_ref(), Some(&path));
    assert_eq!(doc.cursor_position(), Position::new(1, 2));
    assert_eq!(doc.diagnostic_counts(), (1, 1));
    assert_eq!(f.state.total_diagnostics(), (1, 1));
    assert!(f.state.editor_focused);
    f.state.active_doc_mut().unwrap().insert_text("new edit");
    let _ = f.ctx.run(Default::default(), |ctx| poll(&mut f.state, ctx));
    assert!(f.state.active_doc().unwrap().diagnostics.is_empty());
    assert!(!f.state.workspace_diagnostics.contains_key(&path));
    f.state.terminal_manager.close_all();
}

fn multiline_compiler() -> (Value, Value) {
    #[cfg(unix)]
    let (program, args, retry) = ("/bin/sh",
        json!(["-c", "echo 'FILE unit.txt'; echo '1:2 warning W1 first issue'; echo '2:3 error E2 second issue'; exit 7"]),
        json!(["-c", "echo '1:2 error E3 no header'"]));
    #[cfg(windows)]
    let (program, args, retry) = ("cmd.exe",
        json!(["/d","/q","/c","echo FILE unit.txt& echo 1:2 warning W1 first issue& echo 2:3 error E2 second issue& exit /b 7"]),
        json!(["/d","/q","/c","echo 1:2 error E3 no header& exit /b 0"]));
    let task = json!({
        "label":"check","type":"process","command":program,"args":args,
        "problemMatcher":{"source":"lint","pattern":[
            {"regexp":r"^FILE (.+?)[ \t]*$","file":1},
            {"regexp":r"^([0-9]+):([0-9]+) (warning|error) ([A-Z][0-9]+) (.+)$",
                "line":1,"column":2,"severity":3,"code":4,"message":5,"loop":true}
        ]}
    });
    (task, retry)
}

#[test]
fn multiline_pty_loop_publishes_only_the_approved_step_and_clears_on_rerun() {
    let mut f = Fixture::new();
    f.state.terminal_last_size = (30, 120);
    let path = f.root.join("unit.txt");
    fs::write(&path, "first\nsecond\n").unwrap();
    let (mut task, retry) = multiline_compiler();
    f.write(task.clone());
    let id = f.start();
    let unrelated = f.unrelated_terminal();
    f.drain();
    assert_eq!(f.state.terminal_manager.active_id(), Some(unrelated));
    let tab = f.state.terminal_manager.get(id).unwrap();
    assert_eq!(tab.session.exit_status().unwrap().exit_code, 7);
    let list =
        f.state.workspace_diagnostics.get(&path).unwrap_or_else(|| {
            panic!("Missing multiline diagnostics: {:?}", tab.session.plain_text())
        });
    assert_eq!(list.len(), 2, "{list:?}");
    assert!(list.iter().all(owns));
    assert_eq!(list[0].severity, DiagnosticSeverity::Warning);
    assert_eq!(list[0].message, "first issue");
    assert_eq!(list[1].code.as_deref(), Some("E2"));
    assert_eq!(list[1].range.start, Position::new(1, 2));
    assert!(can_jump(&mut f.state, &path));
    task["args"] = retry;
    f.write(task);
    f.start();
    f.drain();
    assert!(!f.state.workspace_diagnostics.contains_key(&path));
    assert_eq!(f.trace(), ["last"]);
    f.state.terminal_manager.close_all();
}

#[test]
fn marker_navigation_rechecks_the_captured_task_before_opening_a_closed_file() {
    use crate::state::markers;
    let mut f = Fixture::new();
    let path = f.root.join("unit.txt");
    fs::write(&path, "one\ntwo!\n").unwrap();
    f.write(compiler());
    f.start();
    f.drain();
    assert_eq!(f.state.workspace_diagnostics[&path].len(), 2);
    let from = f.state.new_untitled_tab();
    let visit = |f: &mut Fixture| {
        markers::navigate(&mut f.state, &f.ctx, true, true);
        let start = std::time::Instant::now();
        loop {
            let _ = f.ctx.run(Default::default(), |ctx| markers::poll(&mut f.state, ctx));
            if markers::details(&f.state).is_some()
                || !f.state.workspace_diagnostics.contains_key(&path)
            {
                break;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(8),
                "No task navigation result"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    visit(&mut f);
    let tab = f.state.active_tab.unwrap();
    assert_ne!(from, tab);
    assert_eq!(f.state.active_doc().unwrap().path.as_ref(), Some(&path));
    assert!(owns(markers::details(&f.state).unwrap().0));
    f.state.close_tab(tab);
    f.state.select_tab(from);
    fs::write(&path, "different contents\n").unwrap();
    visit(&mut f);
    assert_eq!(f.state.active_tab, Some(from));
    assert_eq!(f.state.tabs.len(), 1);
    assert!(!f.state.workspace_diagnostics.contains_key(&path));
    f.state.terminal_manager.close_all();
}

#[test]
fn clean_rerun_replaces_only_task_markers_and_survives_language_server_batches() {
    let mut f = Fixture::new();
    let path = f.root.join("unit.txt");
    fs::write(&path, "one\ntwo!\n").unwrap();
    let diagnostic = |source: &str| {
        Diagnostic::new(Range::default(), DiagnosticSeverity::Information, "existing")
            .with_source(source)
    };
    let tests = diagnostic("VSRustium Test Explorer");
    let language = diagnostic("gcc");
    f.state.workspace_diagnostics.insert(path.clone(), vec![tests.clone(), language.clone()]);
    f.state.open_file(&path).unwrap();
    f.write(compiler());
    f.start();
    f.drain();
    let old = f.state.workspace_diagnostics.get(&path).unwrap();
    assert_eq!(old.len(), 4, "{old:?}");
    let next = crate::testing::merge_diagnostics(Some(old), vec![language.clone()]);
    assert_eq!(next.iter().filter(|item| owns(item)).count(), 2);
    assert!(next.contains(&tests));
    f.state.workspace_diagnostics.insert(path.clone(), next.clone());
    f.state.active_doc_mut().unwrap().set_diagnostics(next);
    let mut clean = marker("clean", 0);
    clean["problemMatcher"] = json!("$gcc");
    f.write(clean);
    f.start();
    f.drain();
    let expected = vec![language, tests];
    assert_eq!(f.state.workspace_diagnostics[&path], expected);
    assert_eq!(f.state.active_doc().unwrap().diagnostics, expected);
    assert_eq!(f.trace(), ["clean", "last"]);
    f.state.terminal_manager.close_all();
}

#[test]
fn changed_source_dirty_buffer_and_new_definition_never_receive_stale_markers() {
    let mut f = Fixture::new();
    let path = f.root.join("unit.txt");
    fs::write(&path, "one\ntwo!\n").unwrap();
    f.write(compiler());
    f.start();
    f.drain();
    assert!(f.state.workspace_diagnostics.contains_key(&path));
    fs::write(&path, "new text\n").unwrap();
    assert!(!can_jump(&mut f.state, &path));
    assert!(f.state.workspace_diagnostics.is_empty());
    assert!(f.state.tabs.is_empty());
    fs::write(&path, "one\nchanged again\n").unwrap();
    f.state.open_file(&path).unwrap();
    f.start();
    f.state.active_doc_mut().unwrap().insert_text("draft ");
    f.drain();
    assert!(f.state.workspace_diagnostics.is_empty());
    assert!(f.state.active_doc().unwrap().diagnostics.is_empty());
    f.state.active_doc_mut().unwrap().undo();
    f.start();
    f.write(marker("replacement", 0));
    f.drain();
    assert!(f.state.workspace_diagnostics.is_empty());
    assert!(!f.root.join("trace.txt").exists());
    f.state.terminal_manager.close_all();
}

#[test]
fn cancelling_after_compiler_exit_drops_the_pending_report_before_a_new_run() {
    check_cancelled_report(compiler());
}

#[test]
fn multiline_cancellation_drops_the_pending_report_before_a_new_run() {
    check_cancelled_report(multiline_compiler().0);
}

fn check_cancelled_report(task: Value) {
    let mut f = Fixture::new();
    let path = f.root.join("unit.txt");
    fs::write(&path, "one\ntwo!\n").unwrap();
    f.write(task);
    let id = f.start();
    let deadline = Instant::now() + Duration::from_secs(12);
    while f.state.terminal_manager.get(id).unwrap().session.exit_status().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    // The first post-exit poll can only start the worker or wait for PTY EOF.
    let _ = f.ctx.run(Default::default(), |ctx| {
        if f.state.task_runner.busy() {
            poll(&mut f.state, ctx);
            assert!(f.state.task_runner.busy());
            terminate(&mut f.state);
        }
    });
    f.write(marker("fresh", 0));
    f.start();
    f.drain();
    assert!(!f.state.workspace_diagnostics.contains_key(&path));
    assert_eq!(f.trace(), ["fresh", "last"]);
    f.state.terminal_manager.close_all();
}

#[test]
fn live_gcc_colored_stderr_and_successful_rebuild_update_problems() {
    if std::env::var("VSRUSTIUM_TEST_GCC").as_deref() != Ok("1") {
        return;
    }
    let mut f = Fixture::new();
    f.state.terminal_last_size = (36, 180);
    let file = f.root.join("changed input.c");
    fs::write(&file, "int count;\n#error CHECK_BUILD_PANEL\n").unwrap();
    f.write(json!({
        "label":"check c", "type":"process", "command":"gcc",
        "args":["-fsyntax-only", "-fdiagnostics-color=always", "-fmessage-length=0", "changed input.c"],
        "options": {"env":{"LC_ALL":"C"}},
        "problemMatcher":"$gcc"
    }));
    let id = f.start();
    f.drain();
    assert_ne!(
        f.state.terminal_manager.get(id).unwrap().session.exit_status().unwrap().exit_code,
        0
    );
    assert!(!f.root.join("trace.txt").exists());
    let list = f.state.workspace_diagnostics.get(&file).expect("the compiler error");
    let item = list
        .iter()
        .find(|d| owns(d) && d.message.contains("CHECK_BUILD_PANEL"))
        .unwrap_or_else(|| panic!("missing colored GCC diagnostic: {list:?}"));
    assert_eq!(item.severity, DiagnosticSeverity::Error);
    assert_eq!(item.range.start.line, 1);
    assert!(!item.message.contains('\u{1b}'));
    let message = item.message.clone();
    click_issue(&mut f, &message);
    let doc = f.state.active_doc().unwrap();
    assert_eq!(doc.path.as_ref(), Some(&file));
    assert_eq!(doc.cursor_position().line, 1);
    f.state.close_tab(f.state.active_tab.unwrap());
    fs::write(&file, "int count;\n").unwrap();
    f.start();
    f.drain();
    assert_eq!(f.trace(), ["last"]);
    assert!(!f.state.workspace_diagnostics.get(&file).is_some_and(|list| list.iter().any(owns)));
    f.state.terminal_manager.close_all();
}
