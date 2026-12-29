mod at_cursor;

use super::*;
use crate::state::PanelTab;
use crate::testing::tests::click;
use crate::testing::{poll, Case};
use egui::Context;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vsr_lsp::DapState;

fn setup(root: &Path, provider: Provider) -> (Context, VsrAppState, Arc<Mutex<Explorer>>) {
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    app.active_view = ActivityView::Testing;
    app.workspace_root = Some(root.to_path_buf());
    let model = Arc::new(Mutex::new(Explorer {
        provider,
        trusted: true,
        ..Explorer::new(root.to_path_buf())
    }));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), model.clone()));
    (ctx, app, model)
}

#[test]
fn debug_requires_one_current_local_test_and_a_separate_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (ctx, mut app, stored) = setup(&root, Provider::Python);
    let id = TestId { target: Target::Python, name: "test_module.Case.test_one".into() };
    {
        let mut guard = stored.lock().unwrap();
        let model = &mut *guard;
        model.tests.insert(id.clone(), Case::default());
        model.tree.rebuild(model.provider, &model.tests);
        assert!(selection(model, &app).is_err());
    }
    click(&ctx, &mut app, "Case (1)");
    assert!(selection(&stored.lock().unwrap(), &app).is_err());
    click(&ctx, &mut app, "test_one");
    let mut model = stored.lock().unwrap();
    assert_eq!(selection(&model, &app), Ok(&id));
    assert!(confirm(&mut model, &mut app).is_err());
    model.in_container = true;
    assert!(selection(&model, &app).is_err());
    model.in_container = false;
    model.trusted = false;
    assert!(selection(&model, &app).is_err());
    model.trusted = true;
    model.tests.get_mut(&id).unwrap().status = Status::Missing;
    assert!(selection(&model, &app).is_err());
    model.tests.get_mut(&id).unwrap().status = Status::Ready;
    app.workspace_root = Some(root.join("other"));
    assert!(selection(&model, &app).is_err());
    assert!(!app.dap_host.has_session());
}

#[test]
fn debug_rejects_flags_missing_executables_and_unknown_tests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (ctx, mut app, stored) = setup(&root, Provider::Pytest);
    for command in ["", "-c", "./missing/debugpy-adapter", "python\n-c"] {
        assert!(executable(command, &root).is_err());
    }
    {
        let mut guard = stored.lock().unwrap();
        let model = &mut *guard;
        let id = TestId { target: Target::Python, name: "--help::test_flag".into() };
        model.tests.insert(id, Case::default());
        model.tree.rebuild(model.provider, &model.tests);
    }
    click(&ctx, &mut app, "test_flag");
    assert!(selection(&stored.lock().unwrap(), &app).is_err());
    assert!(!app.dap_host.has_session());
}

fn wait_for(app: &mut VsrAppState, mut done: impl FnMut(&VsrAppState) -> bool) {
    let start = Instant::now();
    loop {
        app.drain_dap_messages();
        if done(app) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "DAP timeout: {}\n{}",
            app.debug.status_message,
            app.debug.console_lines.join("\n")
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn live_debugpy_stops_in_the_selected_test_and_honors_continue_and_stop() {
    if std::env::var("VSRUSTIUM_TEST_DEBUGPY").as_deref() != Ok("1") {
        return;
    }
    let Ok(python) = std::env::var("VSRUSTIUM_TEST_PYTHON") else { return };
    for (provider, label, source) in [
        (
            Provider::Python,
            "test_one",
            r#"from pathlib import Path
import sys, unittest
class Pair(unittest.TestCase):
    def test_one(self):
        marker = Path("marker")
        marker.write_text(sys.executable, encoding="utf-8")
    def test_other(self):
        Path("wrong").touch()
"#,
        ),
        (
            Provider::Pytest,
            "test_one[a :: --bad]",
            r#"from pathlib import Path
import sys, pytest
@pytest.mark.parametrize("x", [1, 2], ids=["a :: --bad", "other"])
def test_one(x):
    marker = Path("marker" if x == 1 else "wrong")
    marker.write_text(sys.executable, encoding="utf-8")
"#,
        ),
    ] {
        let temp = tempfile::Builder::new().prefix("debug tests ").tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let file = root.join("test_sample.py");
        fs::write(&file, source).unwrap();
        let (ctx, mut app, stored) = setup(&root, provider);
        stored.lock().unwrap().python.clone_from(&python);
        app.open_file(&file).unwrap();
        app.active_doc_mut().unwrap().breakpoints.insert(4); // DAP line 5
        click(&ctx, &mut app, "Discover");
        let start = Instant::now();
        while stored.lock().unwrap().pending.is_some() {
            assert!(start.elapsed() < Duration::from_secs(20));
            poll(&mut app, &ctx);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(stored.lock().unwrap().tests.len(), 2);
        click(&ctx, &mut app, label);
        click(&ctx, &mut app, "Debug Test");
        assert!(stored.lock().unwrap().debug_review.is_some());
        assert!(!app.dap_host.has_session());
        click(&ctx, &mut app, "Cancel");
        assert!(stored.lock().unwrap().debug_review.is_none());
        assert!(!app.dap_host.has_session());

        click(&ctx, &mut app, "Debug Test");
        {
            let mut model = stored.lock().unwrap();
            model.python.push(' ');
            assert!(confirm(&mut model, &mut app).is_err());
            model.python.clone_from(&python);
            assert!(model.debug_review.is_none());
        }
        assert!(!app.dap_host.has_session());
        for stop in [true, false] {
            app.active_view = ActivityView::Testing;
            click(&ctx, &mut app, "Debug Test");
            click(&ctx, &mut app, "Start Debugging");
            let session = app.dap_host.session().expect("debugpy must start after confirmation");
            assert!(stored.lock().unwrap().debug_review.is_none());
            assert_eq!(app.active_view, ActivityView::Debug);
            assert_eq!(app.active_panel_tab, PanelTab::DebugConsole);
            wait_for(&mut app, |app| app.debug.stack_frames.first().is_some_and(|f| f.line == 5));
            assert_eq!(app.debug.dap_state, Some(DapState::Stopped));
            let frame = &app.debug.stack_frames[0];
            assert_eq!(frame.source_path.as_ref().unwrap().canonicalize().unwrap(), file);
            assert!(!root.join("marker").exists());
            if stop {
                app.stop_debug_session();
            } else {
                // Sync another editor breakpoint while paused, then hit it.
                app.active_doc_mut().unwrap().breakpoints.insert(5);
                app.sync_breakpoints_for_file(&file);
                wait_for(&mut app, |app| {
                    app.debug.console_lines.iter().any(|line| line.ends_with(": 2 verified"))
                });
                app.debug_control("continue");
                wait_for(&mut app, |app| {
                    app.debug.stack_frames.first().is_some_and(|f| f.line == 6)
                });
                app.debug_control("continue");
            }
            wait_for(&mut app, |app| {
                !app.dap_host.has_session() && Arc::strong_count(&session) == 1
            });
            assert_eq!(app.runtime.block_on(session.state()), DapState::Terminated);
            assert!(!root.join("wrong").exists());
            assert_eq!(root.join("marker").exists(), !stop);
        }
        let reported = fs::read_to_string(root.join("marker")).unwrap();
        assert_eq!(Path::new(&reported), Path::new(&executable(&python, &root).unwrap()));
    }
}
