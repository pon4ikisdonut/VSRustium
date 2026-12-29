use super::*;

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
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    state.workspace_root = Some(root.to_owned());
    state.active_view = crate::state::ActivityView::Testing;
    state.open_file(&root.join(name)).unwrap();
    let mut model = Explorer {
        provider,
        trusted: true,
        auto: auto::Auto::new(false),
        python: runner(root, provider).python,
        ..Explorer::new(root.to_owned())
    };
    let report = state.runtime.block_on(run(root, provider, Action::Discover));
    assert_eq!(report.status, "Finished", "{}", report.output);
    assert_eq!(report.tests.len(), 3, "{}", report.output);
    model.tree.filter = "@failed".into();
    model.receive(Action::Discover, report);
    fs::write(root.join("armed"), "").unwrap();
    (state, model)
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
