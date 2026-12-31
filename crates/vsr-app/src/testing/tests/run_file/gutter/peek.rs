use super::*;

const FAILED: &str = "\u{ea87}";

impl Window {
    // Simulate a verified file report. These tests never start a Node or
    // Python process, even on machines that have those runners installed.
    fn fail_file(&mut self, incomplete: bool) {
        let mut model = self.model.lock().unwrap();
        let plan = current::Plan::capture(&model, &self.state).unwrap();
        let mut reply = Report { status: "Failed", incomplete, ..Default::default() };
        for id in &plan.selection.ids {
            let known = &model.tests[id];
            let message = format!("Failure {}\u{202e}!", id.name);
            reply.tests.insert(
                id.clone(),
                Case {
                    status: Status::Failed,
                    source: known.source.clone(),
                    node_revision: known.node_revision.clone(),
                    failure: Some(Failure { message, source: None }),
                    ..Case::default()
                },
            );
        }
        model.receive(Action::File(Arc::new(plan)), reply);
    }

    fn inspect(&mut self, pos: Pos2) -> FullOutput {
        self.draw(true, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.draw(
                true,
                vec![Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Secondary,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        self.draw(true, vec![])
    }
}

#[test]
fn test_gutter_peek_opens_exact_earlier_run_without_moving_or_executing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut win = Window::new(fixture(&root, Provider::Node));
    win.state.sidebar_visible = false;
    win.fail_file(false);
    {
        let mut model = win.model.lock().unwrap();
        let other = model
            .tests
            .iter()
            .find(|(_, case)| case.source.as_ref().unwrap().path.ends_with("other.test.cjs"))
            .unwrap()
            .0
            .clone();
        let mut reply = Report { status: "Finished", ..Default::default() };
        reply.tests.insert(other.clone(), Case { status: Status::Passed, ..Case::default() });
        model.receive(Action::Selected(vec![other]), reply);
        assert_eq!(model.output_run, Some(2));
    }
    let doc = win.state.active_doc_mut().unwrap();
    doc.set_selection(Position::new(0, 0), Position::new(0, 5));
    let cursor = doc.primary_cursor();
    let pos = icons(&win.draw(true, vec![]), FAILED)[1];
    let out = win.inspect(pos);
    let message = r"Failure two\u{202e}!";
    assert_eq!(icons(&out, message).len(), 1);
    assert!(icons(&out, "Open Run #2").is_empty());
    assert!(!win.state.sidebar_visible);
    win.click(icons(&out, "Open Run #1")[0]);
    assert!(win.state.sidebar_visible);
    let doc = win.state.active_doc().unwrap();
    assert_eq!(doc.primary_cursor(), cursor);
    assert!(doc.breakpoints.get(2).is_none());
    let mut model = win.model.lock().unwrap();
    assert!(model.history.visible() && model.pending.is_none());
    assert_eq!(model.output_run, Some(2));
    let history = win.ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| model.history.show(ui, &mut win.state));
    });
    assert_eq!(icons(&history, message).len(), 1);
    for path in ["ran-0", "ran-1", "side-effect"] {
        assert!(!root.join(path).exists());
    }
}

#[test]
fn test_gutter_peek_dismissal_does_not_arm_a_neighboring_run() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut win = Window::new(fixture(&root, Provider::Node));
    win.fail_file(false);
    let marks = icons(&win.draw(true, vec![]), FAILED);
    assert_eq!(icons(&win.inspect(marks[1]), "Open Run #1").len(), 1);
    win.click(marks[0]);
    assert!(win.model.lock().unwrap().pending.is_none());
    assert!(icons(&win.draw(true, vec![]), "Open Run #1").is_empty());
}

#[test]
fn test_gutter_peek_drops_partial_changed_or_interrupted_reports() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut win = Window::new(fixture(&root, Provider::Node));
    win.fail_file(true);
    let pos = icons(&win.draw(true, vec![]), FAILED)[0];
    assert!(icons(&win.inspect(pos), "Open Run #1").is_empty());
    win.fail_file(false);
    win.draw(true, vec![]);
    let link = "Open Run #2";
    fs::write(root.join("pair.test.cjs"), NODE.replace("ran-0", "stale")).unwrap();
    assert!(icons(&win.inspect(pos), link).is_empty());
    fs::write(root.join("pair.test.cjs"), NODE).unwrap();
    let out = win.inspect(pos);
    assert_eq!(icons(&out, link).len(), 1);
    assert!(icons(&win.draw(false, vec![]), link).is_empty());
    assert!(icons(&win.draw(true, vec![]), link).is_empty());
    assert_eq!(icons(&win.inspect(pos), link).len(), 1);
    win.state.active_doc_mut().unwrap().insert_text("draft");
    assert!(icons(&win.draw(true, vec![]), link).is_empty());
    let model = win.model.lock().unwrap();
    assert!(model.pending.is_none() && !model.history.visible());
}

#[test]
fn test_gutter_peek_distinguishes_pytest_parameters_in_one_definition() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("test_pair.py");
    fs::write(&path, "def test_number(n):\n    assert False\n").unwrap();
    let (state, mut model) = opened(&root, "test_pair.py", Provider::Pytest);
    for param in ["first", "second"] {
        model.tests.insert(
            python_test(&format!("test_pair.py::test_number[{param}]")),
            Case { source: Some(Source { path: path.clone(), line: 1 }), ..Case::default() },
        );
    }
    current::pin(&root, &mut model.tests);
    let mut win = Window::new((state, model));
    win.fail_file(false);
    let pos = icons(&win.draw(true, vec![]), FAILED)[0];
    let out = win.inspect(pos);
    assert_eq!(icons(&out, "Failure 1 of 2").len(), 1);
    win.click(icons(&out, "Next")[0]);
    let out = win.draw(true, vec![]);
    assert_eq!(icons(&out, "Failure 2 of 2").len(), 1);
    assert_eq!(icons(&out, "test_pair.py::test_number[second]").len(), 1);
    win.click(icons(&out, "Close")[0]);
    let model = win.model.lock().unwrap();
    assert!(model.pending.is_none() && !model.history.visible());
}
