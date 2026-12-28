mod node;

use super::{app, fixture};
use crate::testing::coverage::{eligible, Selection, DEFAULT_REPORT};
use crate::testing::tests::click;
use crate::testing::{
    poll, Action, Case, Explorer, Pending, Provider, Report, Source, Status, Target, TestId,
    VsrAppState,
};
use anyhow::Result;
use egui::Context;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

fn sidebar(root: &Path, provider: Provider) -> (Context, Arc<Mutex<Explorer>>) {
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    ctx.style_mut(|style| style.animation_time = 0.0);
    let stored = Arc::new(Mutex::new(Explorer { provider, ..Explorer::new(root.to_path_buf()) }));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    (ctx, stored)
}

#[test]
fn coverage_requires_current_trusted_selection_and_ignores_late_replies() -> Result<()> {
    let (_dir, root) = fixture()?;
    let mut state = app(&root)?;
    let (ctx, stored) = sidebar(&root, Provider::Python);
    let id = TestId { target: Target::Python, name: "test_demo.Pair.test_one".into() };
    let file = root.join("test_demo.py");
    fs::write(&file, "")?;
    {
        let mut lock = stored.lock().unwrap();
        let model = &mut *lock;
        let source = Some(Source { path: file.clone(), line: 1 });
        model.tests.insert(id.clone(), Case { source, ..Case::default() });
        model.tree.rebuild(model.provider, &model.tests);
    }
    click(&ctx, &mut state, "test_one");
    click(&ctx, &mut state, "Run with Coverage");
    {
        let mut model = stored.lock().unwrap();
        assert!(model.pending.is_none() && !model.trusted);
        assert!(Selection::capture(&model, &state).is_err());
        model.trusted = true;
        let plan = Arc::new(Selection::capture(&model, &state).unwrap());
        assert_eq!(plan.ids, std::slice::from_ref(&id));
        model.in_container = true;
        assert!(eligible(&model, &state).unwrap_err().contains("Dev Container"));
        model.start(&state, &ctx, Action::Coverage(plan.clone()));
        assert!(model.pending.is_none());
        model.in_container = false;
        model.provider = Provider::Rust;
        assert!(eligible(&model, &state).is_err());
        model.provider = Provider::Pytest;
        assert!(!plan.current(&model, &state));
        model.provider = Provider::Python;
        model.python.push(' ');
        model.start(&state, &ctx, Action::Coverage(plan.clone()));
        assert!(model.pending.is_none());
        model.python.pop();
        model.tests.get_mut(&id).unwrap().status = Status::Missing;
        assert!(Selection::capture(&model, &state).is_err());
        assert!(!plan.current(&model, &state));
        model.tests.get_mut(&id).unwrap().status = Status::Ready;
        state.workspace_root = Some(root.join("coverage"));
        assert!(!plan.current(&model, &state));
        state.workspace_root = Some(root.clone());
    }
    for action in [Action::Selected(vec![id.clone()]), Action::All, Action::Discover] {
        let (cancel, mut cancelled) = oneshot::channel();
        let (sender, result) = oneshot::channel();
        let mut model = stored.lock().unwrap();
        model.pending = Some(Pending { action, changed: false, result, cancel: Some(cancel) });
        assert!(sender.send(Report { status: "Finished", ..Report::default() }).is_ok());
        model.stop();
        assert_eq!(cancelled.try_recv(), Ok(()));
        model.poll(&mut state);
        assert_eq!(model.status, "Cancelled");
        assert!(model.pending.is_none() && model.last.is_none() && model.history.is_empty());
        assert_eq!(model.tests[&id].status, Status::Ready);
    }
    for edit in [false, true] {
        let (cancel, mut cancelled) = oneshot::channel();
        let (sender, result) = oneshot::channel();
        {
            let mut model = stored.lock().unwrap();
            let selection = Selection::capture(&model, &state).unwrap();
            let action = Action::Coverage(Arc::new(selection));
            model.pending = Some(Pending { action, changed: false, result, cancel: Some(cancel) });
            assert!(sender.send(Report { status: "Finished", ..Report::default() }).is_ok());
            if !edit {
                model.stop();
            }
        }
        if edit {
            state.test_watch.changed(std::slice::from_ref(&file));
        }
        assert_eq!(cancelled.try_recv(), Ok(()));
        poll(&mut state, &ctx);
        let model = stored.lock().unwrap();
        assert!(model.pending.is_none() && model.history.is_empty());
        assert!(!model.coverage.generated && model.coverage.error.is_none());
        assert_eq!(model.tests[&id].status, Status::Ready);
        assert_eq!(eligible(&model, &state).is_err(), edit);
    }
    Ok(())
}

fn wait_for_run(ctx: &Context, state: &mut VsrAppState, stored: &Mutex<Explorer>) {
    let start = Instant::now();
    while stored.lock().unwrap().pending.is_some() {
        assert!(start.elapsed() < Duration::from_secs(30), "test worker timed out");
        poll(state, ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn real_coverage_uses_one_exact_test_then_a_group_with_failures() -> Result<()> {
    let Ok(python) = std::env::var("VSRUSTIUM_TEST_COVERAGE_PYTHON") else { return Ok(()) };
    for (provider, test, group, source) in [
        (
            Provider::Python,
            "test_yes",
            "Pair (2)",
            r#"import unittest
from pathlib import Path
from subject import choose
class Pair(unittest.TestCase):
    def test_yes(self):
        self.assertTrue(choose(True))
    def test_no(self):
        self.assertTrue(choose(False))
class Other(unittest.TestCase):
    def test_wrong(self):
        Path("wrong").touch()
"#,
        ),
        (
            Provider::Pytest,
            "test_one[a :: b]",
            "TestPair (2)",
            r#"import pytest
from pathlib import Path
from subject import choose
class TestPair:
    @pytest.mark.parametrize("yes", [True, False], ids=["a :: b", "other"])
    def test_one(self, yes):
        assert choose(yes)
def test_wrong():
    Path("wrong").touch()
"#,
        ),
    ] {
        let (_dir, root) = fixture()?;
        let mut state = app(&root)?;
        let (ctx, stored) = sidebar(&root, provider);
        let file = root.join("test_sample.py");
        fs::write(&file, source)?;
        fs::write(
            root.join("subject.py"),
            "def choose(yes):\n    if yes:\n        return True\n    return False\n",
        )?;
        {
            let mut model = stored.lock().unwrap();
            model.python.clone_from(&python);
            model.trusted = true;
        }
        click(&ctx, &mut state, "Discover");
        wait_for_run(&ctx, &mut state, &stored);
        {
            let model = stored.lock().unwrap();
            assert_eq!(model.tests.len(), 3, "{}", model.output);
        }
        for name in [".coverage", ".coveragerc", DEFAULT_REPORT] {
            fs::write(root.join(name), "keep this file")?;
        }
        // A local module must not replace the installed coverage package.
        fs::write(root.join("coverage.py"), "raise RuntimeError('local coverage.py')\n")?;
        click(&ctx, &mut state, test);
        click(&ctx, &mut state, "Run with Coverage");
        wait_for_run(&ctx, &mut state, &stored);
        {
            let model = stored.lock().unwrap();
            assert_eq!(model.status, "Finished", "{}", model.output);
            let chosen = model.tree.selected_test().unwrap();
            assert!(chosen.name.ends_with(test));
            assert_eq!(model.tests[chosen].status, Status::Passed);
            assert_eq!(model.tests.values().filter(|c| c.status == Status::Ready).count(), 2);
            let report = model.coverage.report.as_ref().expect("generated coverage");
            let subject =
                report.files.iter().find(|f| f.relative == Path::new("subject.py")).unwrap();
            assert_eq!(subject.missed, [4]);
            assert!(model.coverage.generated && state.workspace_diagnostics.is_empty());
        }
        click(&ctx, &mut state, "Clear");
        click(&ctx, &mut state, group);
        click(&ctx, &mut state, "Run with Coverage");
        wait_for_run(&ctx, &mut state, &stored);
        {
            let model = stored.lock().unwrap();
            assert_eq!(model.status, "Failed", "{}", model.output);
            assert_eq!(model.tree.selected_ids().len(), 2);
            assert_eq!(model.history.len(), 2);
            assert_eq!(model.tree.failed.len(), 1);
            assert_eq!(state.workspace_diagnostics[&file].len(), 1);
            let report = model.coverage.report.as_ref().expect("coverage after a failed test");
            let subject =
                report.files.iter().find(|f| f.relative == Path::new("subject.py")).unwrap();
            assert!(subject.missed.is_empty(), "{subject:?}");
            assert!(
                matches!(&model.last, Some(Action::Selected(ids)) if ids == &model.tree.selected_ids())
            );
        }
        {
            let mut lock = stored.lock().unwrap();
            let model = &mut *lock;
            model.tree.filter = test.into();
            model.tree.rebuild(provider, &model.tests);
            let filtered = Selection::capture(model, &state).unwrap();
            assert_eq!(filtered.ids.len(), 1);
            assert!(filtered.ids[0].name.ends_with(test));
        }
        assert!(!root.join("wrong").exists());
        for name in [".coverage", ".coveragerc", DEFAULT_REPORT] {
            assert_eq!(fs::read_to_string(root.join(name))?, "keep this file");
        }
        state.test_watch.changed(&[file]);
        assert!(stored.lock().unwrap().coverage.report.is_none());
    }
    Ok(())
}
