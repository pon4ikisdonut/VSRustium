use super::*;
use std::fs;
use std::time::{Duration, Instant};
use vsr_lsp::{DapLaunchConfig, DapState};

mod persistence;

fn app(base: &Path) -> VsrAppState {
    let paths = vsr_core::AppPaths::from_root_dirs(
        base.join("config"),
        base.join("data"),
        base.join("cache"),
    );
    VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap()
}

#[test]
fn empty_or_invalid_input_never_creates_a_plain_breakpoint() {
    let oversized = "字".repeat(683);
    for mode in [Mode::HitCount, Mode::Log, Mode::Expression] {
        for value in ["", "  ", "a\nb", "a\0b", "a\u{2028}b", "x\u{202e}y", oversized.as_str()] {
            assert!(mode.validate(value).is_err());
        }
    }
    for count in ["0", "-1", "2147483648", "2.5", ">= 1", "3+4"] {
        assert!(Mode::HitCount.validate(count).is_err());
    }
    assert_eq!(Mode::Line.validate(""), Ok(Breakpoint::Line));
    assert_eq!(Mode::Expression.validate(" α == 1 "), Ok(Breakpoint::Condition("α == 1".into())));
    assert_eq!(Mode::Log.validate("x={x} "), Ok(Breakpoint::Log("x={x} ".into())));
}

#[test]
fn edits_stay_with_one_document_and_stale_forms_and_replies_do_not_reapply() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut state = app(&root);
    let paths = ["a", "b"].map(|dir| {
        let dir = root.join(dir);
        fs::create_dir(&dir).unwrap();
        let file = dir.join("main.txt");
        fs::write(&file, "one\ntwo\nthree\n").unwrap();
        state.open_file(&file).unwrap();
        file
    });
    let doc = state.active_doc_mut().unwrap();
    doc.breakpoints.insert(1);
    state.edit_breakpoint(0, 1);
    let mut draft = state.debug.breakpoints.draft.take().unwrap();
    draft.text = "i == 2".into();
    draft.apply(&mut state).unwrap();
    assert!(draft.apply(&mut state).is_err());
    let original = state.debug_breakpoints();
    assert_eq!(original[&paths[0]], [DapBreakpointSpec::new(2).with_condition("i == 2")]);
    assert_eq!(original[&paths[1]], [DapBreakpointSpec::new(2)]);
    assert!(state.reload_clean_buffer(&paths[0]));
    assert_eq!(state.debug_breakpoints(), original);
    state.record_breakpoints(
        paths[0].clone(),
        0,
        original[&paths[0]].clone(),
        vec![DapBreakpoint {
            id: None,
            verified: false,
            line: 2,
            message: Some("unsupported".into()),
            source_path: None,
        }],
    );
    state.record_breakpoints(paths[0].clone(), 0, original[&paths[1]].clone(), vec![]);
    assert_eq!(state.debug.breakpoints.issues[&paths[0]][&1], "unsupported");
    assert!(!state.debug.breakpoints.issues.contains_key(&paths[1]));
    state.edit_breakpoint(1, 0);
    let mut stale = state.debug.breakpoints.draft.take().unwrap();
    stale.text = "stale".into();
    state.active_doc_mut().unwrap().insert_line_above();
    assert!(stale.apply(&mut state).is_err());
    state.edit_breakpoint(1, 0);
    state.debug.reset_session();
    assert!(state.debug.breakpoints.draft.is_some());
    state.close_tab(state.active_tab.unwrap());
    assert!(state.debug.breakpoints.draft.is_none());
    assert!(stale.apply(&mut state).is_err());
    assert!(!state.dap_host.has_session());
}

fn wait(state: &mut VsrAppState, done: impl Fn(&VsrAppState) -> bool) {
    let start = Instant::now();
    loop {
        state.drain_dap_messages();
        if done(state) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{}",
            state.debug.console_lines.join("\n")
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn reactivation_of_standalone_file_requires_review_after_a_source_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = root.join("sample.py");
    fs::write(&path, "x = 0\ny = 1\n").unwrap();
    let mut state = app(&root);
    state.open_file(&path).unwrap();
    let doc = state.active_doc_mut().unwrap();
    doc.breakpoints.set(0, Breakpoint::Condition("x == 0".into()));
    doc.breakpoints.set(1, Breakpoint::Log("{y}".into()));
    assert_eq!(state.debug_breakpoints()[&path].len(), 2);
    state.toggle_breakpoints_active();
    fs::write(&path, "x = 1\ny = 0\n").unwrap();
    state.toggle_breakpoints_active();
    assert!(state.debug_breakpoints().is_empty());
    let points = &state.active_doc().unwrap().breakpoints;
    assert_eq!(points.get(0), Some(&Breakpoint::PendingCondition("x == 0".into())));
    assert_eq!(points.get(1), Some(&Breakpoint::PendingLog("{y}".into())));
}

#[test]
fn only_the_latest_breakpoint_replacement_can_report_success_or_failure() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = app(temp.path());
    let path = temp.path().join("sample.py");
    let spec = DapBreakpointSpec::new(1);
    let mut points = Breakpoints::default();
    points.insert(0);
    let bp = &mut state.debug.breakpoints;
    bp.sent.insert(path.clone(), points);
    // Same specs were sent before and after toggling. The old reply is stale.
    bp.pending.insert(path.clone(), 3);
    state.record_breakpoints(path.clone(), 1, vec![spec.clone()], vec![]);
    state.breakpoint_failure(path.clone(), 2, "stale clear".into());
    assert!(state.debug.breakpoints.syncing());
    assert!(state.debug.breakpoints.failed.is_empty());
    state.breakpoint_failure(path.clone(), 3, "refused".into());
    assert!(!state.debug.breakpoints.syncing());
    assert_eq!(state.debug.breakpoints.failed[&path], "refused");
    state.record_breakpoints(path.clone(), 3, vec![spec], vec![]);
    assert_eq!(state.debug.breakpoints.failed[&path], "refused");
    state.debug.reset_session();
    state.breakpoint_failure(path, 3, "expired".into());
    assert!(state.debug.breakpoints.failed.is_empty());
}

#[test]
fn real_debugpy_condition_log_hit_count_and_live_removal() {
    if std::env::var("VSRUSTIUM_TEST_DEBUGPY").as_deref() != Ok("1") {
        return;
    }
    let temp = tempfile::Builder::new().prefix("debug points ").tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let source = root.join("main.py");
    fs::write(
        &source,
        r#"from pathlib import Path
for i in range(5):
    current = i
    Path("first").write_text(str(i))
for j in range(5):
    Path("second").write_text(str(j))
Path("done").touch()
"#,
    )
    .unwrap();
    let mut state = app(&root);
    state.open_file(&source).unwrap();
    let doc = state.active_doc_mut().unwrap();
    doc.breakpoints.set(2, Breakpoint::Log("iteration {i}".into()));
    doc.breakpoints.set(3, Breakpoint::Condition("i == 2".into()));
    state.launch_debug_target(
        crate::launch::adapter("debugpy").unwrap(),
        DapLaunchConfig {
            name: "Debug points".into(),
            program: source.clone(),
            cwd: Some(root.clone()),
            args: vec![],
            stop_on_entry: false,
            env: vec![],
        },
        None,
    );
    let session = state.dap_host.session().expect("debugpy-adapter must be on PATH");
    let stopped = |state: &VsrAppState, line| {
        state.debug.dap_state == Some(DapState::Stopped)
            && state.debug.stack_frames.first().is_some_and(|frame| frame.line == line)
    };
    wait(&mut state, |state| stopped(state, 4) || !state.dap_host.has_session());
    assert!(stopped(&state, 4), "{}", state.debug.console_lines.join("\n"));
    assert_eq!(fs::read_to_string(root.join("first")).unwrap(), "1");
    state.toggle_breakpoints_active();
    wait(&mut state, |s| !s.debug.breakpoints.syncing());
    assert!(state.debug.breakpoints.sent.is_empty() && state.debug.breakpoints.failed.is_empty());
    let doc = state.active_doc_mut().unwrap();
    doc.clear_breakpoints();
    doc.breakpoints.set(5, Mode::HitCount.validate("3").unwrap());
    doc.breakpoints.insert(6);
    state.sync_breakpoints_for_file(&source);
    assert!(state.debug.breakpoints.sent.is_empty());
    state.toggle_breakpoints_active();
    assert!(state.debug.breakpoints.syncing());
    state.debug_control("continue");
    wait(&mut state, |state| stopped(state, 6) || !state.dap_host.has_session());
    assert!(stopped(&state, 6), "{}", state.debug.console_lines.join("\n"));
    assert_eq!(fs::read_to_string(root.join("second")).unwrap(), "1");
    assert!(state.debug.console_lines.iter().any(|s| s.contains("iteration 2")));
    state.active_doc_mut().unwrap().clear_breakpoints();
    state.debug_control("continue");
    wait(&mut state, |state| {
        (!state.dap_host.has_session() && std::sync::Arc::strong_count(&session) == 1)
            || stopped(state, 7)
    });
    assert_eq!(state.runtime.block_on(session.state()), DapState::Terminated);
    assert!(root.join("done").exists(), "{}", state.debug.console_lines.join("\n"));
    assert_eq!(fs::read_to_string(root.join("second")).unwrap(), "4");
}
