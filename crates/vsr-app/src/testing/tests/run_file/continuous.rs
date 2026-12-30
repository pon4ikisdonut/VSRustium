use super::*;
use crate::actions::execute_command;
use std::time::Instant;

mod node;

const SAVE: &str = "workbench.action.files.save";
const REVIEW: &str = "Continuous Run…";
const ENABLE: &str = "Enable on Save";
const FILE: &str = "test_pair.py";

fn attach(
    mut app: VsrAppState,
    mut model: Explorer,
) -> (Context, VsrAppState, Arc<Mutex<Explorer>>) {
    app.active_view = crate::state::ActivityView::Testing;
    app.sidebar_visible = true;
    model.tree.filter.clear();
    model.tree.rebuild(model.provider, &model.tests);
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let stored = Arc::new(Mutex::new(model));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    (ctx, app, stored)
}

fn offline(root: &Path) -> (Context, VsrAppState, Arc<Mutex<Explorer>>) {
    let path = root.join(FILE);
    fs::write(&path, "def test_one(): pass\n").unwrap();
    let (state, mut model) = opened(root, FILE, Provider::Pytest);
    model.tests.insert(
        python_test("test_pair.py::test_one"),
        Case { source: Some(Source { path, line: 1 }), ..Case::default() },
    );
    current::pin(root, &mut model.tests);
    // Reviewed as a local executable, never launched by these tests.
    let exe = root.join("mock python.exe");
    fs::write(&exe, "original").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    }
    model.python = exe.to_str().unwrap().into();
    attach(state, model)
}

fn enable(ctx: &Context, app: &mut VsrAppState, stored: &Mutex<Explorer>) {
    click(ctx, app, REVIEW);
    assert!(stored.lock().unwrap().continuous.as_ref().is_some_and(|s| s.reviewing()));
    click(ctx, app, ENABLE);
    let model = stored.lock().unwrap();
    assert!(model.continuous.as_ref().is_some_and(|s| !s.reviewing()), "{}", model.status);
    assert!(model.pending.is_none());
}

#[test]
fn confirmation_binds_interpreter_filter_and_editor_and_is_not_persisted() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (ctx, mut app, stored) = offline(&root);
    click(&ctx, &mut app, REVIEW);
    click(&ctx, &mut app, "Cancel");
    assert!(stored.lock().unwrap().continuous.is_none());
    click(&ctx, &mut app, REVIEW);
    fs::write(root.join("mock python.exe"), "replaced").unwrap();
    click(&ctx, &mut app, ENABLE);
    assert!(stored.lock().unwrap().continuous.is_none());
    enable(&ctx, &mut app, &stored);
    click(&ctx, &mut app, "Turn Off");
    assert!(stored.lock().unwrap().continuous.is_none());
    enable(&ctx, &mut app, &stored);
    stored.lock().unwrap().tree.filter = "@failed".into();
    poll(&mut app, &ctx);
    assert!(stored.lock().unwrap().continuous.is_none());
    stored.lock().unwrap().tree.filter.clear();
    enable(&ctx, &mut app, &stored);
    stored.lock().unwrap().trusted = false;
    poll(&mut app, &ctx);
    stored.lock().unwrap().trusted = true;
    assert!(stored.lock().unwrap().continuous.is_none());
    enable(&ctx, &mut app, &stored);
    let tab = app.active_tab.unwrap();
    app.close_tab(tab);
    app.open_file(&root.join(FILE)).unwrap();
    poll(&mut app, &ctx);
    assert!(stored.lock().unwrap().continuous.is_none());
    assert!(crate::testing::explorer(&mut app, &Context::default())
        .lock()
        .unwrap()
        .continuous
        .is_none());
}

#[test]
fn only_successful_manual_saves_of_changed_content_are_eligible() {
    for mode in [
        "auto",
        "close",
        "conflict",
        "watcher",
        "profile",
        "root",
        "provider",
        "interpreter",
        "sidebar",
        "session",
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (ctx, mut app, stored) = offline(&root);
        enable(&ctx, &mut app, &stored);
        execute_command(&mut app, &ctx, SAVE);
        let tab = app.active_tab.unwrap();
        let path = root.join(FILE);
        app.test_watch.changed(std::slice::from_ref(&path));
        assert!(stored.lock().unwrap().continuous.is_some());
        assert!(stored.lock().unwrap().pending.is_none());
        app.active_doc_mut().unwrap().insert_text("# modified\n");
        match mode {
            "auto" => assert!(app.save_tab_inner(tab, false)),
            "close" => assert!(app.save_tab(tab)),
            "conflict" => {
                fs::write(&path, "# external change\n").unwrap();
                execute_command(&mut app, &ctx, SAVE);
                assert!(app.active_doc().unwrap().is_dirty());
            }
            "watcher" => {
                fs::write(&path, "# external change\n").unwrap();
                app.test_watch.changed(&[path]);
            }
            "profile" => {
                app.paths = vsr_core::AppPaths::from_root_dirs(
                    root.join("two"),
                    root.join("data2"),
                    root.join("cache2"),
                )
            }
            "root" => app.workspace_root = Some(root.join("other")),
            "sidebar" => app.sidebar_visible = false,
            "session" => app.git = Default::default(),
            "provider" => stored.lock().unwrap().provider = Provider::Python,
            "interpreter" => stored.lock().unwrap().python = "other".into(),
            _ => unreachable!(),
        }
        poll(&mut app, &ctx);
        let model = stored.lock().unwrap();
        assert!(model.continuous.is_none(), "{mode}");
        assert!(model.pending.is_none() && model.history.is_empty(), "{mode}");
    }
}

fn finish(app: &mut VsrAppState, ctx: &Context, stored: &Mutex<Explorer>) {
    let start = Instant::now();
    while stored.lock().unwrap().pending.is_some() {
        assert!(start.elapsed() < Duration::from_secs(30));
        poll(app, ctx);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn manual_saves_repeat_only_the_reviewed_file_and_reject_added_tests() {
    for provider in [Provider::Python, Provider::Pytest] {
        if !python_available(provider) {
            continue;
        }
        let temp = tempfile::Builder::new().prefix("watch tests ").tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (app, model) = fixture(&root, provider);
        let (ctx, mut app, stored) = attach(app, model);
        enable(&ctx, &mut app, &stored);
        assert!(!root.join("ran-0").exists());
        let path = root.join(FILE);
        let before = fs::read_to_string(&path).unwrap();
        for n in 1..=2 {
            let code = before.replace("ran-", &format!("run-{n}-"));
            app.active_doc_mut().unwrap().replace_all_text(&code);
            execute_command(&mut app, &ctx, SAVE);
            assert!(stored.lock().unwrap().pending.is_some());
            app.test_watch.changed(&[path.clone(), path.clone()]);
            finish(&mut app, &ctx, &stored);
            let model = stored.lock().unwrap();
            assert_eq!(model.status, "Finished", "{}", model.output);
            assert_eq!(model.history.len(), n);
            assert!(model.continuous.is_some());
            assert!(current::Plan::capture(&model, &app).is_ok());
            assert!(root.join(format!("run-{n}-0")).exists());
            assert!(root.join(format!("run-{n}-1")).exists());
            assert!(!root.join("side-effect").exists());
        }
        let added = if provider == Provider::Pytest {
            "\ndef test_new(): Path('wrong').touch()\n"
        } else {
            "\n    def test_new(self): Path('wrong').touch()\n"
        };
        app.active_doc_mut().unwrap().replace_all_text(&format!("{before}{added}"));
        execute_command(&mut app, &ctx, SAVE);
        finish(&mut app, &ctx, &stored);
        let model = stored.lock().unwrap();
        assert_eq!(model.status, "Could not run tests", "{}", model.output);
        assert!(model.continuous.is_none() && model.auto.stale());
        for name in ["wrong", "side-effect", "ran-0", "ran-1"] {
            assert!(!root.join(name).exists(), "{name}");
        }
    }
}

#[test]
fn cancel_or_a_second_edit_stops_the_worker_without_queueing_another_run() {
    if !python_available(Provider::Python) {
        return;
    }
    for cancel in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (app, model) = fixture(&root, Provider::Python);
        let (ctx, mut app, stored) = attach(app, model);
        enable(&ctx, &mut app, &stored);
        let code = app.active_doc().unwrap().buffer.text().replace(
            "Path('ran-0').touch()",
            "Path('started').touch(); __import__('time').sleep(15); Path('late').touch()",
        );
        app.active_doc_mut().unwrap().replace_all_text(&code);
        execute_command(&mut app, &ctx, SAVE);
        let start = Instant::now();
        while !root.join("started").exists() {
            assert!(start.elapsed() < Duration::from_secs(10));
            poll(&mut app, &ctx);
            assert!(stored.lock().unwrap().pending.is_some());
            std::thread::sleep(Duration::from_millis(10));
        }
        if cancel {
            click(&ctx, &mut app, "Turn Off");
        } else {
            app.active_doc_mut().unwrap().replace_all_text(&code.replace("sleep(15)", "sleep(0)"));
            execute_command(&mut app, &ctx, SAVE);
        }
        finish(&mut app, &ctx, &stored);
        let model = stored.lock().unwrap();
        assert!(model.continuous.is_none() && model.history.is_empty());
        assert_eq!(model.status, "Cancelled");
        assert!(!root.join("late").exists() && !root.join("ran-1").exists());
    }
}
