use super::*;
use crate::actions::execute_command;
use crate::state::ActivityView;
use egui::{Event, Key, Modifiers, RawInput, Rect};

fn setup(root: &Path) -> (Context, VsrAppState, Arc<Mutex<Explorer>>) {
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    state.workspace_root = Some(root.to_owned());
    state.folders = vec![(root.to_owned(), "Tests".into())];
    state.sidebar_visible = false;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let stored = explorer(&mut state, &ctx);
    {
        let mut model = stored.lock().unwrap();
        model.poll(&mut state);
        model.provider = Provider::Python;
        model.python = runner(root, Provider::Python).python;
        model.auto.enabled = false;
    }
    (ctx, state, stored)
}

fn palette(ctx: &Context, state: &mut VsrAppState, title: &str) {
    execute_command(state, ctx, "workbench.action.showCommands");
    let key = |pressed| Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    for events in
        [vec![], vec![Event::Text(format!("Testing: {title}"))], vec![key(true), key(false)]]
    {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640., 400.))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| crate::ui::overlays::show(state, ctx));
    }
    assert_eq!(state.overlay, Overlay::None);
    assert!(state.sidebar_visible && state.active_view == ActivityView::Testing);
}

#[test]
fn palette_reruns_only_the_saved_failures_even_after_refiltering_and_viewing_history() {
    if !python_available(Provider::Python) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::write(
        root.join("test_commands.py"),
        r#"import unittest
from pathlib import Path
class Pair(unittest.TestCase):
    def test_bad(self):
        with Path('calls').open('a') as f: f.write('b')
        self.assertTrue(Path('fixed').exists())
    def test_good(self):
        with Path('calls').open('a') as f: f.write('g')
"#,
    )
    .unwrap();
    let (ctx, mut state, stored) = setup(&root);
    let calls = root.join("calls");
    let run = |state: &mut VsrAppState, title| {
        palette(&ctx, state, title);
        assert!(stored.lock().unwrap().pending.is_some());
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while stored.lock().unwrap().pending.is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
            poll(state, &ctx);
        }
    };
    palette(&ctx, &mut state, "Run All Tests");
    assert!(stored.lock().unwrap().status.contains("Trust") && !calls.exists());
    click(&ctx, &mut state, "I trust this folder. Discovery and tests run project code.");
    assert!(stored.lock().unwrap().pending.is_none() && !calls.exists());
    run(&mut state, "Run All Tests");
    assert_eq!(fs::read_to_string(&calls).unwrap(), "bg");
    fs::write(root.join("fixed"), "").unwrap();
    click(&ctx, &mut state, "Filter tests · @failed");
    frame(&ctx, &mut state, vec![Event::Paste("@passed test_good".into())]);
    assert_eq!(stored.lock().unwrap().tree.matched, 1);
    run(&mut state, "Rerun Failed Tests");
    assert_eq!(fs::read_to_string(&calls).unwrap(), "bgb");
    click(&ctx, &mut state, "Clear Filter");
    click(&ctx, &mut state, "History");
    assert!(stored.lock().unwrap().history.visible());
    run(&mut state, "Rerun Last Run");
    assert_eq!(fs::read_to_string(&calls).unwrap(), "bgbb");
    {
        let model = stored.lock().unwrap();
        assert!(!model.history.visible() && model.history.len() == 3);
        assert!(model.tree.failed.is_empty() && model.tree.matched == 2);
        assert!(
            matches!(&model.last, Some(Action::Selected(ids)) if ids.as_slice() == [python_test("test_commands.Pair.test_bad")])
        );
    }
    palette(&ctx, &mut state, "Rerun Failed Tests");
    let model = stored.lock().unwrap();
    assert!(model.pending.is_none() && model.status == "Finished" && model.output_run.is_some());
    assert!(state.status_toast.as_ref().unwrap().message.contains("No failed"));
}

#[test]
fn palette_cancel_wins_over_queued_result_without_changing_the_previous_selection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (ctx, mut state, stored) = setup(&root);
    let previous = python_test("module.Pair.original");
    let (cancel, mut signal) = oneshot::channel();
    let (sender, result) = oneshot::channel();
    {
        let mut model = stored.lock().unwrap();
        model.trusted = true;
        model.last = Some(Action::Selected(vec![previous.clone()]));
        model.pending =
            Some(Pending { action: Action::All, changed: false, result, cancel: Some(cancel) });
        model.status = "Running…";
    }
    assert!(sender.send(Report { status: "Finished", ..Report::default() }).is_ok());
    palette(&ctx, &mut state, "Run All Tests");
    assert_eq!(stored.lock().unwrap().status, "Running…");
    palette(&ctx, &mut state, "Cancel Test Run");
    assert_eq!(signal.try_recv(), Ok(()));
    assert_eq!(stored.lock().unwrap().status, "Cancelling…");
    poll(&mut state, &ctx);
    let model = stored.lock().unwrap();
    assert_eq!(model.status, "Cancelled");
    assert!(model.trusted && model.pending.is_none() && model.history.is_empty());
    assert!(
        matches!(&model.last, Some(Action::Selected(ids)) if ids == std::slice::from_ref(&previous))
    );
}

#[test]
fn rerun_commands_reject_stale_selections_and_cannot_replay_a_different_session() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (ctx, mut state, stored) = setup(&root);
    for id in
        ["testing.reRunLastRun", "testing.reRunFailTests", "testing.cancelRun", "testing.runAll"]
    {
        assert!(vsr_core::find_command(id).is_some());
    }
    let test = python_test("module.Pair.one");
    {
        let mut model = stored.lock().unwrap();
        model.trusted = true;
        model.last = Some(Action::Selected(vec![test.clone()]));
    }
    execute_command(&mut state, &ctx, "testing.reRunLastRun");
    {
        let mut model = stored.lock().unwrap();
        assert!(model.pending.is_none() && model.status.contains("selection changed"));
        model.receive(
            Action::All,
            Report {
                status: "Failed",
                tests: Cases::from([(test, Case { status: Status::Failed, ..Case::default() })]),
                ..Report::default()
            },
        );
    }
    state.test_watch.changed(&[root.join("test_commands.py")]);
    for command in ["testing.reRunFailTests", "testing.reRunLastRun"] {
        execute_command(&mut state, &ctx, command);
        let model = stored.lock().unwrap();
        assert!(model.pending.is_none() && model.status.contains("Discover"));
    }
    state.overlay = Overlay::ExtensionTrust;
    execute_command(&mut state, &ctx, "testing.runAll");
    assert!(stored.lock().unwrap().pending.is_none());
    assert_eq!(state.overlay, Overlay::ExtensionTrust);
    state.overlay = Overlay::None;
    let second = root.join("other");
    fs::create_dir(&second).unwrap();
    state.workspace_root = Some(second.clone());
    execute_command(&mut state, &ctx, "testing.reRunLastRun");
    {
        let mut model = stored.lock().unwrap();
        assert_eq!(model.root, second);
        assert!(!model.trusted && model.pending.is_none() && model.last.is_none());
        model.trusted = true;
        model.last = Some(Action::All);
    }
    state.git = Default::default();
    execute_command(&mut state, &ctx, "testing.reRunLastRun");
    let model = stored.lock().unwrap();
    assert!(!model.trusted && model.pending.is_none() && model.last.is_none());
    assert!(model.history.is_empty());
}
