use super::*;
use crate::testing::tests::{click, frame};
use crate::testing::{poll, Case, Pending, Report, Source, Status, Target, TestId};
use std::fs;

const JS: &str = r#"const test = require("node:test");
require("node:fs").writeFileSync("executed", "bad");
test("first", () => {});
"#;
const TS: &str = r#"import {it} from "node:test";
const message: string = "safe";
it("second", () => {});
"#;

pub(super) fn setup(base: &Path) -> (Context, VsrAppState, Arc<Mutex<Explorer>>) {
    let root = base.join("project");
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let paths = vsr_core::AppPaths::from_root_dirs(
        base.join("config"),
        base.join("data"),
        base.join("cache"),
    );
    let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    app.workspace_root = Some(root.clone());
    app.active_view = ActivityView::Testing;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let stored = Arc::new(Mutex::new(Explorer { provider: Provider::Node, ..Explorer::new(root) }));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
    (ctx, app, stored)
}

pub(super) fn wait_for(
    ctx: &Context,
    app: &mut VsrAppState,
    stored: &Mutex<Explorer>,
    done: impl Fn(&Explorer) -> bool,
) {
    let start = Instant::now();
    loop {
        app.drain_async_messages();
        poll(app, ctx);
        frame(ctx, app, Vec::new());
        {
            let model = stored.lock().unwrap();
            assert!(model.pending.is_none(), "automatic discovery used an executable runner");
            if app.watcher.is_some() && model.auto.scan.is_none() && done(&model) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(12),
                "test list timeout: {:?}, {:?}",
                model.tests.keys(),
                model.auto.notice
            );
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn workspace_events_refresh_untrusted_js_and_ts_without_running_them() {
    let temp = tempfile::tempdir().unwrap();
    let (ctx, mut app, stored) = setup(temp.path());
    let root = app.workspace_root.clone().unwrap();
    let js = root.join("one.test.cjs");
    let ts = root.join("two.spec.mts");
    fs::write(&js, JS).unwrap();
    fs::write(root.join("large.test.js"), vec![b'x'; 1024 * 1024 + 1]).unwrap();
    app.open_folder(&root);
    wait_for(&ctx, &mut app, &stored, |m| m.tests.len() == 1);
    {
        let mut model = stored.lock().unwrap();
        assert!(!model.trusted);
        assert!(model.auto.notice.as_ref().unwrap().contains("Skipped 1"));
        let first = model.tests.values_mut().next().unwrap();
        assert_eq!(first.source.as_ref().unwrap().path, js);
        first.status = Status::Passed;
    }
    fs::write(&ts, TS).unwrap();
    wait_for(&ctx, &mut app, &stored, |m| m.tests.len() == 2);
    assert!(stored.lock().unwrap().tests.values().any(|case| case.status == Status::Passed));
    fs::write(&js, JS.replace("first", "updated")).unwrap();
    wait_for(&ctx, &mut app, &stored, |m| m.tests.keys().any(|id| id.name.as_ref() == "updated"));
    assert!(stored.lock().unwrap().tests.values().all(|case| case.status == Status::Ready));
    fs::remove_file(&js).unwrap();
    wait_for(&ctx, &mut app, &stored, |m| m.tests.len() == 1);
    assert_eq!(stored.lock().unwrap().tests.keys().next().unwrap().name.as_ref(), "second");

    click(&ctx, &mut app, "Auto Discover");
    assert!(!stored.lock().unwrap().auto.enabled);
    fs::remove_file(&ts).unwrap();
    wait_for(&ctx, &mut app, &stored, |m| m.auto.stale());
    assert_eq!(stored.lock().unwrap().tests.len(), 1);
    click(&ctx, &mut app, "Auto Discover");
    wait_for(&ctx, &mut app, &stored, |m| m.tests.is_empty() && !m.auto.stale());
    assert!(!root.join("executed").exists());
}

#[test]
fn manual_discover_reads_saved_files_without_trust_a_watcher_or_a_test_runner() {
    let temp = tempfile::tempdir().unwrap();
    let (ctx, mut app, stored) = setup(temp.path());
    let root = app.workspace_root.clone().unwrap();
    let file = root.join("one.test.cjs");
    fs::write(&file, JS).unwrap();
    assert!(app.watcher.is_none());
    stored.lock().unwrap().auto.enabled = false;
    let refresh = |app: &mut VsrAppState, name: &str| {
        click(&ctx, app, "Discover");
        let start = Instant::now();
        loop {
            frame(&ctx, app, Vec::new());
            let model = stored.lock().unwrap();
            assert!(model.pending.is_none(), "local discovery used a test runner");
            assert!(!model.trusted && !model.auto.enabled);
            if model.auto.scan.is_none() {
                assert_eq!(model.tests.len(), 1, "{:?}", model.auto.notice);
                assert_eq!(model.tests.keys().next().unwrap().name.as_ref(), name);
                assert!(!model.auto.stale());
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            drop(model);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    refresh(&mut app, "first");
    click(&ctx, &mut app, "first");
    click(&ctx, &mut app, "Run Selected");
    click(&ctx, &mut app, "Run All");
    {
        let mut model = stored.lock().unwrap();
        assert!(model.pending.is_none() && model.history.is_empty());
        assert_eq!(model.status, "Discovered");
        model.in_container = true;
        model.files_changed(std::slice::from_ref(&file), Instant::now());
        model.tick_auto(&mut app, &ctx, Instant::now() + DEBOUNCE * 2);
        assert!(model.auto.stale() && model.auto.scan.is_none());
    }
    fs::write(&file, JS.replace("first", "changed")).unwrap();
    refresh(&mut app, "changed");
    assert!(!root.join("executed").exists());
}

#[test]
fn manual_discover_drops_stale_scans_and_keeps_other_providers_gated() {
    let temp = tempfile::tempdir().unwrap();
    let (ctx, mut app, stored) = setup(temp.path());
    let file = app.workspace_root.as_ref().unwrap().join("one.test.cjs");
    fs::write(&file, JS).unwrap();
    let mut model = stored.lock().unwrap();
    model.auto.enabled = false;
    for provider in [Provider::Rust, Provider::Python, Provider::Pytest] {
        model.provider = provider;
        model.start(&app, &ctx, Action::Discover);
        assert!(model.pending.is_none() && model.auto.scan.is_none());
    }
    model.provider = Provider::Node;
    model.start(&app, &ctx, Action::All);
    assert!(model.pending.is_none() && model.auto.scan.is_none());
    model.start(&app, &ctx, Action::Discover);
    let old = model.auto.scan.as_ref().unwrap().cancel.clone();
    model.files_changed(&[file], Instant::now());
    assert!(old.load(Ordering::Relaxed));
    model.tick_auto(&mut app, &ctx, Instant::now() + DEBOUNCE * 2);
    assert!(model.auto.scan.is_none() && model.tests.is_empty());
    model.start(&app, &ctx, Action::Discover);
    let old = model.auto.scan.as_ref().unwrap().cancel.clone();
    app.workspace_root = None;
    model.poll(&mut app);
    assert!(old.load(Ordering::Relaxed));
    model.start(&app, &ctx, Action::Discover);
    assert!(model.pending.is_none() && model.auto.scan.is_none());
    assert!(!temp.path().join("project/executed").exists());
}

#[test]
fn late_events_preserve_results_only_for_the_same_source_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let (_, mut app, stored) = setup(temp.path());
    let root = app.workspace_root.clone().unwrap();
    let js = root.join("one.test.cjs");
    let other = root.join("other.test.cjs");
    fs::write(&js, JS).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut model = stored.lock().unwrap();
    let refresh = |model: &mut Explorer, app: &mut VsrAppState| {
        model.accept_scan(app, scan(&root, &cancel).unwrap());
    };
    refresh(&mut model, &mut app);
    model.tests.values_mut().next().unwrap().status = Status::Passed;
    // Simulate a notification for the original creation delivered after discovery.
    model.files_changed(std::slice::from_ref(&js), Instant::now());
    refresh(&mut model, &mut app);
    assert_eq!(model.tests.values().next().unwrap().status, Status::Passed);
    // The name and location still match but the test body changed. Even a
    // coalesced event mentioning only another file must drop that result.
    fs::write(&js, JS.replace("=> {}", "=> { throw Error() }")).unwrap();
    model.files_changed(&[other], Instant::now());
    refresh(&mut model, &mut app);
    assert_eq!(model.tests.values().next().unwrap().status, Status::Ready);
    assert!(!root.join("executed").exists());
}

#[test]
fn dynamic_results_follow_only_the_same_file_and_match_its_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let (_, mut app, stored) = setup(temp.path());
    let root = app.workspace_root.clone().unwrap();
    let file = root.join("one.test.cjs");
    let other = root.join("other.test.cjs");
    let contents = JS.replace(r#""first""#, r#""value" + 1"#);
    fs::write(&file, &contents).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut model = stored.lock().unwrap();
    let index = scan(&root, &cancel).unwrap();
    assert!(index.tests.is_empty());
    let revision = index.files["one.test.cjs"].clone();
    let id = TestId {
        target: Target::Node { file: "one.test.cjs".into(), suite: Arc::default() },
        name: "value1".into(),
    };
    let failed = || Case {
        node_revision: Some(revision.clone()),
        source: Some(Source { path: file.clone(), line: 3 }),
        status: Status::Failed,
        ..Case::default()
    };
    model.tests.insert(id.clone(), failed());
    let helper = TestId { name: "from helper".into(), target: id.target.clone() };
    let mut elsewhere = failed();
    elsewhere.source.as_mut().unwrap().path = root.join("helper.cjs");
    model.tests.insert(helper, elsewhere);
    model.last = Some(Action::Selected(vec![id.clone()]));
    // A queued notification from a prior save must not drop the failure.
    model.files_changed(std::slice::from_ref(&file), Instant::now());
    model.accept_scan(&mut app, index);
    assert_eq!(model.tree.failed, std::slice::from_ref(&id));
    assert!(model.last.is_some() && app.workspace_diagnostics.contains_key(&file));
    fs::write(&other, &contents).unwrap();
    model.files_changed(std::slice::from_ref(&other), Instant::now());
    model.accept_scan(&mut app, scan(&root, &cancel).unwrap());
    assert_eq!(model.tree.failed, std::slice::from_ref(&id));
    // A coalesced event can name only a sibling. The path still exists but
    // changed bytes invalidate both diagnostics and the selected rerun.
    fs::write(&file, format!("{contents}\n// new body")).unwrap();
    model.files_changed(&[other], Instant::now());
    model.accept_scan(&mut app, scan(&root, &cancel).unwrap());
    assert!(model.tests.is_empty() && model.last.is_none());
    assert!(!app.workspace_diagnostics.contains_key(&file));
    // A different path with identical bytes cannot take over the old result.
    model.tests.insert(id, failed());
    fs::remove_file(&file).unwrap();
    model.accept_scan(&mut app, scan(&root, &cancel).unwrap());
    assert!(model.tests.is_empty() && model.tree.failed.is_empty());
    assert!(!root.join("executed").exists());
}

#[test]
fn bursts_supersede_old_replies_and_a_hidden_view_does_no_scanning() {
    let temp = tempfile::tempdir().unwrap();
    let (ctx, mut app, stored) = setup(temp.path());
    let root = app.workspace_root.clone().unwrap();
    let other = temp.path().join("other");
    fs::create_dir(&other).unwrap();
    let other = other.canonicalize().unwrap();
    let file = root.join("one.test.js");
    fs::write(&file, JS).unwrap();
    fs::write(other.join("two.test.ts"), TS).unwrap();
    let now = Instant::now();
    let old = Arc::new(AtomicBool::new(false));
    let (tx, result) = oneshot::channel();
    {
        let mut model = stored.lock().unwrap();
        model.trusted = true;
        model.auto.fresh();
        model.auto.scan = Some(Scan { cancel: old.clone(), result });
        model.files_changed(
            &[
                other.join("two.test.ts"),
                root.join("helper.js"),
                root.join("node_modules/x.test.js"),
            ],
            now,
        );
        assert!(!old.load(Ordering::Relaxed));
        let mut delayed = scan(&root, &old).unwrap();
        delayed.skipped = 33;
        assert!(tx.send(Ok(delayed)).is_ok());
        model.files_changed(std::slice::from_ref(&file), now);
        assert!(old.load(Ordering::Relaxed));
        model.files_changed(&[file], now + DEBOUNCE / 2);
        model.tick_auto(&mut app, &ctx, now + DEBOUNCE);
        assert!(model.auto.scan.is_none());
        assert!(model.auto.notice.is_none());
        model.tick_auto(&mut app, &ctx, now + DEBOUNCE * 2);
        assert!(model.auto.scan.is_some());
    }
    app.active_view = ActivityView::Explorer;
    poll(&mut app, &ctx);
    poll(&mut app, &ctx);
    {
        let model = stored.lock().unwrap();
        assert!(model.auto.scan.is_none());
        assert!(model.auto.due.is_some());
        assert!(model.tests.is_empty());
    }
    app.workspace_root = Some(other.clone());
    poll(&mut app, &ctx);
    let mut model = stored.lock().unwrap();
    assert!(!model.trusted);
    assert_eq!(model.root, other);
    assert!(model.provider == Provider::Node && model.auto.enabled);
    model.tick_auto(&mut app, &ctx, Instant::now());
    assert!(model.auto.scan.is_none());
    app.active_view = ActivityView::Testing;
    model.tick_auto(&mut app, &ctx, Instant::now());
    let start = Instant::now();
    while model.auto.scan.is_some() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
        model.tick_auto(&mut app, &ctx, Instant::now());
    }
    assert_eq!(model.tests.len(), 1);
    assert_eq!(model.tests.keys().next().unwrap().name.as_ref(), "second");
    assert!(!root.join("executed").exists());
}

#[test]
fn edits_mark_other_providers_stale_and_discard_late_manual_discovery() {
    let temp = tempfile::tempdir().unwrap();
    let (ctx, mut app, stored) = setup(temp.path());
    let root = app.workspace_root.clone().unwrap();
    app.test_watch.observe(&stored);
    assert!(!relevant(Provider::Rust, Path::new("Cargo.lock")));
    for (provider, filename) in [
        (Provider::Python, "test_sample.py"),
        (Provider::Pytest, "pyproject.toml"),
        (Provider::Rust, "src/lib.rs"),
    ] {
        let (tx, result) = oneshot::channel();
        {
            let mut model = stored.lock().unwrap();
            model.provider = provider;
            model.trusted = true;
            model.auto.fresh();
            model.pending =
                Some(Pending { action: Action::Discover, changed: false, result, cancel: None });
        }
        app.test_watch.changed(&[root.join(filename)]);
        let stale = TestId { target: Target::Python, name: "stale".into() };
        let mut report = Report { status: "Finished", ..Report::default() };
        report.tests.insert(stale, Case::default());
        assert!(tx.send(report).is_ok());
        poll(&mut app, &ctx);
        frame(&ctx, &mut app, Vec::new());
        let model = stored.lock().unwrap();
        assert!(model.auto.stale());
        assert!(model.pending.is_none() && model.auto.scan.is_none());
        assert!(model.tests.is_empty());
        assert_eq!(model.status, "Files changed during discovery");
    }
}
