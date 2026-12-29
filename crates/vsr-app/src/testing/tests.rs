mod commands;
mod run_file;

use super::*;
use std::fs;
use std::time::Duration;

fn runner(root: &Path, provider: Provider) -> Runner {
    Runner {
        root: root.to_path_buf(),
        provider,
        in_container: false,
        route: None,
        python: std::env::var("VSRUSTIUM_TEST_PYTHON")
            .unwrap_or_else(|_| if cfg!(windows) { "python" } else { "python3" }.into()),
    }
}

fn python_available(provider: Provider) -> bool {
    let py = runner(Path::new("."), provider).python;
    let check = if provider == Provider::Pytest { "import pytest" } else { "import unittest" };
    let result = std::process::Command::new(py).args(["-c", check]).output();
    if std::env::var_os("VSRUSTIUM_TEST_PYTHON").is_some() {
        assert!(result.as_ref().is_ok_and(|o| o.status.success()), "{result:?}");
    }
    result.is_ok_and(|o| o.status.success())
}

async fn run(root: &Path, provider: Provider, action: Action) -> Report {
    let (_cancel, rx) = oneshot::channel();
    runner(root, provider).run(action, rx).await
}

fn python_test(name: &str) -> TestId {
    TestId { target: Target::Python, name: name.into() }
}

#[tokio::test]
async fn cargo_discovers_and_runs_exact_test() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("two targets");
    fs::create_dir_all(root.join("src/bin")).unwrap();
    fs::create_dir_all(root.join("member/src")).unwrap();
    fs::write(root.join("Cargo.toml"),
        "[package]\nname='test-fixture'\nversion='0.1.0'\nedition='2021'\n[workspace]\nmembers=['member']\n").unwrap();
    fs::write(
        root.join("member/Cargo.toml"),
        "[package]\nname='member'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    fs::write(root.join("member/src/lib.rs"), "#[test] fn alpha() { }").unwrap();
    fs::write(
        root.join("src/bin/one.rs"),
        "mod cases;\n#[test] fn alpha() { }\n#[test] fn alpha_bad(){panic!()}\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("src/bin/cases")).unwrap();
    fs::write(root.join("src/bin/cases/mod.rs"), "mod inner {\n#[test] fn nested() { }\n}\n")
        .unwrap();
    fs::write(root.join("src/bin/two.rs"), "#[test] fn alpha() {\n panic!(\"second\");\n}\n")
        .unwrap();

    let discovery = run(&root, Provider::Rust, Action::Discover).await;
    assert_eq!(discovery.status, "Finished", "{}", discovery.output);
    let alpha = discovery.tests.keys().filter(|id| id.name.as_ref() == "alpha").collect::<Vec<_>>();
    assert_eq!(alpha.len(), 3, "{}", discovery.output);
    let find = |target: &str| {
        alpha
            .iter()
            .find(|id| matches!(&id.target, Target::Cargo(t) if t.label() == target))
            .map(|id| (*id).clone())
            .unwrap()
    };
    let one = find("test-fixture · bin one");
    let two = find("test-fixture · bin two");
    let member = find("member · lib");
    let (nested, case) =
        discovery.tests.iter().find(|(id, _)| id.name.as_ref() == "cases::inner::nested").unwrap();
    let location = case.source.as_ref().unwrap();
    assert!(location.path.ends_with("src/bin/cases/mod.rs"));
    assert_eq!(location.line, 2);
    let selected = vec![one.clone(), nested.clone(), member.clone()];
    let success = run(&root, Provider::Rust, Action::Selected(selected)).await;
    assert_eq!(success.status, "Finished", "{}", success.output);
    assert_eq!(success.tests.len(), 3);
    assert_eq!(success.tests[&one].status, Status::Passed);
    assert_eq!(success.tests[&member].status, Status::Passed);
    let failure = run(&root, Provider::Rust, Action::Selected(vec![two.clone()])).await;
    assert_eq!(failure.status, "Failed", "{}", failure.output);
    assert_eq!(failure.tests.len(), 1);
    let failed = &failure.tests[&two];
    assert_eq!(failed.status, Status::Failed);
    assert_eq!(failed.source.as_ref().unwrap().line, 1);
    assert_eq!(failed.failed_at().unwrap().line, 2);
    assert!(failed.failed_at().unwrap().path.ends_with("src/bin/two.rs"));
    let all = run(&root, Provider::Rust, Action::All).await;
    assert_eq!(all.status, "Failed");
    assert_eq!(all.tests[&one].status, Status::Passed);
    assert_eq!(all.tests[&two].status, Status::Failed);
}

#[test]
fn doctest_filters_refuse_to_broaden_ambiguous_names() {
    let listing = "src/lib.rs - (line 1): test\nsrc/lib.rs - (line 11): test\n";
    assert!(cargo::doc_filters(listing, &["src/lib.rs - (line 1)"]).is_err());
    assert_eq!(cargo::doc_filters(listing, &["src/lib.rs - (line 11)"]).unwrap(), ["11)"]);
    assert!(cargo::doc_filters(listing, &["deleted"]).is_err());
}

#[tokio::test]
async fn python_discovery_and_selection() {
    if !python_available(Provider::Python) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("test_pair.py"),
        "import unittest\nclass Pair(unittest.TestCase):\n def test_ok(self): pass\n def test_bad(self):\n  with self.subTest(x=42): self.fail('unexpected')\n @unittest.skip('skip')\n def test_skip(self): pass\n").unwrap();
    let good = python_test("test_pair.Pair.test_ok");
    let bad = python_test("test_pair.Pair.test_bad");
    let skip = python_test("test_pair.Pair.test_skip");
    let discovery = run(root, Provider::Python, Action::Discover).await;
    assert_eq!(discovery.status, "Finished", "{}", discovery.output);
    assert_eq!(discovery.tests.len(), 3);
    assert_eq!(discovery.tests[&bad].source.as_ref().unwrap().line, 4);
    let action = Action::Selected(vec![good.clone(), skip.clone()]);
    let selected = run(root, Provider::Python, action).await;
    assert_eq!(selected.status, "Finished", "{}", selected.output);
    assert_eq!(selected.tests[&good].status, Status::Passed);
    assert_eq!(selected.tests[&skip].status, Status::Skipped);
    let all = run(root, Provider::Python, Action::All).await;
    assert_eq!(all.status, "Failed");
    assert_eq!(all.tests[&bad].status, Status::Failed);
    assert_eq!(all.tests[&bad].failed_at().unwrap().line, 5);
    assert!(!all.output.contains("VSR:"));
}

#[tokio::test]
async fn pytest_parameters_failure_location_and_rerun() {
    if !python_available(Provider::Pytest) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("test_params.py"), "import pytest\nfrom pathlib import Path\n@pytest.mark.parametrize('n', [0,1], ids=['zero::name', 'one space'])\ndef test_number(n):\n assert n or Path('fixed').exists()\n@pytest.fixture\ndef broken():\n yield True\n assert False\nclass TestMore:\n def test_teardown(self, broken): pass\n").unwrap();
    let good = python_test("test_params.py::test_number[one space]");
    let bad = python_test("test_params.py::test_number[zero::name]");
    let teardown = python_test("test_params.py::TestMore::test_teardown");
    let discovery = run(root, Provider::Pytest, Action::Discover).await;
    assert_eq!(discovery.tests.len(), 3, "{}", discovery.output);
    assert_eq!(discovery.tests[&bad].source.as_ref().unwrap().line, 3);
    let single = run(root, Provider::Pytest, Action::Selected(vec![good.clone()])).await;
    assert_eq!(single.status, "Finished", "{}", single.output);
    assert_eq!(single.tests.len(), 1);
    assert_eq!(single.tests[&good].status, Status::Passed);
    let all = run(root, Provider::Pytest, Action::All).await;
    assert_eq!(all.status, "Failed", "{}", all.output);
    assert_eq!(all.tests[&bad].failed_at().unwrap().line, 5);
    assert_eq!(all.tests[&teardown].failed_at().unwrap().line, 9);
    let mut model = Explorer { provider: Provider::Pytest, ..Explorer::new(root.to_path_buf()) };
    model.receive(Action::All, all);
    assert_eq!(model.tree.failed.len(), 2);
    fs::write(root.join("fixed"), "").unwrap();
    let action = Action::Selected(model.tree.failed.clone());
    let rerun = run(root, Provider::Pytest, action.clone()).await;
    assert_eq!(rerun.tests.len(), 2);
    model.receive(action, rerun);
    assert_eq!(model.tree.failed, [teardown]);
    assert_eq!(model.tests[&bad].status, Status::Passed);
    assert_eq!(model.tests[&good].status, Status::Passed);
    assert_eq!(model.history.len(), 2);
}

#[tokio::test]
async fn cancellation_returns_before_natural_exit() {
    if !python_available(Provider::Python) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("test_slow.py"), "import unittest, time, pathlib\nclass Slow(unittest.TestCase):\n def test_slow(self):\n  pathlib.Path('started').touch()\n  time.sleep(60)\n").unwrap();
    let (tx, rx) = oneshot::channel();
    let worker = tokio::spawn(runner(root, Provider::Python).run(Action::All, rx));
    tokio::time::timeout(Duration::from_secs(15), async {
        while !root.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    tx.send(()).unwrap();
    let report = tokio::time::timeout(Duration::from_secs(10), worker).await.unwrap().unwrap();
    assert_eq!(report.status, "Cancelled");
    assert!(report.tests.is_empty());
}

#[test]
fn container_selection_requires_fresh_trust_and_discards_stale_results() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut app = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
    app.workspace_root = Some(root.clone());
    let mut model = Explorer { in_container: true, trusted: true, ..Explorer::new(root.clone()) };
    model.tests.insert(python_test("previous"), Case::default());
    app.container_shell = Some(crate::containers::fixture_route(&root));
    model.start(&app, &egui::Context::default(), Action::All);
    assert!(model.pending.is_none());
    model.poll(&mut app);
    assert!(!model.trusted);
    assert_eq!(model.route, app.container_shell);
    assert!(model.tests.is_empty());
    model.trusted = true;
    let (cancel, mut rx) = oneshot::channel();
    let (_sender, result) = oneshot::channel();
    model.pending =
        Some(Pending { action: Action::All, changed: false, result, cancel: Some(cancel) });
    app.container_shell.as_mut().unwrap().id = "f".repeat(64);
    model.poll(&mut app);
    assert_eq!(rx.try_recv(), Ok(()));
    assert!(!model.trusted);
    model.trusted = true;
    app.container_shell = None;
    model.poll(&mut app);
    assert!(!model.trusted);
    assert!(model.in_container);
    assert!(model.route.is_none());
    model.in_container = false;
    model.trusted = true;
    app.container_shell = Some(crate::containers::fixture_route(&root));
    model.poll(&mut app);
    assert!(model.trusted, "local tests do not depend on container selection");
}

#[test]
fn diagnostics_survive_lsp_and_clear_on_success_or_root_switch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.txt");
    fs::write(&path, "first\nsecond\n").unwrap();
    let path = path.canonicalize().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut app = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
    app.workspace_root = Some(root.clone());
    let source = Source { path: path.clone(), line: 2 };
    source.open(&mut app);
    let mut model = Explorer::new(root);
    let ctx = egui::Context::default();
    model.start(&app, &ctx, Action::Discover);
    assert!(model.pending.is_none());
    let id = python_test("test_pair.Pair.test_bad");
    model.tests.insert(
        id.clone(),
        Case { status: Status::Failed, source: Some(source), ..Case::default() },
    );
    publish_diagnostics(&mut app, &model.tests);
    assert_eq!(app.active_doc().unwrap().diagnostics[0].range.start.line, 1);
    let lsp =
        Diagnostic::new(Range::empty_at(Position::zero()), DiagnosticSeverity::Warning, "LSP")
            .with_source("server");
    let next = merge_diagnostics(app.workspace_diagnostics.get(&path), vec![lsp.clone()]);
    assert_eq!(next.len(), 2);
    app.workspace_diagnostics.insert(path.clone(), next.clone());
    app.active_doc_mut().unwrap().set_diagnostics(next);
    let report = Report {
        status: "Finished",
        tests: BTreeMap::from([(id.clone(), Case { status: Status::Passed, ..Case::default() })]),
        ..Report::default()
    };
    model.receive(Action::Selected(vec![id.clone()]), report);
    publish_diagnostics(&mut app, &model.tests);
    assert_eq!(app.active_doc().unwrap().diagnostics, std::slice::from_ref(&lsp));
    assert_eq!(app.workspace_diagnostics[&path], std::slice::from_ref(&lsp));
    model.tests.get_mut(&id).unwrap().status = Status::Failed;
    publish_diagnostics(&mut app, &model.tests);
    model.trusted = true;
    let (cancel, mut rx) = oneshot::channel();
    let (_sender, result) = oneshot::channel();
    model.pending =
        Some(Pending { action: Action::All, changed: false, result, cancel: Some(cancel) });
    app.workspace_root = None;
    model.poll(&mut app);
    assert_eq!(rx.try_recv(), Ok(()));
    assert!(!model.trusted);
    assert!(model.tests.is_empty());
    assert_eq!(app.active_doc().unwrap().diagnostics, [lsp]);
}

#[test]
fn location_must_be_an_existing_file_in_the_active_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(dir.path().join("other.py"), "").unwrap();
    fs::write(root.join("known.py"), "").unwrap();
    let root = root.canonicalize().unwrap();
    let mut cache = HashMap::new();
    for path in ["../other.py", "missing.py", "."] {
        let mut source = Source { line: 1, path: path.into() };
        assert!(!source.validate(&root, &mut cache));
    }
    assert!(Source { line: 1, path: "known.py".into() }.validate(&root, &mut cache));
    assert!(!Source { line: 0, path: "known.py".into() }.validate(&root, &mut cache));
}

pub(super) fn frame(
    ctx: &Context,
    app: &mut VsrAppState,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    use egui::{Pos2, RawInput, Rect};
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(840., 820.))),
            events,
            ..RawInput::default()
        },
        |ctx| {
            egui::SidePanel::left("sidebar")
                .frame(egui::Frame::NONE)
                .exact_width(232.)
                .show(ctx, |ui| sidebar(app, ui));
        },
    )
}

pub(super) fn click(ctx: &Context, app: &mut VsrAppState, label: &str) {
    use egui::{Event, Modifiers, PointerButton};
    frame(ctx, app, Vec::new());
    let output = frame(ctx, app, Vec::new());
    let pos = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                let center = t.visual_bounding_rect().center();
                assert!(s.clip_rect.contains(center), "clipped button {label}");
                Some(center)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing Test Explorer control {label}"));
    for pressed in [true, false] {
        frame(
            ctx,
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
}

#[test]
fn testing_dialog_keeps_the_filter_and_results_visible_after_discovery() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let ctx = egui::Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    app.workspace_root = Some(root.clone());
    app.overlay = Overlay::Testing;
    let stored = Arc::new(Mutex::new(Explorer {
        provider: Provider::Python,
        auto: auto::Auto::new(false),
        ..Explorer::new(root)
    }));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    let mut draw = |width, height| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
        let mut frame = || {
            ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                show(&mut app, ctx)
            })
        };
        // Settle the modal's measurement and positioning passes.
        frame();
        frame();
        frame()
    };
    draw(1360., 840.);
    let cases = ["period", "radius", "speed", "tilt"].into_iter().map(|name| {
        (
            python_test(&format!("test_orbit.TestOrbit.test_{name}")),
            Case { status: Status::Passed, ..Case::default() },
        )
    });
    stored.lock().unwrap().receive(
        Action::All,
        Report { status: "Finished", tests: cases.collect(), ..Report::default() },
    );
    for (width, height) in [(1360., 840.), (620., 650.), (1100., 780.)] {
        let frame = draw(width, height);
        for label in ["Filter tests · @failed", "test_period", "test_tilt", "Output"] {
            let visible = frame.shapes.iter().any(|s| {
                matches!(&s.shape, egui::Shape::Text(t)
                    if t.galley.text() == label && s.clip_rect.contains_rect(t.visual_bounding_rect()))
            });
            assert!(visible, "{label} clipped at {width} x {height}");
        }
    }
}

#[test]
fn sidebar_status_filter_tracks_reports_without_starting_or_retargeting_tests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let ctx = egui::Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    app.workspace_root = Some(root.clone());
    let chosen = python_test("test_ui.Pair.test_bad");
    let hidden = python_test("test_ui.Other.test_bad");
    let good = python_test("test_ui.Pair.test_good");
    let case = |status| Case { status, ..Case::default() };
    let mut model = Explorer {
        provider: Provider::Python,
        auto: auto::Auto::new(false),
        ..Explorer::new(root)
    };
    model.receive(
        Action::All,
        Report {
            status: "Failed",
            tests: Cases::from([
                (chosen.clone(), case(Status::Failed)),
                (hidden.clone(), case(Status::Failed)),
                (good, case(Status::Passed)),
            ]),
            ..Report::default()
        },
    );
    let stored = Arc::new(Mutex::new(model));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    click(&ctx, &mut app, "Pair (2)");
    click(&ctx, &mut app, "Filter tests · @failed");
    frame(&ctx, &mut app, vec![egui::Event::Paste("@FAILED pair".into())]);
    {
        let model = stored.lock().unwrap();
        assert_eq!(model.tree.matched, 1);
        assert_eq!(model.tree.selected_ids(), std::slice::from_ref(&chosen));
        assert_eq!(model.tree.failed.len(), 2);
    }
    click(&ctx, &mut app, "test_bad");
    {
        let mut model = stored.lock().unwrap();
        assert_eq!(model.tree.selected_test(), Some(&chosen));
        model.receive(
            Action::Selected(vec![chosen.clone()]),
            Report {
                status: "Finished",
                tests: Cases::from([(chosen.clone(), case(Status::Passed))]),
                ..Report::default()
            },
        );
        assert_eq!(model.tree.matched, 0);
        assert_eq!(model.tree.failed, [hidden]);
        assert!(!model.tree.has_selection());
        model.receive(
            Action::Selected(vec![chosen.clone()]),
            Report { status: "Finished", ..Report::default() },
        );
        assert_eq!(model.tests[&chosen].status, Status::Missing);
        model.receive(
            Action::Selected(vec![chosen.clone()]),
            Report {
                status: "Failed",
                tests: Cases::from([(chosen, case(Status::Failed))]),
                ..Report::default()
            },
        );
        assert_eq!(model.tree.matched, 1);
        assert!(model.tree.selected_ids().is_empty());
    }
    click(&ctx, &mut app, "Rerun Failed");
    let model = stored.lock().unwrap();
    assert!(!model.trusted && model.pending.is_none());
}

#[test]
fn sidebar_discovers_runs_a_group_and_reruns_only_failures() {
    if !python_available(Provider::Python) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let file = root.join("test_ui.py");
    fs::write(
        &file,
        r#"import unittest
from pathlib import Path
class Pair(unittest.TestCase):
    def test_bad(self):
        self.assertTrue(Path('fixed').exists())
    def test_good(self):
        self.assertFalse(Path('fixed').exists())
class Other(unittest.TestCase):
    def test_other(self):
        self.fail()
"#,
    )
    .unwrap();
    let ctx = egui::Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let mut app = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
    app.workspace_root = Some(root.clone());
    let stored = Arc::new(Mutex::new(Explorer {
        provider: Provider::Python,
        python: runner(&root, Provider::Python).python,
        ..Explorer::new(root.clone())
    }));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    let wait = |app: &mut VsrAppState| {
        let start = std::time::Instant::now();
        while stored.lock().unwrap().pending.is_some() {
            assert!(start.elapsed() < Duration::from_secs(15));
            poll(app, &ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    click(&ctx, &mut app, "Discover");
    assert!(stored.lock().unwrap().pending.is_none());
    click(&ctx, &mut app, "I trust this folder. Discovery and tests run project code.");
    click(&ctx, &mut app, "Discover");
    wait(&mut app);
    assert_eq!(stored.lock().unwrap().tests.len(), 3);
    click(&ctx, &mut app, "Pair (2)");
    click(&ctx, &mut app, "Run Group");
    wait(&mut app);
    assert_eq!(stored.lock().unwrap().tree.failed, [python_test("test_ui.Pair.test_bad")]);
    assert_eq!(app.workspace_diagnostics[&file][0].range.start.line, 4);
    fs::write(root.join("fixed"), "").unwrap();
    click(&ctx, &mut app, "Filter tests · @failed");
    frame(&ctx, &mut app, vec![egui::Event::Paste("@passed".into())]);
    assert_eq!(stored.lock().unwrap().tree.matched, 1);
    click(&ctx, &mut app, "Rerun Failed");
    wait(&mut app);
    let model = stored.lock().unwrap();
    assert!(model.tree.failed.is_empty());
    assert_eq!(model.tree.matched, 2);
    assert_eq!(model.tests[&python_test("test_ui.Pair.test_good")].status, Status::Passed);
    assert_eq!(model.tests[&python_test("test_ui.Other.test_other")].status, Status::Ready);
    assert!(!app.workspace_diagnostics.contains_key(&file));
}
