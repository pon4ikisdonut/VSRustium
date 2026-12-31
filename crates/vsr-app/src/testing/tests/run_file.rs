use super::*;

mod continuous;
mod gutter;
mod node_cursor;
mod rust;

const NODE: &str = r#"const { test } = require('node:test');
test('one', () => require('node:fs').writeFileSync('ran-0', 'ok'));
test('two', () => require('node:fs').writeFileSync('ran-1', 'ok'));
"#;

fn fixture(root: &Path, provider: Provider) -> (VsrAppState, Explorer) {
    let (name, source) = match provider {
        Provider::Python => (
            "test_pair.py",
            r#"from pathlib import Path
import unittest
class Pair(unittest.TestCase):
    def test_one(self): Path('ran-0').touch()
    def test_two(self): Path('ran-1').touch()
"#,
        ),
        Provider::Pytest => (
            "test_pair.py",
            r#"from pathlib import Path
import pytest
@pytest.mark.parametrize('n', [0,1], ids=['zero::name', 'one space'])
def test_number(n): Path(f'ran-{n}').touch()
"#,
        ),
        Provider::Node => ("pair.test.cjs", NODE),
        _ => unreachable!(),
    };
    discover(root, provider, name, source, 3)
}

fn discover(
    root: &Path,
    provider: Provider,
    name: &str,
    source: &str,
    count: usize,
) -> (VsrAppState, Explorer) {
    fs::write(root.join(name), source).unwrap();
    if provider == Provider::Node {
        fs::write(
            root.join("other.test.cjs"),
            r#"const { test } = require('node:test');
require('node:fs').writeFileSync('side-effect', 'imported');
test('one', () => { throw Error('wrong file'); });
"#,
        )
        .unwrap();
    } else {
        fs::write(
            root.join("test_other.py"),
            r#"from pathlib import Path
import unittest
if Path('armed').exists(): Path('side-effect').touch()
class Other(unittest.TestCase):
    def test_one(self): Path('side-effect').touch()
"#,
        )
        .unwrap();
    }
    let (state, mut model) = opened(root, name, provider);
    let report = state.runtime.block_on(run(root, provider, Action::Discover));
    assert_eq!(report.status, "Finished", "{}", report.output);
    assert_eq!(report.tests.len(), count, "{}", report.output);
    model.tree.filter = "@failed".into();
    model.receive(Action::Discover, report);
    fs::write(root.join("armed"), "").unwrap();
    (state, model)
}

fn opened(root: &Path, name: &str, provider: Provider) -> (VsrAppState, Explorer) {
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    state.workspace_root = Some(root.to_owned());
    state.active_view = crate::state::ActivityView::Testing;
    state.open_file(&root.join(name)).unwrap();
    let model = Explorer {
        provider,
        trusted: true,
        auto: auto::Auto::new(false),
        python: runner(root, provider).python,
        ..Explorer::new(root.to_owned())
    };
    (state, model)
}

#[test]
fn cursor_rejects_ambiguous_locations_multiple_carets_and_changed_sources() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let name = "test_pair.py";
    let path = root.join(name);
    let text = "class TestPair:\r\n    @mark\r\n    def test_я(self):\r\n        assert True\r\n";
    fs::write(&path, text).unwrap();
    let (mut state, mut model) = opened(&root, name, Provider::Pytest);
    let case = |line| Case { source: Some(Source { path: path.clone(), line }), ..Case::default() };
    let id = python_test("test_pair.py::TestPair::test_я[a::b]");
    model.tests.insert(id.clone(), case(2));
    current::pin(&root, &mut model.tests);
    let body = Position::new(3, 10);
    state.active_doc_mut().unwrap().set_cursor_position(body);
    let plan = current::Plan::at_cursor(&model, &state).unwrap();
    assert_eq!(plan.selection.ids, vec![id]);
    for (name, line) in [
        ("test_pair.py::Another::test_я", 2),
        ("test_pair.py::TestPair::test_я", 2),
        ("test_pair.py::TestPair::test_я[c]", 3),
        ("test_pair.py::TestPair::test_я[d]", 4),
    ] {
        model.tests.insert(python_test(name), case(line));
        current::pin(&root, &mut model.tests);
        assert!(current::Plan::at_cursor(&model, &state).is_err());
        model.tests.remove(&python_test(name));
    }
    state.active_doc_mut().unwrap().add_cursor_char(0);
    assert!(current::Plan::at_cursor(&model, &state).is_err());
    state.active_doc_mut().unwrap().set_selection(Position::zero(), body);
    assert!(current::Plan::at_cursor(&model, &state).is_err());
    state.active_doc_mut().unwrap().set_cursor_position(body);
    assert!(plan.current(&model, &state));
    fs::write(&path, text.replace("True", "None")).unwrap();
    assert!(plan.verify().is_err());
    state.active_doc_mut().unwrap().insert_text("x");
    assert!(!plan.current(&model, &state));
    assert!(current::Plan::at_cursor(&model, &state).is_err());
}

const PYTEST: &str = r#"from pathlib import Path
import pytest
cases = [0,1] if not Path('changed').exists() else [0,1,2]
@pytest.mark.parametrize('n', cases, ids=lambda n: f'case::[{n}]')
def test_number(n):
    Path(f'ran-{n}').touch()

def test_neighbor(): Path('neighbor').touch()
"#;

const UNITTEST: &str = r#"from pathlib import Path
import unittest
class Pair(unittest.TestCase):
    def test_one(self):
        Path('ran-0').touch()

    def test_two(self): Path('neighbor').touch()
"#;

fn run_at_cursor(provider: Provider) {
    if !python_available(provider) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("test folder");
    fs::create_dir(&root).unwrap();
    let (source, count, body) =
        if provider == Provider::Pytest { (PYTEST, 2, 5) } else { (UNITTEST, 1, 4) };
    let (mut state, mut model) = discover(&root, provider, "test_pair.py", source, count + 2);
    let ctx = egui::Context::default();
    for row in [0, body + 1] {
        state.active_doc_mut().unwrap().set_cursor_position(Position::new(row, 0));
        assert!(current::Plan::at_cursor(&model, &state).is_err());
    }
    for row in 3..=body {
        state.active_doc_mut().unwrap().set_cursor_position(Position::new(row, 2));
        let plan = current::Plan::at_cursor(&model, &state).unwrap();
        assert_eq!(plan.selection.ids.len(), count);
        assert_eq!(plan.cursor.unwrap().catalog.ids.len(), count + 1);
    }
    model.trusted = false;
    assert!(current::Plan::at_cursor(&model, &state).is_err());
    model.trusted = true;
    let stored = Arc::new(Mutex::new(model));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    crate::actions::execute_command(&mut state, &ctx, "testing.runAtCursor");
    assert!(matches!(state.overlay, Overlay::Testing));
    assert!(stored.lock().unwrap().pending.is_some());
    // Rerun must repeat the original selection, even after moving to the neighbor.
    state.active_doc_mut().unwrap().set_cursor_position(Position::new(body + 2, 2));
    for number in 1..=2 {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while stored.lock().unwrap().pending.is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
            poll(&mut state, &ctx);
        }
        let mut model = stored.lock().unwrap();
        assert_eq!(model.status, "Finished", "{}", model.output);
        assert_eq!(model.history.len(), number);
        assert_eq!(model.tree.filter, "@failed");
        assert_eq!(model.tests.values().filter(|c| c.status == Status::Passed).count(), count);
        assert_eq!(model.tests.values().filter(|c| c.status == Status::Ready).count(), 2);
        assert!(root.join("ran-0").exists());
        assert_eq!(root.join("ran-1").exists(), count == 2);
        assert!(!root.join("neighbor").exists() && !root.join("side-effect").exists());
        let Some(Action::File(plan)) = model.last.clone() else { panic!("Missing repeat plan") };
        assert!(plan.cursor.is_some());
        assert_eq!(plan.selection.ids.len(), count);
        assert_eq!(current::Plan::capture(&model, &state).unwrap().selection.ids.len(), count + 1);
        if number == 1 {
            model.start(&state, &ctx, Action::File(plan));
        }
    }
}

#[test]
fn cursor_command_runs_only_one_unittest_method_from_its_body() {
    run_at_cursor(Provider::Python);
}

#[test]
fn cursor_command_runs_all_pytest_parameters_without_neighbors() {
    run_at_cursor(Provider::Pytest);
}

#[test]
fn cursor_rejects_late_pytest_additions_and_repeated_items_before_their_bodies() {
    if !python_available(Provider::Pytest) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::write(
        root.join("conftest.py"),
        r#"import pytest
from pathlib import Path
removed = []

def pytest_deselected(items):
    removed.extend(items)

@pytest.hookimpl(tryfirst=True)
def pytest_runtestloop(session):
    if removed and not Path('during').exists():
        if Path('repeat').exists():
            session.items.append(session.items[0])
        else:
            session.items.extend(removed)

def pytest_runtest_setup(item):
    if removed and Path('during').exists() and len(item.session.items) == 2:
        item.session.items.append(removed[0])
"#,
    )
    .unwrap();
    let source =
        PYTEST.replace("Path(f'ran-{n}').touch()", "with open('calls', 'a') as f: f.write(str(n))");
    let (mut state, model) = discover(&root, Provider::Pytest, "test_pair.py", &source, 4);
    state.active_doc_mut().unwrap().set_cursor_position(Position::new(4, 0));
    for repeat in [false, true] {
        if repeat {
            fs::write(root.join("repeat"), "").unwrap();
        }
        fs::write(root.join("calls"), "").unwrap();
        let plan = Arc::new(current::Plan::at_cursor(&model, &state).unwrap());
        let report = state.runtime.block_on(run(&root, Provider::Pytest, Action::File(plan)));
        assert!(!root.join("neighbor").exists(), "unexpected neighbor: {}", report.output);
        assert_eq!(fs::read_to_string(root.join("calls")).unwrap(), "");
        assert_eq!(report.status, "Could not run tests", "{}", report.output);
        assert!(report.output.contains("selection changed"), "{}", report.output);
    }
    // A hook can also append a deselected item after the run has started.
    fs::write(root.join("during"), "").unwrap();
    let plan = Arc::new(current::Plan::at_cursor(&model, &state).unwrap());
    let report = state.runtime.block_on(run(&root, Provider::Pytest, Action::File(plan)));
    assert!(!root.join("neighbor").exists(), "unexpected neighbor: {}", report.output);
    assert_eq!(fs::read_to_string(root.join("calls")).unwrap(), "01");
    // Both intended tests already ran. Keep their results and mark the run
    // as failed, in contrast to an invalid selection before the first test.
    assert_eq!(report.tests.len(), 2);
    assert_eq!(report.status, "Failed", "{}", report.output);
    assert!(report.output.contains("selection changed"), "{}", report.output);
}

#[test]
fn cursor_rejects_changed_pytest_parameters_before_any_test_runs() {
    if !python_available(Provider::Pytest) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (mut state, model) = discover(&root, Provider::Pytest, "test_pair.py", PYTEST, 4);
    state.active_doc_mut().unwrap().set_cursor_position(Position::new(4, 0));
    let plan = Arc::new(current::Plan::at_cursor(&model, &state).unwrap());
    fs::write(root.join("changed"), "").unwrap();
    let report = state.runtime.block_on(run(&root, Provider::Pytest, Action::File(plan)));
    assert_eq!(report.status, "Could not run tests", "{}", report.output);
    assert!(report.output.contains("selection changed"), "{}", report.output);
    for name in ["ran-0", "ran-1", "ran-2", "neighbor", "side-effect"] {
        assert!(!root.join(name).exists(), "{name}");
    }
}

fn run_one_file(provider: Provider) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("folder with spaces");
    fs::create_dir(&root).unwrap();
    let (mut state, model) = fixture(&root, provider);
    let ctx = egui::Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let stored = Arc::new(Mutex::new(model));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    if provider == Provider::Python {
        click(&ctx, &mut state, "Run File");
    } else {
        crate::actions::execute_command(&mut state, &ctx, "testing.runCurrentFile");
        assert!(matches!(state.overlay, Overlay::Testing));
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while stored.lock().unwrap().pending.is_some() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
        poll(&mut state, &ctx);
    }
    let model = stored.lock().unwrap();
    assert_eq!(model.status, "Finished", "{}", model.output);
    assert_eq!(model.history.len(), 1, "{}", model.output);
    assert!(matches!(model.last, Some(Action::File(_))));
    assert_eq!(model.tests.values().filter(|c| c.status == Status::Passed).count(), 2);
    assert_eq!(model.tests.values().filter(|c| c.status == Status::Ready).count(), 1);
    assert!(root.join("ran-0").exists() && root.join("ran-1").exists());
    assert!(!root.join("side-effect").exists());
    assert_eq!(current::Plan::capture(&model, &state).unwrap().selection.ids.len(), 2);
}

#[test]
fn unittest_sidebar_runs_only_the_saved_module() {
    if python_available(Provider::Python) {
        run_one_file(Provider::Python);
    }
}

#[test]
fn pytest_command_includes_hidden_parameters_without_importing_neighbors() {
    if python_available(Provider::Pytest) {
        run_one_file(Provider::Pytest);
    }
}

#[test]
fn node_command_limits_duplicate_leaf_names_to_one_entry() {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() == Ok("1") {
        run_one_file(Provider::Node);
    }
}

#[test]
fn saved_file_checks_trust_root_revisions_and_rejects_late_reports() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (mut state, mut model) = fixture(&root, Provider::Node);
    let ctx = egui::Context::default();
    model.trusted = false;
    assert!(current::Plan::capture(&model, &state).is_err());
    model.trusted = true;
    model.in_container = true;
    assert!(current::Plan::capture(&model, &state).is_err());
    model.in_container = false;
    state.workspace_root = Some(root.join("another"));
    assert!(current::Plan::capture(&model, &state).is_err());
    state.workspace_root = Some(root.clone());
    let plan = Arc::new(current::Plan::capture(&model, &state).unwrap());
    assert_eq!(plan.selection.ids.len(), 2);
    plan.verify().unwrap();
    model.trusted = false;
    assert!(!plan.current(&model, &state));
    model.trusted = true;
    state.open_file(&root.join("armed")).unwrap();
    assert!(!plan.current(&model, &state));
    assert!(current::Plan::capture(&model, &state).is_err());
    state.open_file(&plan.path).unwrap();
    assert!(plan.current(&model, &state));
    fs::write(&plan.path, NODE.replace("two", "new")).unwrap();
    assert!(plan.verify().is_err());
    let refused = state.runtime.block_on(run(&root, Provider::Node, Action::File(plan.clone())));
    assert_eq!(refused.status, "Could not run tests");
    assert!(refused.output.contains(current::CHANGED), "{}", refused.output);
    fs::write(&plan.path, NODE).unwrap();
    let (cancel, mut cancelled) = oneshot::channel();
    let (sender, result) = oneshot::channel();
    model.pending = Some(Pending {
        action: Action::File(plan.clone()),
        changed: false,
        result,
        cancel: Some(cancel),
    });
    assert!(sender.send(Report { status: "Finished", ..Report::default() }).is_ok());
    state.active_doc_mut().unwrap().insert_text("x");
    model.poll(&mut state);
    assert!(cancelled.try_recv().is_ok());
    assert_eq!(model.status, current::CHANGED);
    assert!(model.last.is_none());
    assert!(model.history.is_empty());
    assert!(current::Plan::capture(&model, &state).is_err());
    model.start(&state, &ctx, Action::File(plan));
    assert!(model.pending.is_none());
    assert!(!root.join("side-effect").exists());
}

#[test]
fn cancel_or_saved_change_wins_over_a_queued_success() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (mut state, model) = fixture(&root, Provider::Node);
    let stored = Arc::new(Mutex::new(model));
    state.test_watch.observe(&stored);
    let mut model = stored.lock().unwrap();
    for changed in [false, true] {
        let plan = Arc::new(current::Plan::capture(&model, &state).unwrap());
        let (cancel, mut cancelled) = oneshot::channel();
        let (sender, result) = oneshot::channel();
        model.pending = Some(Pending {
            action: Action::File(plan.clone()),
            changed: false,
            result,
            cancel: Some(cancel),
        });
        assert!(sender.send(Report { status: "Finished", ..Report::default() }).is_ok());
        if changed {
            drop(model);
            state.test_watch.changed(std::slice::from_ref(&plan.path));
            model = stored.lock().unwrap();
        } else {
            model.stop();
        }
        assert!(cancelled.try_recv().is_ok());
        model.poll(&mut state);
        assert!(model.last.is_none() && model.pending.is_none() && model.history.is_empty());
        assert_eq!(model.status, if changed { current::CHANGED } else { "Cancelled" });
    }
}
