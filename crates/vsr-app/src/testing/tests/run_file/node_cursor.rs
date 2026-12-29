use super::*;
use vsr_editor::Cursor;

const BODY: &str = r#"
// Unicode before and inside the test: λ🚀
suite('outer', () => {
    describe('inner', () => {
        it(
            'same [.*] 🧪',
            async () => {
                writeFileSync('selected', 'yes');
            }
        );
        it('neighbor', () => writeFileSync('neighbor', 'bad'));
    });
});
suite('other', () => {
    it('same [.*] 🧪', () => writeFileSync('wrong-suite', 'bad'));
});
"#;

fn source(typescript: bool) -> String {
    let header = if typescript {
        "import { suite, describe, it } from 'node:test';\nimport { writeFileSync } from 'node:fs';\nconst label: string = 'λ';"
    } else {
        "const { suite, describe, it } = require('node:test');\nconst { writeFileSync } = require('node:fs');"
    };
    format!("\u{feff}{header}{BODY}").replace('\n', "\r\n")
}

fn place(state: &mut VsrAppState, marker: &str) {
    let doc = state.active_doc_mut().unwrap();
    let text = doc.buffer.text();
    if marker == "selected" {
        assert_eq!(text.matches(marker).count(), 1, "the caret must land on the marker write");
    }
    let pos = text[..text.find(marker).unwrap()].chars().count();
    doc.cursors = vec![Cursor::collapsed(pos)];
}

#[test]
fn node_cursor_uses_complete_utf8_call_ranges_and_the_unfiltered_catalog() {
    for (name, ts) in [("suite.test.cjs", false), ("suite.test.mts", true)] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (mut state, mut model) = discover(&root, Provider::Node, name, &source(ts), 4);
        assert_eq!(model.tree.filter, "@failed");
        for marker in ["it(\r\n", "🧪", "async ()", "selected", ");\r\n        it"] {
            place(&mut state, marker);
            let plan = current::Plan::at_cursor(&model, &state).unwrap();
            let [id] = plan.selection.ids.as_slice() else { panic!("expected one test") };
            let Target::Node { suite, .. } = &id.target else { unreachable!() };
            assert_eq!(suite.as_ref(), ["outer", "inner"]);
            assert_eq!(&*id.name, "same [.*] 🧪");
            assert_eq!(plan.cursor.unwrap().catalog.ids.len(), 3);
        }
        for marker in ["Unicode", "describe(", "suite('other'", ";\r\nsuite('other'"] {
            place(&mut state, marker);
            assert!(current::Plan::at_cursor(&model, &state).is_err());
        }
        place(&mut state, "selected");
        state.active_doc_mut().unwrap().add_cursor_char(0);
        assert!(current::Plan::at_cursor(&model, &state).is_err());
        place(&mut state, "selected");
        state.active_doc_mut().unwrap().cursors[0].anchor = 0;
        assert!(current::Plan::at_cursor(&model, &state).is_err());
        place(&mut state, "selected");
        model.trusted = false;
        assert!(current::Plan::at_cursor(&model, &state).is_err());
        model.trusted = true;
        model.tests.retain(|id, _| &*id.name != "neighbor");
        assert!(current::Plan::at_cursor(&model, &state).is_err());
        assert!(!root.join("selected").exists());
    }
}

#[test]
fn node_cursor_distinguishes_same_line_calls_and_rejects_unsaved_edits() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let text = "const test = require('node:test'); test('🙂', () => {}); test('two', () => {});";
    let (mut state, model) = discover(&root, Provider::Node, "pair.test.js", text, 3);
    for marker in ["🙂", "two"] {
        place(&mut state, marker);
        let plan = current::Plan::at_cursor(&model, &state).unwrap();
        assert_eq!(&*plan.selection.ids[0].name, marker);
        assert_eq!(plan.selection.ids.len(), 1);
    }
    place(&mut state, " test('two'");
    assert!(current::Plan::at_cursor(&model, &state).is_err());
    place(&mut state, "two");
    state.active_doc_mut().unwrap().insert_text("unsaved");
    assert!(current::Plan::at_cursor(&model, &state).is_err());
}

#[test]
fn node_cursor_rejects_dynamic_nested_duplicate_or_indirect_tests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for extra in [
        "test('x' + 'y', () => {});",
        "test('picked', () => {});",
        "test('parent', async t => t.test('nested', () => {}));",
        "test('parent', async ({test: sub}) => sub('nested', () => {}));",
        "test('parent', async t => t[method]('nested', () => {}));",
        "test('parent', () => test('child', () => {}));",
        "describe(name, () => test('child', () => {}));",
        "for (const name of names) test('repeated', () => {});",
        "const alias = test; alias('picked', () => {});",
        "test('broken', () => {",
    ] {
        let text = format!(
            "const {{test,describe}} = require('node:test'); test('picked', () => {{}}); {extra}"
        );
        let file = "ambiguous.test.cjs";
        fs::write(root.join(file), &text).unwrap();
        let (mut state, mut model) = opened(&root, file, Provider::Node);
        let report = state.runtime.block_on(run(&root, Provider::Node, Action::Discover));
        model.receive(Action::Discover, report);
        place(&mut state, "picked");
        assert!(current::Plan::at_cursor(&model, &state).is_err(), "{extra}");
    }
}

#[test]
fn node_cursor_command_runs_only_the_nested_body_and_rechecks_saved_bytes() {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return;
    }
    for (name, ts) in [("suite.test.cjs", false), ("suite.test.mts", true)] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (mut state, model) = discover(&root, Provider::Node, name, &source(ts), 4);
        place(&mut state, "selected");
        let ctx = egui::Context::default();
        let stored = Arc::new(Mutex::new(model));
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("test-explorer"), stored.clone()));
        crate::actions::execute_command(&mut state, &ctx, "testing.runAtCursor");
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while stored.lock().unwrap().pending.is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
            poll(&mut state, &ctx);
        }
        let model = stored.lock().unwrap();
        assert_eq!(model.status, "Finished", "{}", model.output);
        assert_eq!(model.tests.values().filter(|c| c.status == Status::Passed).count(), 1);
        assert_eq!(fs::read_to_string(root.join("selected")).unwrap(), "yes");
        let plan = Arc::new(current::Plan::at_cursor(&model, &state).unwrap());
        fs::write(root.join(name), source(ts).replace("selected", "replaced")).unwrap();
        let report = state.runtime.block_on(run(&root, Provider::Node, Action::File(plan)));
        assert_eq!(report.status, "Could not run tests", "{}", report.output);
        for marker in ["side-effect", "neighbor", "wrong-suite", "replaced"] {
            assert!(!root.join(marker).exists(), "unexpected marker {marker}");
        }
    }
}
