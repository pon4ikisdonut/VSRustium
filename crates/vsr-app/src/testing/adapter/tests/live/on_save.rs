use super::*;
use crate::actions::execute_command;
use crate::testing::RunCommand;

const SAVE: &str = "workbench.action.files.save";
const REVIEW: &str = "Continuous Run…";
const ENABLE: &str = "Enable on Save";

impl Fixture {
    fn open_source(&mut self) {
        self.state.open_file(&self.root.join(FILE)).unwrap();
        self.state.active_view = crate::state::ActivityView::Testing;
        self.state.sidebar_visible = true;
    }

    fn approve_save(&mut self) {
        self.click(REVIEW);
        self.click(ENABLE);
        let model = self.stored.lock().unwrap();
        assert!(model.continuous.as_ref().is_some_and(|s| !s.reviewing()), "{}", model.status);
        assert!(model.pending.is_none());
    }

    fn edit_and_save(&mut self, from: &str, to: &str) {
        let doc = self.state.active_doc_mut().unwrap();
        let source = doc.buffer.text();
        assert!(source.contains(from));
        doc.replace_all_text(&source.replace(from, to));
        execute_command(&mut self.state, &self.ctx, SAVE);
        let model = self.stored.lock().unwrap();
        assert!(
            matches!(model.pending.as_ref().map(|p| &p.action), Some(Action::Discover)),
            "{}",
            model.status
        );
        assert!(model.adapter.index.is_none());
    }

    fn finish_refresh(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while self
            .stored
            .lock()
            .unwrap()
            .pending
            .as_ref()
            .is_some_and(|p| matches!(p.action, Action::Discover))
        {
            assert!(Instant::now() < deadline);
            crate::host::poll(&mut self.state, &self.ctx);
            poll(&mut self.state, &self.ctx);
            std::thread::sleep(Duration::from_millis(4));
        }
    }

    fn check_trigger(&mut self, kind: &str) {
        self.click("History");
        let output = frame(&self.ctx, &mut self.state, Vec::new());
        let label = format!("{} · {kind}", Provider::Extension.label());
        assert!(
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label)),
            "{label}"
        );
    }
}

#[test]
fn adapter_manual_save_rechecks_group_and_keeps_exact_reruns() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    live.open_source();
    live.click("Arithmetic (3)");
    live.click(REVIEW);
    live.click("Cancel");
    assert!(live.stored.lock().unwrap().continuous.is_none());
    live.approve_save();
    execute_command(&mut live.state, &live.ctx, SAVE);
    assert!(live.stored.lock().unwrap().pending.is_none());
    let source = live.root.join(FILE);
    for (n, from, to, expected) in
        [(1, "1 + 1 = 3", "1 + 1 = 2", "Finished"), (2, "1 + 1 = 2", "1 + 1 = 4", "Failed")]
    {
        live.edit_and_save(from, to);
        // A watch event for our own successful save must not schedule another request.
        live.state.test_watch.changed(std::slice::from_ref(&source));
        live.wait();
        let model = live.stored.lock().unwrap();
        assert_eq!(model.status, expected, "{}", model.output);
        assert_eq!(model.history.len(), n);
        assert!(model.continuous.is_some());
        assert_eq!(model.output.lines().collect::<Vec<_>>(), ["a/b → x", "a/b → y", "a/b → z"]);
        assert_eq!(model.tests.values().filter(|case| case.status == Status::Ready).count(), 2);
        assert_eq!(live.state.workspace_diagnostics.contains_key(&source), n == 2);
    }
    live.click("Rerun");
    live.wait();
    {
        let model = live.stored.lock().unwrap();
        assert!(model.continuous.is_none());
        assert_eq!(model.history.len(), 3);
        assert_eq!(model.output.lines().collect::<Vec<_>>(), ["a/b → x", "a/b → y", "a/b → z"]);
    }
    live.check_trigger("Run Selected");
    Ok(())
}

#[test]
fn adapter_manual_save_never_expands_a_tagged_selection_or_a_changed_catalog() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let mut live = Fixture::new()?;
    live.open_source();
    live.click("Run · Check");
    live.click("Fast · quick");
    live.click("Arithmetic (3)");
    assert!(crate::testing::adapter::on_save::eligible(&live.stored.lock().unwrap(), &live.state)
        .is_err());
    live.click("Pass 1");
    live.approve_save();
    live.edit_and_save("2 + 3 = 5", "2 + 3 = 6");
    live.wait();
    assert_eq!(live.stored.lock().unwrap().output.trim(), "a/b → x");
    live.check_trigger("Run on Save");

    let mut changed = Fixture::new()?;
    changed.open_source();
    changed.click("Fail");
    changed.approve_save();
    // Only the label of an *unselected* sibling changes during rediscovery.
    fs::write(changed.root.join(format!("{FILE}.vary")), "")?;
    changed.edit_and_save("1 + 1 = 3", "1 + 1 = 2");
    changed.finish_refresh();
    let model = changed.stored.lock().unwrap();
    assert!(model.pending.is_none() && model.continuous.is_none());
    assert!(model.history.is_empty() && model.auto.stale() && model.adapter.index.is_none());
    Ok(())
}

#[test]
fn adapter_manual_save_rejects_handler_swaps_during_rediscovery() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    for mode in ["swapRefresh", "swapResolver"] {
        let mut live = Fixture::new()?;
        live.open_source();
        live.click("Fail");
        live.command(&format!("fixture.{mode}"));
        live.approve_save();
        live.edit_and_save("1 + 1 = 3", "1 + 1 = 2");
        live.finish_refresh();
        {
            let model = live.stored.lock().unwrap();
            assert!(model.pending.is_none() && model.continuous.is_none(), "{mode}");
            assert!(
                model.history.is_empty() && model.auto.stale() && model.adapter.index.is_none()
            );
        }
        // Only now may the replacement resolver run. The fixture records
        // any earlier invocation in the next ordinary test report.
        live.click("Discover");
        live.wait();
        live.click("Run All");
        live.wait();
        let model = live.stored.lock().unwrap();
        assert_eq!(model.status, "Finished", "{}", model.output);
        assert!(!model.output.contains("unreviewed resolver"));
    }
    Ok(())
}

#[test]
fn adapter_manual_save_revokes_consent_and_cancels_both_phases() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    for (mode, filter) in [("cancelRefresh", false), ("cancelRefresh", true), ("cancelRun", false)]
    {
        let mut live = Fixture::new()?;
        live.open_source();
        let original = adapters::available(&live.state)[0].clone();
        live.click("Fail");
        live.approve_save();
        live.stored.lock().unwrap().trusted = false;
        poll(&mut live.state, &live.ctx);
        assert!(live.stored.lock().unwrap().continuous.is_none());
        live.stored.lock().unwrap().trusted = true;
        live.command(&format!("fixture.{mode}"));
        live.approve_save();
        live.edit_and_save("1 + 1 = 3", "1 + 1 = 2");
        if mode == "cancelRun" {
            live.finish_refresh();
            assert!(matches!(
                live.stored.lock().unwrap().pending.as_ref().map(|p| &p.action),
                Some(Action::Selected(_))
            ));
            live.state.active_doc_mut().unwrap().insert_text("a second edit");
            poll(&mut live.state, &live.ctx);
        } else if filter {
            live.filter("@failed");
            poll(&mut live.state, &live.ctx);
        } else {
            RunCommand::Cancel.execute(&mut live.state, &live.ctx);
        }
        live.wait();
        let model = live.stored.lock().unwrap();
        assert!(model.continuous.is_none() && model.history.is_empty());
        assert!(model.auto.stale() && model.live.is_none());
        assert!(adapters::current(&live.state, &original));
        assert!(live.state.workspace_diagnostics.is_empty());
    }
    Ok(())
}
