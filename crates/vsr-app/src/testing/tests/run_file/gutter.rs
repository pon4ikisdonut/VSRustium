use super::*;
use egui::{Event, FullOutput, Pos2};

mod peek;

struct Window {
    state: VsrAppState,
    model: Arc<Mutex<Explorer>>,
    ctx: Context,
}

impl Window {
    fn new((state, model): (VsrAppState, Explorer)) -> Self {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let model = Arc::new(Mutex::new(model));
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), model.clone()));
        Self { state, model, ctx }
    }

    fn draw(&mut self, primary: bool, events: Vec<Event>) -> FullOutput {
        let rect = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(870., 460.));
        let input = egui::RawInput { screen_rect: Some(rect), events, ..Default::default() };
        self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::ui::code_editor::show(&mut self.state, ui, 0, primary);
            });
        })
    }

    fn button(&mut self, pos: Pos2, pressed: bool) {
        self.draw(
            true,
            vec![Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }

    fn click(&mut self, pos: Pos2) {
        self.draw(true, vec![Event::PointerMoved(pos)]);
        self.button(pos, true);
        self.button(pos, false);
    }

    fn finish(&mut self, expected: &'static str) {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let mut model = self.model.lock().unwrap();
        assert_eq!(model.status, "Running test from gutter…");
        let Action::File(plan) = &model.pending.as_ref().unwrap().action else { panic!() };
        assert!(plan.cursor.as_ref().unwrap().from_gutter);
        while model.pending.is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
            model.poll(&mut self.state);
        }
        assert_eq!(model.status, expected, "{}", model.output);
    }
}

fn icons(out: &FullOutput, glyph: &str) -> Vec<Pos2> {
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == glyph => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .collect()
}

const RUN: &str = "\u{eb2c}";

#[test]
fn test_gutter_keeps_breakpoints_and_skips_ambiguous_stale_or_inactive_targets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let source = "\u{feff}const test = require('node:test');\r\ntest('a',()=>{}); test('b',()=>{});\r\ntest('orbit',()=>{});\r\n";
    let mut win = Window::new(discover(&root, Provider::Node, "orbit.test.cjs", source, 4));
    let out = win.draw(true, vec![]);
    let marks = icons(&out, RUN);
    assert_eq!(marks.len(), 1);
    let pos = marks[0];
    assert!((icons(&out, "3")[0].y - pos.y).abs() < 3.);
    let first = win.model.lock().unwrap().tree.gutter.clone().unwrap();
    win.click(pos - egui::vec2(26., 0.));
    assert!(win.state.active_doc().unwrap().breakpoints.get(2).is_some());
    assert!(Arc::ptr_eq(&first, win.model.lock().unwrap().tree.gutter.as_ref().unwrap()));
    assert!(icons(&win.draw(false, vec![]), RUN).is_empty());
    win.state.overlay = Overlay::Testing;
    win.click(pos);
    assert!(win.model.lock().unwrap().pending.is_none());
    win.state.overlay = Overlay::None;
    win.draw(true, vec![Event::PointerMoved(pos)]);
    win.button(pos, true);
    win.model.lock().unwrap().trusted = false;
    win.button(pos, false);
    assert!(win.model.lock().unwrap().pending.is_none());
    assert!(icons(&win.draw(true, vec![]), RUN).is_empty());
    win.model.lock().unwrap().trusted = true;
    win.state.active_doc_mut().unwrap().insert_text("draft");
    let dirty = win.draw(true, vec![]);
    assert!(icons(&dirty, RUN).is_empty());
    assert_eq!(icons(&dirty, "3")[0].x, icons(&out, "3")[0].x);
    assert!(!root.join("side-effect").exists());
}

#[test]
fn test_gutter_does_not_run_on_modified_or_interrupted_clicks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut win = Window::new(fixture(&root, Provider::Node));
    let pos = icons(&win.draw(true, vec![]), RUN)[0];
    let button = |pressed, modifiers| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers,
    };
    for (down, up, escape) in [
        (egui::Modifiers::CTRL, egui::Modifiers::NONE, false),
        (egui::Modifiers::NONE, egui::Modifiers::SHIFT, false),
        (egui::Modifiers::NONE, egui::Modifiers::NONE, true),
    ] {
        win.draw(true, vec![Event::PointerMoved(pos)]);
        win.draw(true, vec![button(true, down)]);
        if escape {
            win.draw(
                true,
                vec![Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        win.draw(true, vec![button(false, up)]);
        assert!(win.model.lock().unwrap().pending.is_none());
        assert_eq!(win.state.overlay, Overlay::None);
        assert!(win.state.active_doc().unwrap().breakpoints.get(1).is_none());
    }
}

#[test]
fn test_gutter_displays_results_and_drops_the_old_button_after_rediscovery() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut win = Window::new(fixture(&root, Provider::Node));
    let pos = icons(&win.draw(true, vec![]), RUN)[0];
    win.draw(true, vec![Event::PointerMoved(pos)]);
    win.button(pos, true);
    {
        let mut guard = win.model.lock().unwrap();
        let Explorer { tree, tests, provider, .. } = &mut *guard;
        for (id, case) in tests.iter_mut() {
            case.status = if &*id.name == "one" { Status::Passed } else { Status::Failed };
        }
        tree.rebuild(*provider, tests);
    }
    win.button(pos, false);
    assert!(win.model.lock().unwrap().pending.is_none());
    let out = win.draw(true, vec![Event::PointerMoved(egui::pos2(670., 310.))]);
    assert_eq!(icons(&out, "\u{eba4}").len(), 1);
    assert_eq!(icons(&out, "\u{ea87}").len(), 1);
    win.model.lock().unwrap().auto.invalidate();
    assert!(icons(&win.draw(true, vec![]), "\u{eba4}").is_empty());
}

#[test]
fn test_gutter_runs_only_the_node_call_clicked_and_rechecks_disk_before_execution() {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return;
    }
    for stale in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut win = Window::new(fixture(&root, Provider::Node));
        win.state.sidebar_visible = !stale;
        let doc = win.state.active_doc_mut().unwrap();
        doc.set_selection(Position::new(1, 0), Position::new(1, 2));
        let cursor = doc.primary_cursor();
        let pos = icons(&win.draw(true, vec![]), RUN)[1];
        if stale {
            fs::write(root.join("pair.test.cjs"), NODE.replace("ran-1", "other")).unwrap();
        }
        win.click(pos);
        assert_eq!(matches!(win.state.overlay, Overlay::Testing), stale);
        assert_eq!(win.state.active_doc().unwrap().primary_cursor(), cursor);
        win.finish(if stale { "Could not run tests" } else { "Finished" });
        assert_eq!(root.join("ran-1").exists(), !stale);
        for file in ["ran-0", "side-effect", "other"] {
            assert!(!root.join(file).exists());
        }
    }
}

#[test]
fn test_gutter_uses_physical_lines_for_unittest_and_groups_pytest_parameters() {
    for provider in [Provider::Python, Provider::Pytest] {
        if !python_available(provider) {
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let py = provider == Provider::Pytest;
        let source = format!("# A\u{2028}B\n{}", if py { PYTEST } else { UNITTEST });
        let mut win =
            Window::new(discover(&root, provider, "test_pair.py", &source, if py { 4 } else { 3 }));
        let out = win.draw(true, vec![]);
        let marks = icons(&out, RUN);
        assert_eq!(marks.len(), 2);
        // The extra Rope separator adds a row above the first declaration.
        assert!((icons(&out, "6")[0].y - marks[0].y).abs() < 3.);
        win.click(marks[0]);
        win.finish("Finished");
        assert!(root.join("ran-0").exists());
        assert_eq!(root.join("ran-1").exists(), py);
        assert!(!root.join("neighbor").exists() && !root.join("side-effect").exists());
    }
}

#[test]
fn test_gutter_cargo_uses_the_declared_function_even_when_an_attribute_precedes_it() {
    if std::env::var("VSRUSTIUM_TEST_CARGO").as_deref() != Ok("1") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname='pair'\nversion='0.1.0'\nedition='2021'\n")
        .unwrap();
    fs::write(root.join("src/lib.rs"), "#[cfg(test)] mod pair;\n").unwrap();
    let source = r#"mod a {
    #[test]
    fn same() { std::fs::write("other", "x").unwrap(); }
}
mod b {
    #[test]
    fn same() { std::fs::write("selected", "x").unwrap(); }
}
"#;
    let mut win = Window::new(discover(&root, Provider::Rust, "src/pair.rs", source, 2));
    let out = win.draw(true, vec![]);
    let marks = icons(&out, RUN);
    assert_eq!(marks.len(), 2);
    assert!((icons(&out, "7")[0].y - marks[1].y).abs() < 3.);
    win.click(marks[1]);
    win.finish("Finished");
    assert!(root.join("selected").exists());
    assert!(!root.join("other").exists());
}
