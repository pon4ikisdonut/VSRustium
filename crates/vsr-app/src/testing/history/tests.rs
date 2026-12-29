use super::*;
use crate::testing::{
    publish_diagnostics,
    tests::{click, frame},
    Failure, Pending,
};
use anyhow::Result;
use egui::Context;
use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

mod comparison;

fn id(name: &str) -> TestId {
    TestId { target: Target::Python, name: name.into() }
}

fn failed(message: &str) -> Case {
    Case {
        status: Status::Failed,
        failure: Some(Failure { message: message.into(), source: None }),
        ..Case::default()
    }
}

fn fixture() -> Result<(tempfile::TempDir, PathBuf, VsrAppState)> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path().canonicalize()?;
    let root = dir.join("first");
    fs::create_dir(&root)?;
    let paths =
        vsr_core::AppPaths::from_root_dirs(dir.join("config"), dir.join("data"), dir.join("cache"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.workspace_root = Some(root.clone());
    state.folders = vec![(root.clone(), "First folder".to_owned())];
    Ok((temp, root, state))
}

fn sidebar(model: Explorer) -> (Context, Arc<Mutex<Explorer>>) {
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    ctx.style_mut(|style| style.animation_time = 0.);
    let stored = Arc::new(Mutex::new(model));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    (ctx, stored)
}

fn labels(output: &egui::FullOutput) -> Vec<&str> {
    output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect()
}

#[test]
fn snapshots_distinguish_missing_selected_results_from_old_or_unrequested_cases() {
    let root = PathBuf::from("workspace");
    let mut model = Explorer { provider: Provider::Pytest, ..Explorer::new(root) };
    let test = id("file.py::test[1]");
    let stale = id("file.py::test[2]");
    let mut reply = Report { status: "Failed", ..Report::default() };
    reply.tests.insert(test.clone(), failed("first failure"));
    reply.tests.insert(stale.clone(), failed("not reported again"));
    model.receive(Action::All, reply);
    let selected = vec![test.clone(), stale.clone()];
    let mut reply = Report {
        status: "No result",
        elapsed: Some(Duration::from_millis(127)),
        ..Report::default()
    };
    reply.tests.insert(test.clone(), Case { status: Status::Passed, ..Case::default() });
    reply.tests.insert(id("unsolicited"), failed("outside selection"));
    model.receive(Action::Selected(selected), reply);
    let latest = model.current_output_run().unwrap();
    assert_eq!(latest.kind, "Run Selected");
    assert_eq!(latest.elapsed, Some(Duration::from_millis(127)));
    assert_eq!(latest.counts.total(), 2);
    assert_eq!(latest.counts.missing, 1);
    assert_eq!(latest.counts.failed, 0);
    assert_eq!(latest.rows[0].status, Status::Passed);
    assert_eq!(latest.rows[1].status, Status::Missing);
    assert!(!latest.rows[1].message.contains("not reported again"));
    assert_eq!(model.history.runs[1].rows[0].message.as_ref(), "first failure");
    assert_eq!(model.tests[&test].status, Status::Passed);
    assert_eq!(model.tests[&stale].status, Status::Missing);
    for (action, status) in [
        (Action::Discover, "Finished"),
        (Action::All, "Cancelled"),
        (Action::All, "Could not run tests"),
    ] {
        model.receive(action, Report { status, ..Report::default() });
        assert!(model.current_output_run().is_none());
    }
    assert_eq!(model.history.len(), 2);
}

#[test]
fn adapter_output_summary_uses_reported_totals_and_rejects_late_replies() -> Result<()> {
    let (_temp, root, mut state) = fixture()?;
    let mut model = Explorer { provider: Provider::Extension, ..Explorer::new(root) };
    model.poll(&mut state);
    let test = |name: &str| TestId {
        target: Target::Extension { controller: "local".into(), parents: Arc::default() },
        name: name.into(),
    };
    let mut reply = Report { status: "No result", incomplete: true, ..Report::default() };
    reply.tests.insert(test("skipped"), Case { status: Status::Skipped, ..Case::default() });
    model.receive(Action::Selected(vec![test("skipped"), test("missing")]), reply);
    let (ctx, stored) = sidebar(model);
    frame(&ctx, &mut state, vec![]);
    let output = frame(&ctx, &mut state, vec![]);
    let text = labels(&output);
    assert!(text.contains(&"0 passed · 0 failed · 1 skipped · 1 missing"), "{text:?}");
    assert!(text.contains(&"Partial results · runner output truncated"));
    let mut model = stored.lock().unwrap();
    for changed in [false, true] {
        let (cancel, _cancelled) = oneshot::channel();
        let (tx, result) = oneshot::channel();
        model.pending =
            Some(Pending { action: Action::All, changed, result, cancel: Some(cancel) });
        assert!(model.current_output_run().is_none());
        assert!(tx.send(Report { status: "Finished", ..Report::default() }).is_ok());
        if !changed {
            model.stop();
        }
        model.poll(&mut state);
        assert!(model.current_output_run().is_none());
        assert_eq!(model.history.len(), 1);
        assert!(model.pending.is_none());
    }
    Ok(())
}

#[test]
fn history_limits_count_all_results_and_preserve_late_failures_on_utf8_boundaries() {
    let mut model = Explorer { provider: Provider::Python, ..Explorer::default() };
    let mut report = Report { status: "Failed", incomplete: true, ..Report::default() };
    for i in 0..MAX_ROWS + 10 {
        report
            .tests
            .insert(id(&format!("a{i}")), Case { status: Status::Passed, ..Case::default() });
    }
    report.tests.insert(id("z"), failed("last failure"));
    let run = Run::capture(&model, &Action::All, &report).unwrap();
    assert_eq!(run.counts.total(), MAX_ROWS + 11);
    assert_eq!(run.rows.len(), MAX_ROWS);
    assert_eq!(run.rows[0].message.as_ref(), "last failure");
    assert!(run.incomplete);
    let mut heavy = Report { status: "Failed", ..Report::default() };
    let name = "📝".repeat(300);
    let reason = "Ошибка\n📝".repeat(200);
    for i in 0..180 {
        heavy.tests.insert(id(&format!("{i}{name}")), failed(&reason));
    }
    let run = Run::capture(&model, &Action::All, &heavy).unwrap();
    assert!(run.rows.len() < run.counts.total());
    assert_eq!(run.counts.failed, 180);
    assert!(run.rows.iter().map(Row::bytes).sum::<usize>() <= MAX_BYTES);
    assert!(run.rows[0].message.ends_with('…') && run.rows[0].message.len() <= MAX_MESSAGE);
    assert!(run.rows[0].name.ends_with('…') && run.rows[0].name.len() <= MAX_LABEL);
    assert!(!run.rows[0].message.contains('\n'));
    for _ in 0..MAX_RUNS + 2 {
        model.receive(Action::All, Report { status: "Finished", ..Report::default() });
    }
    assert_eq!(model.history.len(), MAX_RUNS);
    assert_eq!(model.history.runs.back().unwrap().number, 3);
}

#[test]
fn failed_launcher_keeps_a_bounded_excerpt_but_structured_tests_and_coverage_stay_separate() {
    let mut model = Explorer { provider: Provider::Python, ..Explorer::default() };
    let mut report = Report {
        status: "Failed",
        output: format!("start {} compile error\n", "☃".repeat(MAX_MESSAGE)),
        ..Report::default()
    };
    let run = Run::capture(&model, &Action::All, &report).unwrap();
    assert!(run.rows.is_empty() && run.runner_error.len() <= MAX_MESSAGE);
    assert!(!run.runner_error.contains("start") && run.runner_error.ends_with("compile error"));
    let action = Action::Coverage(Arc::new(coverage::Selection {
        root: model.root.clone(),
        provider: model.provider,
        python: "local interpreter".to_owned(),
        ids: vec![id("case")],
        locations: BTreeMap::new(),
        node: None,
        adapter_index: None,
    }));
    report.tests.insert(id("case"), failed("assertion failed"));
    report.coverage = Some(Err("Coverage driver unavailable".to_owned()));
    model.receive(action, report);
    let run = &model.history.runs[0];
    assert!(run.runner_error.is_empty());
    assert_eq!(run.kind, "Coverage");
    assert_eq!(run.coverage_error.as_ref(), "Coverage driver unavailable");
    assert_eq!(run.rows[0].message.as_ref(), "assertion failed");
}

#[test]
fn sibling_editor_switch_keeps_history_but_reopening_the_workspace_drops_late_replies() -> Result<()>
{
    let (_temp, root, mut state) = fixture()?;
    let sibling = root.parent().unwrap().join("second");
    fs::create_dir(&sibling)?;
    state.folders.push((sibling.clone(), "Second folder".to_owned()));
    let mut model =
        Explorer { provider: Provider::Python, trusted: true, ..Explorer::new(root.clone()) };
    model.poll(&mut state);
    model.receive(Action::All, Report { status: "Finished", ..Report::default() });
    let source = sibling.join("second.txt");
    fs::write(&source, "next root")?;
    state.open_file(&source).unwrap();
    model.poll(&mut state);
    assert_eq!(model.root, sibling);
    assert!(!model.trusted);
    assert!(model.current_output_run().is_none());
    assert_eq!(model.history.runs[0].root, root);
    model.receive(Action::All, Report { status: "Finished", ..Report::default() });
    assert_eq!(model.history.len(), 2);
    assert_eq!(model.history.runs[0].root, sibling);
    let (cancel, mut cancelled) = oneshot::channel();
    let (tx, result) = oneshot::channel();
    model.pending =
        Some(Pending { action: Action::All, changed: false, result, cancel: Some(cancel) });
    assert!(tx.send(Report { status: "Finished", ..Report::default() }).is_ok());
    // Same root paths, new session token, with the old result already queued.
    state.git = Default::default();
    model.poll(&mut state);
    assert_eq!(cancelled.try_recv(), Ok(()));
    assert!(model.history.is_empty() && model.pending.is_none());
    assert!(model.current_output_run().is_none());
    model.receive(Action::All, Report { status: "Finished", ..Report::default() });
    state.workspace_file = Some(root.join("different.code-workspace"));
    model.poll(&mut state);
    assert!(model.history.is_empty());
    Ok(())
}

#[test]
fn recorded_sources_reject_duplicates_inactive_roots_and_replaced_paths() -> Result<()> {
    let (_temp, root, mut state) = fixture()?;
    let file = root.join("case.txt");
    let outside = root.parent().unwrap().join("outside.txt");
    fs::write(&outside, "external")?;
    fs::write(&file, "local")?;
    let model = Explorer { provider: Provider::Node, ..Explorer::new(root.clone()) };
    let mut case = Case {
        status: Status::Passed,
        node_duplicate: true,
        source: Some(Source { path: file.clone(), line: 1 }),
        ..Case::default()
    };
    let test = TestId {
        target: Target::Node { file: "a.test.ts".into(), suite: vec!["nested".to_owned()].into() },
        name: "same leaf".into(),
    };
    assert!(Row::capture(&root, &test, &case, None).source.is_none());
    case.node_duplicate = false;
    let report =
        Report { status: "Finished", tests: BTreeMap::from([(test, case)]), ..Report::default() };
    let run = Run::capture(&model, &Action::All, &report).unwrap();
    assert_eq!(run.rows[0].group.as_ref(), "a.test.ts › nested");
    let source = run.rows[0].source.as_ref().unwrap();
    assert_eq!(run.resolve(&state, source).unwrap().path, file);
    for path in [root.join("../outside.txt"), outside.clone()] {
        assert!(location(&root, &Source { path, line: 1 }).is_none());
    }
    state.workspace_root = None;
    assert!(run.resolve(&state, source).is_none());
    state.workspace_root = Some(root.clone());
    fs::remove_file(&file)?;
    assert!(run.resolve(&state, source).is_none());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside, file)?;
        assert!(run.resolve(&state, source).is_none());
    }
    Ok(())
}

#[test]
fn narrow_sidebar_filters_old_failures_opens_their_line_and_clears_only_history() -> Result<()> {
    let (_temp, root, mut state) = fixture()?;
    let file = root.join("sample.txt");
    fs::write(&file, "declaration\nold failure\nnew failure\n")?;
    let mut model = Explorer { provider: Provider::Python, ..Explorer::new(root) };
    let target = id("test_sample.Pair.compute");
    let failure = |line, message: &str| Case {
        status: Status::Failed,
        source: Some(Source { path: file.clone(), line: 1 }),
        failure: Some(Failure {
            message: message.to_owned(),
            source: Some(Source { path: file.clone(), line }),
        }),
        ..Case::default()
    };
    let mut first = Report { status: "Failed", ..Report::default() };
    first.tests.insert(target.clone(), failure(2, "Old assertion"));
    first
        .tests
        .insert(id("test_sample.Pair.pass"), Case { status: Status::Passed, ..Case::default() });
    model.receive(Action::All, first);
    let title = model.history.runs[0].title();
    let next = Report {
        status: "Failed",
        output: "Current output".to_owned(),
        tests: BTreeMap::from([(target.clone(), failure(3, "New assertion"))]),
        ..Report::default()
    };
    model.receive(Action::Selected(vec![target.clone()]), next);
    publish_diagnostics(&mut state, &model.tests);
    let (ctx, stored) = sidebar(model);
    click(&ctx, &mut state, "History");
    click(&ctx, &mut state, &title);
    click(&ctx, &mut state, "Failed only");
    let output = frame(&ctx, &mut state, vec![]);
    let labels = labels(&output);
    assert!(
        labels.contains(&"Old assertion") && labels.contains(&"1 of 2 saved results"),
        "{labels:?}"
    );
    assert!(!labels.contains(&"Run All") && !labels.contains(&"New assertion"));
    click(&ctx, &mut state, "Go to Failure · line 2");
    assert_eq!(state.active_doc().unwrap().path.as_ref(), Some(&file));
    assert_eq!(state.active_doc().unwrap().cursor_position().line, 1);
    click(&ctx, &mut state, "Clear History");
    let model = stored.lock().unwrap();
    assert!(model.history.is_empty() && !model.history.visible());
    assert!(model.current_output_run().is_none());
    assert!(!model.trusted && model.pending.is_none());
    assert_eq!(model.output, "Current output");
    assert_eq!(model.tree.failed.as_slice(), std::slice::from_ref(&target));
    assert!(
        matches!(&model.last, Some(Action::Selected(ids)) if ids == std::slice::from_ref(&target))
    );
    assert_eq!(model.tests[&target].failed_at().unwrap().line, 3);
    assert_eq!(state.workspace_diagnostics[&file][0].range.start.line, 2);
    Ok(())
}

#[test]
fn changing_provider_revokes_trust_and_preserves_searchable_session_results() -> Result<()> {
    let (_temp, root, mut state) = fixture()?;
    let mut model = Explorer { provider: Provider::Python, trusted: true, ..Explorer::new(root) };
    let mut reply = Report { status: "Failed", ..Report::default() };
    reply.tests.insert(id("test_alpha"), failed("first failure"));
    reply.tests.insert(id("test_beta"), failed("second assertion"));
    model.receive(Action::All, reply);
    let (ctx, stored) = sidebar(model);
    click(&ctx, &mut state, "Python · unittest");
    click(&ctx, &mut state, "Rust · Cargo");
    {
        let model = stored.lock().unwrap();
        assert!(
            model.provider == Provider::Rust && model.history.runs[0].provider == Provider::Python
        );
        assert!(!model.trusted && model.tests.is_empty());
        assert!(model.current_output_run().is_none());
    }
    click(&ctx, &mut state, "History");
    click(&ctx, &mut state, "Search tests and messages");
    frame(&ctx, &mut state, vec![egui::Event::Text("AsSeRtIoN".to_owned())]);
    let output = frame(&ctx, &mut state, vec![]);
    let labels = labels(&output);
    assert!(
        labels.contains(&"second assertion") && labels.contains(&"1 of 2 saved results"),
        "{labels:?}"
    );
    assert!(!labels.contains(&"test_alpha"));
    click(&ctx, &mut state, "Back");
    let model = stored.lock().unwrap();
    assert!(!model.history.visible() && model.history.len() == 1);
    assert!(model.pending.is_none() && model.last.is_none() && model.tree.filter.is_empty());
    Ok(())
}
