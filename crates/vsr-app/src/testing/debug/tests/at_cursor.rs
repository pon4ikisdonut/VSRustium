use super::*;
use crate::actions::execute_command;
use crate::testing::{current, Source};
use egui::{Event, Key, Modifiers};
use vsr_core::Position;

const COMMAND: &str = "testing.debugAtCursor";
const UNIT: &str = r#"from pathlib import Path
import unittest
class Pair(unittest.TestCase):
    def test_one(self):
        Path("marker").touch()
    def test_other(self):
        Path("wrong").touch()
"#;
const PYTEST: &str = r#"from pathlib import Path
import pytest
@pytest.mark.parametrize("x", [1], ids=["x :: literal"])
def test_one(x):
    Path("marker").touch()
def test_other():
    Path("wrong").touch()
"#;

#[test]
fn debug_at_cursor_requires_one_saved_definition_and_rechecks_source_and_selection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = root.join("test_sample.py");
    fs::write(&path, PYTEST).unwrap();
    let (ctx, mut app, stored) = setup(&root, Provider::Pytest);
    app.open_file(&path).unwrap();
    app.active_doc_mut().unwrap().set_cursor_position(Position::new(4, 8));
    let case =
        || Case { source: Some(Source { path: path.clone(), line: 3 }), ..Default::default() };
    let id = |suffix| TestId {
        target: Target::Python,
        name: format!("test_sample.py::test_one[{suffix}]").into(),
    };
    let first = id("x :: literal");
    {
        let mut guard = stored.lock().unwrap();
        let model = &mut *guard;
        model.tests.insert(first.clone(), case());
        model.tests.insert(id("second"), case());
        current::pin(&root, &mut model.tests);
        model.tree.filter = "@failed".into();
        model.tree.rebuild(model.provider, &model.tests);
        assert_eq!(model.tree.matched, 0);
    }
    execute_command(&mut app, &ctx, COMMAND);
    assert!(app.status_toast.as_ref().unwrap().message.contains("multiple cases"));
    let mut guard = stored.lock().unwrap();
    let model = &mut *guard;
    assert!(model.debug_review.is_none());
    model.tests.remove(&id("second"));
    let (test, target) = cursor::Target::capture(model, &app).unwrap();
    assert_eq!(test, first);
    assert!(target.current(model, &app, &test));
    model.trusted = false;
    assert!(!target.current(model, &app, &test));
    model.trusted = true;
    app.workspace_root = Some(root.join("other"));
    assert!(!target.current(model, &app, &test));
    app.workspace_root = Some(root.clone());
    model.in_container = true;
    assert!(!target.current(model, &app, &test));
    model.in_container = false;
    model.tree.filter.clear();
    assert!(!target.current(model, &app, &test));
    model.tree.filter = "@failed".into();
    app.active_doc_mut().unwrap().set_cursor_position(Position::new(4, 9));
    assert!(!target.current(model, &app, &test));
    app.active_doc_mut().unwrap().set_cursor_position(Position::new(4, 8));
    assert!(target.current(model, &app, &test));
    fs::write(&path, format!("{PYTEST}# changed\n")).unwrap();
    assert!(cursor::Target::capture(model, &app).is_err());
    fs::write(&path, PYTEST).unwrap();
    model.python = "./missing/python".into();
    drop(guard);
    execute_command(&mut app, &ctx, COMMAND);
    assert!(app.status_toast.as_ref().unwrap().message.contains("Cannot find executable"));
    app.active_doc_mut().unwrap().insert_text("x");
    execute_command(&mut app, &ctx, COMMAND);
    assert!(app.status_toast.as_ref().unwrap().message.contains("Save"));
    assert!(stored.lock().unwrap().debug_review.is_none());
    assert!(!app.dap_host.has_session() && !root.join("marker").exists());
}

fn palette(ctx: &Context, app: &mut VsrAppState) {
    execute_command(app, ctx, "workbench.action.showCommands");
    let enter = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    for events in [vec![], vec![Event::Text("Testing: Debug Test at Cursor".into())], vec![enter]] {
        let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            crate::ui::overlays::show(app, ctx)
        });
    }
    assert_eq!(app.overlay, Overlay::None);
}

#[test]
fn live_debugpy_at_cursor_reviews_the_hidden_case_and_stops_only_in_that_test() {
    if std::env::var("VSRUSTIUM_TEST_DEBUGPY").as_deref() != Ok("1") {
        return;
    }
    let Ok(python) = std::env::var("VSRUSTIUM_TEST_PYTHON") else { return };
    for (provider, source) in [(Provider::Python, UNIT), (Provider::Pytest, PYTEST)] {
        let temp = tempfile::Builder::new().prefix("debug at cursor ").tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let path = root.join("test_sample.py");
        fs::write(&path, source).unwrap();
        fs::write(
            root.join("test_neighbor.py"),
            "from pathlib import Path\nif Path('armed').exists(): Path('imported').touch()\n",
        )
        .unwrap();
        let (ctx, mut app, stored) = setup(&root, provider);
        stored.lock().unwrap().python.clone_from(&python);
        app.open_file(&path).unwrap();
        app.active_doc_mut().unwrap().breakpoints.insert(4);
        app.active_doc_mut().unwrap().set_cursor_position(Position::new(4, 8));
        click(&ctx, &mut app, "Discover");
        let start = Instant::now();
        while stored.lock().unwrap().pending.is_some() {
            assert!(start.elapsed() < Duration::from_secs(30));
            poll(&mut app, &ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
        fs::write(root.join("armed"), "").unwrap();
        click(&ctx, &mut app, "test_other");
        {
            let mut guard = stored.lock().unwrap();
            let model = &mut *guard;
            model.tree.filter = "test_other".into();
            model.tree.rebuild(model.provider, &model.tests);
            assert_eq!(model.tree.matched, 1);
        }
        palette(&ctx, &mut app);
        assert!(!app.dap_host.has_session());
        assert!(stored.lock().unwrap().debug_review.as_ref().unwrap().at_cursor());
        click(&ctx, &mut app, "Cancel");
        assert!(stored.lock().unwrap().debug_review.is_none());
        assert!(!app.dap_host.has_session());
        execute_command(&mut app, &ctx, COMMAND);
        {
            let mut model = stored.lock().unwrap();
            assert!(model.debug_review.is_some());
            model.provider =
                if provider == Provider::Python { Provider::Pytest } else { Provider::Python };
            discard_stale(&mut model, &app);
            assert!(model.debug_review.is_none());
            model.provider = provider;
        }
        execute_command(&mut app, &ctx, COMMAND);
        app.dap_host.shutdown_session();
        poll(&mut app, &ctx);
        assert!(stored.lock().unwrap().debug_review.is_none());
        execute_command(&mut app, &ctx, COMMAND);
        app.active_doc_mut().unwrap().set_cursor_position(Position::new(4, 10));
        poll(&mut app, &ctx);
        assert!(stored.lock().unwrap().debug_review.is_none());
        execute_command(&mut app, &ctx, COMMAND);
        fs::write(&path, format!("{source}# changed after review\n")).unwrap();
        assert!(confirm(&mut stored.lock().unwrap(), &mut app).is_err());
        assert!(!app.dap_host.has_session());
        fs::write(&path, source).unwrap();
        execute_command(&mut app, &ctx, COMMAND);
        {
            let model = stored.lock().unwrap();
            let review = model.debug_review.as_ref().unwrap();
            assert!(review.test.name.contains("test_one"));
            assert_eq!(model.tree.filter, "test_other");
            assert!(model.tree.selected_test().unwrap().name.contains("test_other"));
            assert!(model.pending.is_none() && model.history.is_empty());
        }
        click(&ctx, &mut app, "Start Debugging");
        let session = app.dap_host.session().expect("explicitly confirmed session");
        wait_for(&mut app, |app| app.debug.stack_frames.first().is_some_and(|f| f.line == 5));
        assert_eq!(
            app.debug.stack_frames[0].source_path.as_ref().unwrap().canonicalize().unwrap(),
            path
        );
        assert!(!root.join("marker").exists());
        app.debug_control("continue");
        wait_for(&mut app, |app| !app.dap_host.has_session() && Arc::strong_count(&session) == 1);
        assert!(root.join("marker").exists());
        assert!(!root.join("wrong").exists() && !root.join("imported").exists());
    }
}
