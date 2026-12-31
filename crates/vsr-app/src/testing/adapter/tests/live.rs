//! Exercise real CommonJS activation and Test Explorer's 232-point sidebar.
//! All workspaces, packages and profile files live under the temporary root.
use super::*;
mod on_save;
use crate::testing::{
    coverage, poll,
    tests::{click, frame},
};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

const FILE: &str = "задачи maths.txt";
const TRUST: &str = "I trust this folder and adapter. Discovery and tests can run project code.";

struct Fixture {
    state: VsrAppState,
    ctx: Context,
    stored: Arc<Mutex<Explorer>>,
    root: PathBuf,
    package: PathBuf,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn unloaded() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let root = base.join("проект tests");
        fs::create_dir(&root)?;
        fs::write(root.join(FILE), include_str!("../fixture/задачи maths.txt"))?;
        let mut state = VsrAppState::new_with_paths(
            None,
            crate::LogBuffer::default(),
            vsr_core::AppPaths::from_root_dirs(
                base.join("config"),
                base.join("data"),
                base.join("cache"),
            ),
        )?;
        state.workspace_root = Some(root.clone());
        state.folders = vec![(root.clone(), "Exercises".into())];
        state.active_view = crate::state::ActivityView::Testing;
        state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("private");
        let source = base.join("extension");
        fs::create_dir(&source)?;
        fs::write(source.join("package.json"), include_str!("../fixture/package.json"))?;
        fs::write(source.join("index.cjs"), include_str!("../fixture/index.cjs"))?;
        let package = crate::install::install_folder(&source, &state.paths.data_dir, None, None)?
            .package
            .unwrap()
            .path;
        state.refresh_extensions();
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        ctx.style_mut(|style| style.animation_time = 0.);
        let stored = Arc::new(Mutex::new(Explorer {
            provider: Provider::Extension,
            ..Explorer::new(root.clone())
        }));
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
        let mut result = Self { state, ctx, stored, root, package, _dir: dir };
        frame(&result.ctx, &mut result.state, Vec::new());
        assert!(adapters::available(&result.state).is_empty());
        assert!(!adapters::busy(&result.state));
        Ok(result)
    }

    fn new() -> Result<Self> {
        let mut result = Self::unloaded()?;
        // Simulate only the user's approval. All package and workspace checks run.
        adapters::approve_fixture(&mut result.state, &result.package)?;
        result.wait();
        assert_eq!(adapters::available(&result.state).len(), 1);
        assert_eq!(result.state.host.owner.as_deref(), Some("fixture.math"));
        result.click("Choose a controller");
        result.click("Fixture · fixture.math");
        result.click("Discover");
        assert!(!adapters::busy(&result.state));
        assert!(result.stored.lock().unwrap().tests.is_empty());
        result.click(TRUST);
        assert!(!adapters::busy(&result.state));
        result.click("Discover");
        result.wait();
        {
            let model = result.stored.lock().unwrap();
            assert_eq!(model.tests.len(), 5, "{}", model.output);
            assert!(model.history.is_empty());
        }
        Ok(result)
    }

    fn wait(&mut self) {
        let started = Instant::now();
        while adapters::busy(&self.state) || self.stored.lock().unwrap().pending.is_some() {
            assert!(started.elapsed() < Duration::from_secs(10));
            crate::host::poll(&mut self.state, &self.ctx);
            poll(&mut self.state, &self.ctx);
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    fn click(&mut self, label: &str) {
        click(&self.ctx, &mut self.state, label);
    }

    fn filter(&self, query: &str) {
        let model = &mut *self.stored.lock().unwrap();
        model.tree.filter = query.into();
        model.tree.refilter(model.provider, &model.tests, model.live.as_ref());
    }

    fn preview(&mut self, statuses: [&str; 3]) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            crate::host::poll(&mut self.state, &self.ctx);
            poll(&mut self.state, &self.ctx);
            {
                let model = self.stored.lock().unwrap();
                assert!(model.pending.is_some(), "{}", model.output);
                let preview = model.live.as_ref().expect("pending preview");
                let rows = model
                    .tests
                    .keys()
                    .filter_map(|id| {
                        preview.badge(id, &self.state.palette).map(|(status, _)| status)
                    })
                    .collect::<Vec<_>>();
                if rows == statuses {
                    assert!(model.history.is_empty() && model.output.is_empty());
                    assert!(model.tests.values().all(|case| case.status == Status::Ready));
                    assert!(self.state.workspace_diagnostics.is_empty());
                    break;
                }
                assert!(Instant::now() < deadline, "Expected {statuses:?}, saw {rows:?}");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn command(&mut self, id: &str) {
        crate::host::execute(&mut self.state, id);
        self.wait();
    }

    fn second_root(&mut self) -> Result<PathBuf> {
        let base = self.root.parent().unwrap();
        let other = base.join("second проект");
        fs::create_dir(&other)?;
        let source = other.join(FILE);
        fs::copy(self.root.join(FILE), &source)?;
        fs::write(other.join(format!("{FILE}.scoped")), "")?;
        let workspace = base.join("both.code-workspace");
        fs::write(&workspace, "{}")?;
        self.state.workspace_file = Some(workspace);
        self.state.folders.push((other.clone(), "Exercises".into()));
        assert!(self.state.open_file(&source).is_some());
        crate::host::poll(&mut self.state, &self.ctx);
        poll(&mut self.state, &self.ctx);
        Ok(other)
    }

    fn wait_review(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.state.overlay != crate::state::Overlay::ExtensionTrust {
            assert!(adapters::busy(&self.state) && Instant::now() < deadline);
            crate::host::poll(&mut self.state, &self.ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn choose_installed(&mut self, id: &str) {
        let previous = self.state.host.owner.clone();
        self.click("Installed extensions…");
        assert!(!adapters::busy(&self.state));
        self.click(id);
        self.wait_review();
        assert_eq!(self.state.host.owner, previous);
    }
}

fn install_without_controller(live: &mut Fixture) -> Result<PathBuf> {
    let package = live.root.parent().unwrap().join("no-tests");
    fs::create_dir(&package)?;
    fs::write(
        package.join("package.json"),
        r#"{"publisher":"fixture","name":"empty","version":"1.0.0","main":"index.cjs"}"#,
    )?;
    fs::write(package.join("index.cjs"), "exports.activate = () => {};")?;
    let installed =
        crate::install::install_folder(&package, &live.state.paths.data_dir, None, None)?
            .package
            .unwrap();
    live.state.refresh_extensions();
    Ok(installed.path)
}

#[test]
fn single_root_installed_picker_rejects_stale_identity_and_keeps_load_in_place() -> Result<()> {
    use crate::host::review::tests::press;
    let mut live = Fixture::unloaded()?;
    let position = |live: &mut Fixture, label: &str| {
        frame(&live.ctx, &mut live.state, vec![]).shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
    };
    let button = position(&mut live, "Load Extension…").unwrap();
    assert!(position(&mut live, "Installed extensions…").unwrap().y > button.y);
    let exact = adapters::installed(&live.state)[0].clone();
    let mut stale_id = exact.clone();
    stale_id.id = "fixture.changed".into();
    let mut stale_path = exact;
    stale_path.path = live.root.clone();
    for stale in [stale_id, stale_path] {
        adapters::load_installed(&mut live.state, stale);
        assert!(!adapters::busy(&live.state));
    }
    live.choose_installed("fixture.math");
    press(&mut live.state, &live.ctx, "Cancel");
    assert!(live.state.host.owner.is_none() && !adapters::busy(&live.state));
    live.choose_installed("fixture.math");
    live.state.extensions.set_workspace_disabled([live.package.clone()].into());
    press(&mut live.state, &live.ctx, "Trust and Run");
    assert!(live.state.host.owner.is_none() && !adapters::busy(&live.state));
    assert!(adapters::installed(&live.state).is_empty());
    assert!(position(&mut live, "Installed extensions…").is_none());
    assert_eq!(position(&mut live, "Load Extension…"), Some(button));
    Ok(())
}

#[test]
fn single_root_installed_picker_uses_the_shared_host_and_requires_separate_discovery() -> Result<()>
{
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::unloaded()?;
    let package = install_without_controller(&mut live)?;
    let approve = |live: &mut Fixture| {
        crate::host::review::tests::press(&mut live.state, &live.ctx, "Trust and Run");
        live.wait();
    };
    live.choose_installed("fixture.empty");
    fs::write(package.join("index.cjs"), "exports.activate = () => { return 1; };")?;
    approve(&mut live);
    assert!(live.state.status_toast.as_ref().unwrap().message.contains("changed"));
    assert!(live.state.host.owner.is_none());
    live.choose_installed("fixture.empty");
    approve(&mut live);
    assert_eq!(live.state.host.owner.as_deref(), Some("fixture.empty"));
    assert!(adapters::available(&live.state).is_empty());
    live.choose_installed("fixture.math");
    approve(&mut live);
    assert_eq!(live.state.host.owner.as_deref(), Some("fixture.math"));
    assert!(!live.state.host.commands.is_empty());
    live.click("Choose a controller");
    live.click("Fixture · fixture.math");
    live.click("Discover");
    assert!(!adapters::busy(&live.state));
    assert!(live.stored.lock().unwrap().tests.is_empty());
    live.click(TRUST);
    live.click("Discover");
    live.wait();
    assert_eq!(live.stored.lock().unwrap().tests.len(), 5);
    Ok(())
}

#[test]
fn multi_root_installed_picker_reviews_the_exact_package_before_loading() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    assert!(adapters::installed(&live.state).is_empty());
    live.second_root()?;
    let installed = install_without_controller(&mut live)?;
    let approve = |live: &mut Fixture| {
        crate::host::review::tests::press(&mut live.state, &live.ctx, "Trust and Load");
        live.wait();
    };
    live.choose_installed("fixture.math");
    live.state.extensions.set_workspace_disabled([live.package.clone()].into());
    approve(&mut live);
    assert!(live.state.host.owner.is_none());
    assert!(adapters::installed(&live.state).iter().all(|ext| ext.id != "fixture.math"));
    live.state.refresh_extensions();
    live.choose_installed("fixture.empty");
    fs::write(installed.join("index.cjs"), "exports.activate = () => { return 1; };")?;
    approve(&mut live);
    assert!(live.state.status_toast.as_ref().unwrap().message.contains("changed"));
    assert!(live.state.host.owner.is_none());
    live.choose_installed("fixture.empty");
    approve(&mut live);
    assert!(live
        .state
        .status_toast
        .as_ref()
        .unwrap()
        .message
        .contains("did not register a test controller"));
    assert!(live.state.host.owner.is_none());
    live.choose_installed("fixture.math");
    approve(&mut live);
    assert_eq!(live.state.host.owner.as_deref(), Some("fixture.math"));
    assert_eq!(adapters::available(&live.state).len(), 1);
    let model = live.stored.lock().unwrap();
    assert!(!model.trusted && model.tests.is_empty());
    Ok(())
}

#[test]
fn multi_root_adapter_requires_fresh_approval_and_revokes_a_running_group_on_switch() -> Result<()>
{
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    let previous = adapters::available(&live.state)[0].clone();
    let other = live.second_root()?;
    let source = other.join(FILE);
    // A normal extension retains the first root from activation. Its
    // registrations can never run as a scoped adapter in the second root.
    adapters::approve_fixture(&mut live.state, &live.package)?;
    live.wait();
    assert!(adapters::available(&live.state).is_empty());
    assert!(adapters::reload_candidate(&live.state).is_some());
    for button in ["Cancel", "Trust and Load"] {
        live.click("Reload for This Folder…");
        live.wait_review();
        crate::host::review::tests::press(&mut live.state, &live.ctx, button);
        live.wait();
        if button == "Cancel" {
            assert!(adapters::available(&live.state).is_empty());
            assert!(!live.state.host.commands.is_empty());
        }
    }
    assert!(live.state.host.commands.is_empty());
    let controller = adapters::available(&live.state)[0].clone();
    assert!(!adapters::current(&live.state, &previous));
    live.click("Choose a controller");
    live.click("Fixture · fixture.math");
    live.click("Discover");
    assert!(!adapters::busy(&live.state));
    live.click(TRUST);
    for (flag, expected) in
        [("missing", "missing its file"), ("escape", "outside the approved folder")]
    {
        let marker = other.join(format!("{FILE}.{flag}"));
        fs::write(&marker, "")?;
        live.click("Discover");
        live.wait();
        fs::remove_file(marker)?;
        let model = live.stored.lock().unwrap();
        assert!(model.tests.is_empty() && model.output.contains(expected), "{}", model.output);
    }
    live.click("Discover");
    live.wait();
    {
        let model = live.stored.lock().unwrap();
        assert_eq!(model.tests.len(), 5, "{}", model.output);
        assert!(model.tests.values().all(|c| c.source.as_ref().unwrap().path == source));
    }
    fs::write(other.join(format!("{FILE}.stream")), "")?;
    live.click("Run · Check");
    live.click("Suite · math");
    live.click("Arithmetic (3)");
    let plan = coverage::Selection::capture(&live.stored.lock().unwrap(), &live.state)
        .map_err(anyhow::Error::msg)?;
    live.click("Run All");
    live.preview(["Passed", "Running", "Queued"]);
    assert!(live.state.open_file(&live.root.join(FILE)).is_some());
    assert!(!adapters::current(&live.state, &controller));
    assert!(!plan.current(&live.stored.lock().unwrap(), &live.state));
    crate::host::poll(&mut live.state, &live.ctx);
    poll(&mut live.state, &live.ctx);
    // Returning before the cancellation reply cannot reuse either the
    // approval or the matching controller IDs of the previous process.
    assert!(live.state.open_file(&source).is_some());
    assert!(!adapters::current(&live.state, &controller));
    live.wait();
    let model = live.stored.lock().unwrap();
    assert!(adapters::available(&live.state).is_empty() && live.state.host.owner.is_none());
    assert!(model.live.is_none() && model.pending.is_none() && !model.trusted);
    assert!(model.tests.is_empty() && model.output.is_empty() && model.history.is_empty());
    assert!(live.state.workspace_diagnostics.is_empty());
    Ok(())
}

#[test]
fn live_test_progress_is_provisional_and_cannot_cross_cancel_or_rerun() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    live.click("Run · Check");
    live.click("Suite · math");
    for cancel in [true, false] {
        live.command("fixture.stream");
        live.click("Run All");
        live.preview(["Passed", "Running", "Queued"]);
        let output = frame(&live.ctx, &mut live.state, vec![]);
        let labels = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        for expected in ["1 / 3 completed", "Passed", "Running", "Queued"] {
            assert!(labels.contains(&expected), "{expected}: {labels:?}");
        }
        live.filter("@queued");
        assert_eq!(live.stored.lock().unwrap().tree.matched, 1);
        live.filter("@failed @running");
        assert_eq!(live.stored.lock().unwrap().tree.matched, 1);
        let gate = live.root.join(format!("{FILE}.continue-2"));
        fs::write(&gate, "")?;
        live.preview(["Passed", "Failed", "Running"]);
        {
            let model = live.stored.lock().unwrap();
            assert_eq!(model.tree.matched, 2);
            assert!(model.tree.failed.is_empty());
        }
        fs::remove_file(gate)?;
        live.filter("@failed");
        live.click("Fail");
        assert!(live.stored.lock().unwrap().tree.selected_test().is_some());
        if cancel {
            live.click("Cancel");
            assert!(live.stored.lock().unwrap().live.is_none());
            live.wait();
            let model = live.stored.lock().unwrap();
            assert_eq!(model.status, "Cancelled");
            assert_eq!(model.tree.matched, 0);
            assert!(!model.tree.has_selection());
            assert!(model.live.is_none() && model.output.is_empty() && model.history.is_empty());
            assert!(model.last.is_none() && model.tree.failed.is_empty());
            assert!(live.state.workspace_diagnostics.is_empty());
        } else {
            fs::write(live.root.join(format!("{FILE}.continue-3")), "")?;
            live.wait();
            let model = live.stored.lock().unwrap();
            assert_eq!(model.status, "Failed", "{}", model.output);
            assert!(model.live.is_none());
            assert_eq!(model.history.len(), 1);
            assert_eq!(model.tree.failed.len(), 1);
            assert_eq!(model.tree.matched, 1);
            assert_eq!(model.tree.selected_test(), model.tree.failed.first());
            assert_eq!(model.output.lines().collect::<Vec<_>>(), ["a/b → x", "a/b → y", "a/b → z"]);
            assert_eq!(model.tests.values().filter(|case| case.status == Status::Ready).count(), 2);
            assert!(live.state.workspace_diagnostics.contains_key(&live.root.join(FILE)));
        }
        live.filter("");
    }
    Ok(())
}

#[test]
fn live_test_progress_is_removed_when_a_reviewed_source_changes() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    live.click("Arithmetic (3)");
    live.command("fixture.stream");
    live.click("Run Group");
    live.preview(["Passed", "Running", "Queued"]);
    let source = live.root.join(FILE);
    fs::write(&source, "Changed during the run\n")?;
    live.state.test_watch.changed(&[source]);
    poll(&mut live.state, &live.ctx);
    assert!(live.stored.lock().unwrap().live.is_none());
    for step in [2, 3] {
        fs::write(live.root.join(format!("{FILE}.continue-{step}")), "")?;
    }
    live.wait();
    let model = live.stored.lock().unwrap();
    assert_eq!(model.status, "Adapter sources changed. Discover again.");
    assert!(model.live.is_none() && model.output.is_empty() && model.history.is_empty());
    assert!(model.tests.values().all(|case| case.status == Status::Ready));
    assert!(live.state.workspace_diagnostics.is_empty());
    Ok(())
}

#[test]
fn extension_tests_refresh_exact_ids_run_groups_failures_and_show_line_coverage() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    let source = live.root.join(FILE);
    live.click("Arithmetic (3)");
    live.click("Run Group");
    live.wait();
    {
        let model = live.stored.lock().unwrap();
        assert_eq!(model.status, "Failed", "{}", model.output);
        assert_eq!(model.tree.failed.len(), 1);
        assert_eq!(model.output.lines().collect::<Vec<_>>(), ["a/b → x", "a/b → y", "a/b → z"]);
        assert_eq!(model.tests.values().filter(|case| case.status == Status::Ready).count(), 2);
        assert_eq!(live.state.workspace_diagnostics[&source][0].range.start.line, 2);
        assert!(live.state.workspace_diagnostics[&source][0].message.contains("Expected: 3"));
    }
    live.click("Rerun Failed");
    live.wait();
    assert_eq!(live.stored.lock().unwrap().output.trim(), "a/b → y");
    live.click("Pass 1");
    let id = live.stored.lock().unwrap().tree.selected_test().unwrap().clone();
    let plan = coverage::Selection::capture(&live.stored.lock().unwrap(), &live.state)
        .map_err(anyhow::Error::msg)?;
    fs::write(live.root.join(format!("{FILE}.vary")), "")?;
    live.click("Discover");
    live.wait();
    {
        let model = live.stored.lock().unwrap();
        assert!(!plan.current(&model, &live.state));
        assert_eq!(model.tree.selected_test(), Some(&id));
        assert_eq!(model.tests[&id].label(&id), "Pass 2");
        assert_eq!(model.tests[&id].source.as_ref().unwrap().line, 2);
        assert!(!live.state.workspace_diagnostics.contains_key(&source));
    }
    live.click("Run Selected");
    live.wait();
    assert_eq!(live.stored.lock().unwrap().output.trim(), "a/b → x");
    live.click("Run with Coverage");
    live.wait();
    {
        let model = live.stored.lock().unwrap();
        assert_eq!(model.tests[&id].status, Status::Passed);
        assert_eq!(model.history.len(), 4);
        assert!(model.coverage.measured_file(Path::new(FILE)), "{}", model.output);
    }
    frame(&live.ctx, &mut live.state, vec![]);
    let output = frame(&live.ctx, &mut live.state, vec![]);
    let labels = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(labels.iter().any(|text| text.contains("1/3 lines")), "{labels:?}");
    assert!(labels.contains(&"Line 5"), "{labels:?}");
    assert_eq!(live.state.active_doc().unwrap().buffer.text(), "private");
    live.click("Line 5");
    assert_eq!(live.state.active_doc().unwrap().path.as_ref(), Some(&source));
    live.state.test_watch.changed(&[source]);
    let model = live.stored.lock().unwrap();
    assert!(!can_run(&model, &live.state));
    assert!(!model.coverage.measured_file(Path::new(FILE)));
    Ok(())
}

#[test]
fn palette_commands_keep_adapter_profile_and_never_replay_against_a_replacement() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    live.click("Run · Check");
    live.click("Suite · math");
    let invoke = |live: &mut Fixture, id| {
        crate::actions::execute_command(&mut live.state, &live.ctx, id);
    };
    live.command("fixture.stream");
    invoke(&mut live, "testing.runAll");
    live.preview(["Passed", "Running", "Queued"]);
    invoke(&mut live, "testing.cancelRun");
    live.wait();
    assert_eq!(live.stored.lock().unwrap().status, "Cancelled");
    assert!(live.stored.lock().unwrap().history.is_empty());
    invoke(&mut live, "testing.runAll");
    live.wait();
    assert_eq!(
        live.stored.lock().unwrap().output.lines().collect::<Vec<_>>(),
        ["a/b → x", "a/b → y", "a/b → z"]
    );
    live.filter("@passed");
    invoke(&mut live, "testing.reRunFailTests");
    live.wait();
    assert_eq!(live.stored.lock().unwrap().output.trim(), "a/b → y");
    live.filter("");
    invoke(&mut live, "testing.reRunLastRun");
    live.wait();
    assert_eq!(live.stored.lock().unwrap().output.trim(), "a/b → y");
    assert_eq!(live.stored.lock().unwrap().history.len(), 3);
    live.click("Run · Suite · math");
    live.click("Fast · quick");
    invoke(&mut live, "testing.reRunLastRun");
    assert!(!adapters::busy(&live.state));
    invoke(&mut live, "testing.runAll");
    live.wait();
    live.command("fixture.replace");
    invoke(&mut live, "testing.reRunLastRun");
    let model = live.stored.lock().unwrap();
    assert!(!model.trusted && model.last.is_none() && model.pending.is_none());
    assert!(!adapters::busy(&live.state));
    Ok(())
}

#[test]
fn tagged_profiles_filter_groups_coverage_and_reruns_without_changing_test_ids() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    live.click("Run · Check");
    live.click("Fast · quick");
    live.click("Arithmetic (3)");
    live.click("Run Group");
    live.wait();
    {
        let model = live.stored.lock().unwrap();
        assert_eq!(model.output.trim(), "a/b → x");
        assert_eq!(model.tests.len(), 5);
        assert_eq!(model.tests.values().filter(|case| case.status == Status::Ready).count(), 4);
    }
    live.click("Run All");
    live.wait();
    let both = live.stored.lock().unwrap().output.clone();
    assert_eq!(both.lines().collect::<Vec<_>>(), ["a → x", "a/b → x"]);
    live.command("fixture.cancelRun");
    live.click("Rerun");
    live.click("Cancel");
    live.wait();
    assert_eq!(live.stored.lock().unwrap().status, "Cancelled");
    live.click("Rerun");
    live.wait();
    assert_eq!(live.stored.lock().unwrap().output, format!("Observed cancelRun\r\n{both}"));
    live.click("Fail");
    live.click("Run Selected");
    assert!(!adapters::busy(&live.state));
    live.click("Arithmetic (3)");
    let old = coverage::Selection::capture(&live.stored.lock().unwrap(), &live.state)
        .map_err(anyhow::Error::msg)?;
    live.click("Coverage · Lines");
    live.click("Focus · quick");
    {
        let model = live.stored.lock().unwrap();
        assert!(!old.current(&model, &live.state));
        assert!(model.last.is_none());
    }
    // The queued badge hides x while coverage is running. It must not
    // invalidate the capture checked against the original tagged selection.
    live.filter("Arithmetic @ready");
    assert_eq!(live.stored.lock().unwrap().tree.selected_ids().len(), 3);
    live.click("Run with Coverage");
    live.wait();
    {
        let model = live.stored.lock().unwrap();
        assert_eq!(model.output.trim(), "a/b → x");
        assert!(model.coverage.measured_file(Path::new(FILE)));
        assert_eq!(model.tests.len(), 5);
    }
    live.click("Run · Fast · quick");
    live.click("Suite · math");
    live.filter("@passed");
    assert_eq!(live.stored.lock().unwrap().tree.matched, 0);
    live.click("Run All");
    live.wait();
    assert_eq!(
        live.stored.lock().unwrap().output.lines().collect::<Vec<_>>(),
        ["a/b → x", "a/b → y", "a/b → z"]
    );
    live.click("Rerun Failed");
    live.wait();
    assert_eq!(live.stored.lock().unwrap().output.trim(), "a/b → y");
    live.command("fixture.retag");
    live.click("Run All");
    live.wait();
    assert!(live.stored.lock().unwrap().output.contains("Test tags changed"));
    live.command("fixture.replace");
    let model = live.stored.lock().unwrap();
    assert!(!model.trusted && model.tests.is_empty() && model.history.is_empty());
    Ok(())
}

#[test]
fn changed_test_location_and_labels_require_rediscovery() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    for (command, reason) in [
        ("fixture.relocate", "Test location changed"),
        ("fixture.relabel", "labels changed"),
        ("fixture.renameDuringRun", "labels changed"),
    ] {
        live.command(command);
        live.click("Run All");
        live.wait();
        {
            let model = live.stored.lock().unwrap();
            assert!(model.output.contains(reason), "{command}: {}", model.output);
            assert!(model.tests.values().all(|case| case.status == Status::Ready));
            assert!(live.state.workspace_diagnostics.is_empty());
        }
        live.click("Discover");
        live.wait();
    }
    live.click("Run All");
    live.wait();
    let model = live.stored.lock().unwrap();
    assert_eq!(model.status, "Failed", "{}", model.output);
    assert_eq!(model.tests.values().filter(|case| case.source.is_some()).count(), 5);
    Ok(())
}

#[test]
fn extension_cooperative_cancel_keeps_host_and_drops_incomplete_results() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    for (mode, action) in [
        ("cancelRun", "Run All"),
        ("cancelRefresh", "Discover"),
        ("cancelDetails", "Run with Coverage"),
    ] {
        let mut live = Fixture::new()?;
        let original = adapters::available(&live.state)[0].clone();
        live.click("Pass 1");
        live.command(&format!("fixture.{mode}"));
        live.click(action);
        assert!(adapters::busy(&live.state));
        live.click("Cancel");
        live.wait();
        assert!(adapters::current(&live.state, &original), "{mode}");
        {
            let model = live.stored.lock().unwrap();
            assert!(model.trusted);
            assert_eq!(model.status, "Cancelled", "{mode}");
            assert!(model.output.is_empty() && model.history.is_empty());
            assert!(!model.coverage.measured_file(Path::new(FILE)));
            assert_eq!(can_run(&model, &live.state), mode != "cancelRefresh");
        }
        assert!(!live.state.workspace_diagnostics.contains_key(&live.root.join(FILE)));
        if mode == "cancelRefresh" {
            live.click("Discover");
            live.wait();
        }
        live.click("Run All");
        live.wait();
        let model = live.stored.lock().unwrap();
        assert!(model.output.contains(&format!("Observed {mode}")), "{mode}: {}", model.output);
        assert_eq!(model.history.len(), 1);
        assert_eq!(model.status, "Failed");
    }
    Ok(())
}

#[test]
fn extension_test_cancellation_replacement_errors_and_disable_revoke_authority() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    live.click("Pass 1");
    {
        let mut model = live.stored.lock().unwrap();
        let selection =
            coverage::Selection::capture(&model, &live.state).map_err(anyhow::Error::msg)?;
        model.in_container = true;
        assert!(!selection.current(&model, &live.state));
        assert!(submit(&model, &mut live.state, Action::All).is_err());
        model.in_container = false;
        assert!(submit(&model, &mut live.state, Action::Selected(Vec::new())).is_err());
        assert!(submit(
            &model,
            &mut live.state,
            Action::Selected(vec![TestId { target: Target::Python, name: "x".into() }])
        )
        .is_err());
        assert!(!adapters::busy(&live.state));
    }
    live.command("fixture.change");
    live.click("Run Selected");
    live.wait();
    assert!(live.stored.lock().unwrap().output.contains("Discover again"));
    live.click("Discover");
    live.wait();
    live.command("fixture.throw");
    live.click("Run All");
    live.wait();
    assert!(live.stored.lock().unwrap().output.contains("Fixture profile error"));
    let original = adapters::available(&live.state)[0].clone();
    live.command("fixture.hang");
    live.click("Run All");
    assert!(adapters::busy(&live.state));
    live.click("Cancel");
    live.wait();
    assert!(adapters::available(&live.state).is_empty());
    assert!(!live.stored.lock().unwrap().trusted);
    adapters::approve_fixture(&mut live.state, &live.package)?;
    live.wait();
    assert!(!adapters::current(&live.state, &original));
    live.click("Choose a controller");
    live.click("Fixture · fixture.math");
    live.click(TRUST);
    live.click("Discover");
    live.wait();
    live.click("Run All");
    live.wait();
    assert!(live.state.workspace_diagnostics.contains_key(&live.root.join(FILE)));
    crate::host::before_disable(&mut live.state, "fixture.math");
    poll(&mut live.state, &live.ctx);
    assert!(adapters::available(&live.state).is_empty());
    assert!(live.state.workspace_diagnostics.is_empty());
    let model = live.stored.lock().unwrap();
    assert!(!model.trusted && model.tests.is_empty() && model.history.is_empty());
    Ok(())
}

#[test]
fn extension_source_edit_without_watcher_and_root_switch_guard_pending_results() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    let file = live.root.join(FILE);
    let saved = fs::read_to_string(&file)?;
    fs::write(&file, saved.replace("2 + 3 = 5", "2 + 3 = 8"))?;
    live.click("Pass 1");
    live.click("Run Selected");
    live.wait();
    {
        let model = live.stored.lock().unwrap();
        assert!(model.output.contains("Test source changed"), "{}", model.output);
        assert!(model.history.is_empty() && model.tree.failed.is_empty());
    }
    fs::write(&file, saved)?;
    live.click("Run All");
    assert!(adapters::busy(&live.state));
    let next = live.root.join("other");
    fs::create_dir(&next)?;
    live.state.workspace_root = Some(next.clone());
    live.state.folders = vec![(next, "Other".into())];
    live.wait();
    let model = live.stored.lock().unwrap();
    assert!(!model.trusted && model.pending.is_none() && model.tests.is_empty());
    assert!(model.history.is_empty() && live.state.workspace_diagnostics.is_empty());
    assert!(adapters::available(&live.state).is_empty());
    Ok(())
}
