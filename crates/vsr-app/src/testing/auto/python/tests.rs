use super::*;
use crate::state::ActivityView;
use crate::testing::{
    auto::tests::{setup, wait_for},
    poll,
    tests::{click, frame},
    Action, Case, Status, Target, TestId,
};
use std::fs;
use std::time::Duration;

const FILE: &str = "from pathlib import Path\nPath(__file__).with_name('executed').touch()\n\
                   def test_one(): pass\n";

fn names(index: &Index) -> Vec<&str> {
    index.rows.iter().map(|row| row.label.as_str()).collect()
}

#[test]
fn python_syntax_conventions_exclude_helpers_and_never_evaluate_decorators() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let code = r#"import unittest as ut
from unittest import TestCase as Base
import pytest
from pathlib import Path
Path(__file__).with_name("executed").touch()
@pytest.mark.parametrize("x", [1,2])
async def test_ёж(x):
    def test_nested(): pass
    pass
@pytest.fixture()
def test_fixture(): pass
class TestNumbers:
    @pytest.mark.skip
    def test_method(self): pass
class Ordinary(Base):
    def test_case(self): pass
class Async(ut.IsolatedAsyncioTestCase):
    async def test_async(self): pass
class TestAbstract:
    def __init__(self): pass
    def test_skip(self): pass
class Helper:
    def test_fake(self): pass
"#;
    fs::write(root.join("test_unit.py"), code.replace('\n', "\r\n"))?;
    fs::write(root.join("x_test.py"), "def test_suffix(): pass")?;
    fs::write(
        root.join("testOld.py"),
        "import unittest\nclass Legacy(unittest.TestCase):\n def testOld(self): pass",
    )?;
    fs::write(root.join("regular.py"), FILE)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let pytest = scan(&root, Provider::Pytest, &cancel)?;
    assert_eq!(
        names(&pytest),
        [
            "test_ёж · test_unit.py:7",
            "TestNumbers.test_method · test_unit.py:14",
            "Ordinary.test_case · test_unit.py:16",
            "Async.test_async · test_unit.py:18",
            "test_suffix · x_test.py:1",
        ]
    );
    let cases = scan(&root, Provider::Python, &cancel)?;
    assert_eq!(
        names(&cases),
        [
            "Legacy.testOld · testOld.py:3",
            "Ordinary.test_case · test_unit.py:16",
            "Async.test_async · test_unit.py:18",
        ]
    );
    assert!(!root.join("executed").exists());
    Ok(())
}

#[test]
fn ignored_large_invalid_or_external_sources_do_not_supply_rows() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?.join("workspace");
    fs::create_dir(&root)?;
    fs::create_dir(root.join(".git"))?;
    fs::write(root.join(".gitignore"), "test_ignore.py\n")?;
    fs::write(root.join("test_ignore.py"), FILE)?;
    for folder in [".venv", "nested/__pycache__", "vendor", "target", "submodule", "nested/project"]
    {
        fs::create_dir_all(root.join(folder))?;
        fs::write(root.join(folder).join("test_skip.py"), FILE)?;
    }
    fs::write(root.join("submodule/.git"), "gitdir: ../.git/modules/submodule")?;
    fs::create_dir(root.join("nested/project/.git"))?;
    fs::write(root.join("test_bad.py"), "def test_(:")?;
    fs::write(root.join("test_binary.py"), b"\xff\0")?;
    fs::write(root.join("test_big.py"), vec![b' '; FILE_BYTES as usize + 1])?;
    fs::write(root.join("test_valid.py"), FILE)?;
    #[cfg(unix)]
    {
        let external = temp.path().join("outside");
        fs::create_dir(&external)?;
        fs::write(external.join("test_foreign.py"), FILE)?;
        std::os::unix::fs::symlink(external.join("test_foreign.py"), root.join("test_link.py"))?;
        std::os::unix::fs::symlink(external, root.join("linked"))?;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let index = scan(&root, Provider::Pytest, &cancel)?;
    assert_eq!(names(&index), ["test_one · test_valid.py:3"]);
    assert_eq!(index.skipped, 3);
    cancel.store(true, Ordering::Relaxed);
    assert!(
        matches!(scan(&root, Provider::Pytest, &cancel), Err(e) if e.kind() == io::ErrorKind::Interrupted)
    );
    Ok(())
}

#[test]
fn visible_python_preview_opens_lines_refuses_stale_clicks_and_preserves_runtime_ids() {
    let temp = tempfile::tempdir().unwrap();
    let (ctx, mut app, stored) = setup(temp.path());
    let root = app.workspace_root.clone().unwrap();
    let source = root.join("test_ui.py");
    fs::write(&source, FILE).unwrap();
    stored.lock().unwrap().provider = Provider::Pytest;
    let wait = |app: &mut VsrAppState| {
        let start = Instant::now();
        loop {
            frame(&ctx, app, Vec::new());
            let model = stored.lock().unwrap();
            assert!(model.pending.is_none() && !model.trusted);
            assert!(start.elapsed() < Duration::from_secs(8), "{:?}", model.auto.python.notice);
            if model.auto.python.index.is_some() {
                return;
            }
            drop(model);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait(&mut app);
    click(&ctx, &mut app, "Discover");
    click(&ctx, &mut app, "test_one · test_ui.py:3");
    let doc = app.active_doc().unwrap();
    assert_eq!(doc.path.as_ref(), Some(&source));
    assert_eq!(doc.primary_cursor().head, FILE.find("def test_one").unwrap());
    assert!(!root.join("executed").exists());
    fs::write(&source, FILE.replace("one", "two")).unwrap();
    click(&ctx, &mut app, "test_one · test_ui.py:3");
    {
        let model = stored.lock().unwrap();
        assert!(model.auto.python.index.is_none());
        assert!(model.auto.python.notice.as_ref().unwrap().contains("Source changed"));
        assert!(model.tests.is_empty() && model.history.is_empty());
    }
    let id = TestId { target: Target::Python, name: "test_ui.py::test_two[42]".into() };
    {
        let model = &mut *stored.lock().unwrap();
        model.auto.enabled = false;
        model.tests.insert(id.clone(), Case { status: Status::Failed, ..Case::default() });
        model.last = Some(Action::Selected(vec![id.clone()]));
        model.tree.rebuild(Provider::Pytest, &model.tests);
        model.files_changed(&[source], Instant::now());
    }
    click(&ctx, &mut app, "Refresh");
    wait(&mut app);
    let model = stored.lock().unwrap();
    assert!(model.auto.stale());
    assert_eq!(model.tests[&id].status, Status::Failed);
    assert_eq!(model.tree.failed.as_slice(), std::slice::from_ref(&id));
    assert!(matches!(&model.last, Some(Action::Selected(ids)) if ids == std::slice::from_ref(&id)));
    assert_eq!(names(model.auto.python.index.as_ref().unwrap()), ["test_two · test_ui.py:3"]);
    assert!(!root.join("executed").exists());
}

#[test]
fn background_preview_never_shifts_the_debug_controls_or_claims_their_cancel_button() {
    let temp = tempfile::tempdir().unwrap();
    let (ctx, mut app, stored) = setup(temp.path());
    let root = app.workspace_root.clone().unwrap();
    fs::write(root.join("test_ui.py"), FILE).unwrap();
    let (tx, result) = oneshot::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let model = &mut *stored.lock().unwrap();
        model.provider = Provider::Python;
        let id = TestId { target: Target::Python, name: "test_ui.Case.test_one".into() };
        model.tests.insert(id, Case::default());
        model.tree.rebuild(model.provider, &model.tests);
        model.auto.python.due = None;
        model.auto.python.scan = Some(Scan { cancel: cancel.clone(), result });
    }
    let locate = |app: &mut VsrAppState, label: &str| {
        let out = frame(&ctx, app, Vec::new());
        out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
    };
    frame(&ctx, &mut app, Vec::new());
    let debug = locate(&mut app, "Debug Test").unwrap();
    assert!(locate(&mut app, "Cancel Preview").unwrap().y > debug.y);
    assert!(locate(&mut app, "Cancel").is_none());
    assert!(tx.send(scan(&root, Provider::Python, &cancel)).is_ok());
    for _ in 0..3 {
        assert_eq!(locate(&mut app, "Debug Test"), Some(debug));
    }
    assert!(stored.lock().unwrap().auto.python.index.is_some());
}

#[test]
fn watcher_reloads_saved_definitions_and_switching_roots_drops_pending_work() {
    let temp = tempfile::tempdir().unwrap();
    let (ctx, mut app, stored) = setup(temp.path());
    let root = app.workspace_root.clone().unwrap();
    let source = root.join("test_ui.py");
    fs::write(&source, FILE).unwrap();
    app.open_folder(&root);
    app.active_view = ActivityView::Testing;
    app.sidebar_visible = true;
    stored.lock().unwrap().provider = Provider::Pytest;
    let wait = |app: &mut VsrAppState, text: &str| {
        wait_for(&ctx, app, &stored, |m| {
            m.auto.python.index.as_ref().is_some_and(|idx| names(idx) == [text])
        })
    };
    wait(&mut app, "test_one · test_ui.py:3");
    fs::write(&source, FILE.replace("one", "two")).unwrap();
    wait(&mut app, "test_two · test_ui.py:3");
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, result) = oneshot::channel();
    assert!(tx.send(Ok(Index::default())).is_ok());
    stored.lock().unwrap().auto.python.scan = Some(Scan { cancel: cancel.clone(), result });
    app.active_view = ActivityView::Explorer;
    poll(&mut app, &ctx);
    assert!(cancel.load(Ordering::Relaxed));
    let other = temp.path().join("other");
    fs::create_dir(&other).unwrap();
    app.workspace_root = Some(other.canonicalize().unwrap());
    app.folders.clear();
    poll(&mut app, &ctx);
    let model = stored.lock().unwrap();
    assert!(model.auto.python.index.is_none() && !model.trusted && model.pending.is_none());
    assert!(!root.join("executed").exists());
}
