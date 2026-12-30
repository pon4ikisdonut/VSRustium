use super::*;
use vsr_editor::Cursor;

fn source(ts: bool) -> String {
    let preamble = if ts {
        "import { describe, it } from 'node:test';\nimport { appendFileSync } from 'node:fs';\nconst n: number = 1;"
    } else {
        "const { describe, it } = require('node:test');\nconst { appendFileSync } = require('node:fs');\nconst n = 1;"
    };
    format!(
        "{preamble}\n{}",
        r#"describe('Batch', () => {
  it('first', () => appendFileSync('selected.log', 'first-0\n'));
  it('second', () => appendFileSync('selected.log', 'second-0\n'));
});
describe('Other', () => {
  it('first', () => appendFileSync('unexpected.log', 'wrong suite'));
});
"#
    )
    .replace('\n', "\r\n")
}

fn setup(root: &Path, ts: bool) -> (Context, VsrAppState, Arc<Mutex<Explorer>>) {
    let file = if ts { "a.test.mts" } else { "a.test.cjs" };
    let (state, model) = discover(root, Provider::Node, file, &source(ts), 4);
    attach(state, model)
}

fn wait_for(ctx: &Context, state: &mut VsrAppState, stored: &Mutex<Explorer>, review: bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let output = frame(ctx, state, Vec::new());
        let model = stored.lock().unwrap();
        let session = model.continuous.as_ref().unwrap_or_else(|| {
            panic!(
                "Review ended: {} / {:?}",
                model.status,
                state.status_toast.as_ref().map(|t| &t.message)
            )
        });
        if review
            && output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text()==ENABLE))
            || !review && !session.reviewing()
        {
            return;
        }
        assert!(Instant::now() < deadline, "Node.js validation did not complete");
        drop(model);
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn arm(ctx: &Context, state: &mut VsrAppState, stored: &Mutex<Explorer>, row: &str) {
    click(ctx, state, row);
    click(ctx, state, REVIEW);
    wait_for(ctx, state, stored, true);
    click(ctx, state, ENABLE);
    wait_for(ctx, state, stored, false);
    let model = stored.lock().unwrap();
    assert!(model.pending.is_none() && model.history.is_empty());
}

#[test]
fn node_manual_review_needs_local_trust_and_the_selected_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (ctx, mut state, stored) = setup(&root, false);
    click(&ctx, &mut state, "first");
    assert_eq!(stored.lock().unwrap().tree.selected_ids().len(), 1);
    for mode in ["trust", "filter", "container", "other"] {
        {
            let mut model = stored.lock().unwrap();
            model.trusted = mode != "trust";
            model.tree.filter = if mode == "filter" { "first".into() } else { String::new() };
            model.in_container = mode == "container";
        }
        if mode == "other" {
            state.open_file(&root.join("other.test.cjs")).unwrap();
        }
        let output = frame(&ctx, &mut state, Vec::new());
        if output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text()==REVIEW))
        {
            click(&ctx, &mut state, REVIEW);
        }
        assert!(stored.lock().unwrap().continuous.is_none(), "{mode}");
        assert!(!root.join("selected.log").exists() && !root.join("side-effect").exists());
    }
    // A rename or helper change during approval must also cancel the background
    // check, even when automatic rediscovery is off.
    state.open_file(&root.join("a.test.cjs")).unwrap();
    click(&ctx, &mut state, REVIEW);
    assert!(stored.lock().unwrap().continuous.is_some());
    state.test_watch.changed(&[root.join("helper.ts")]);
    let model = stored.lock().unwrap();
    assert!(model.continuous.is_none() && model.auto.stale() && model.pending.is_none());
}

#[test]
fn node_manual_saves_repeat_exact_js_leaf_or_ts_suite_and_veto_catalog_changes() {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return;
    }
    for (ts, row) in [(false, "first"), (true, "Batch (2)")] {
        let temp = tempfile::Builder::new().prefix("test project λ ").tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (ctx, mut state, stored) = setup(&root, ts);
        arm(&ctx, &mut state, &stored, row);
        execute_command(&mut state, &ctx, SAVE);
        assert!(stored.lock().unwrap().pending.is_none());
        assert!(!root.join("selected.log").exists());
        let path = state.active_doc().unwrap().path.clone().unwrap();
        let before = state.active_doc().unwrap().buffer.text();
        let mut expected = String::new();
        for n in 1..=2 {
            let edited = before.replace("-0", &format!("-{n}")).replace("n = 1", "n = 123456789");
            state.active_doc_mut().unwrap().replace_all_text(&edited);
            execute_command(&mut state, &ctx, SAVE);
            assert!(stored.lock().unwrap().pending.is_some());
            state.test_watch.changed(&[path.clone(), path.clone()]);
            finish(&mut state, &ctx, &stored);
            let model = stored.lock().unwrap();
            assert_eq!(model.status, "Finished", "{}", model.output);
            assert!(model.continuous.is_some());
            assert_eq!(model.history.len(), n);
            expected.push_str(&format!("first-{n}\n"));
            if ts {
                expected.push_str(&format!("second-{n}\n"));
            }
            assert_eq!(fs::read_to_string(root.join("selected.log")).unwrap(), expected);
            assert!(!root.join("unexpected.log").exists() && !root.join("side-effect").exists());
            let viewed = state.active_doc().unwrap().buffer.text();
            let second = viewed.find("it('second'").unwrap();
            state.active_doc_mut().unwrap().cursors =
                vec![Cursor::collapsed(viewed[..second].chars().count())];
            let plan = current::Plan::at_cursor(&model, &state).unwrap();
            assert_eq!(plan.selection.ids.len(), 1);
            assert_eq!(plan.selection.ids[0].name.as_ref(), "second");
        }
        let changed = if ts {
            before.replace(
                "it('first', () => appendFileSync('unexpected",
                "it('changed', () => appendFileSync('unexpected",
            )
        } else {
            format!("{before}\nit('extra',()=>appendFileSync('unexpected.log','wrong'));\n")
        };
        state.active_doc_mut().unwrap().replace_all_text(&changed);
        execute_command(&mut state, &ctx, SAVE);
        finish(&mut state, &ctx, &stored);
        let model = stored.lock().unwrap();
        assert_eq!(model.status, "Could not run tests", "{}", model.output);
        assert!(model.continuous.is_none() && model.auto.stale());
        assert_eq!(model.history.len(), 2);
        assert_eq!(fs::read_to_string(root.join("selected.log")).unwrap(), expected);
        assert!(!root.join("unexpected.log").exists() && !root.join("side-effect").exists());
    }
}

#[test]
fn node_manual_save_history_keeps_the_trigger_after_truncation_and_on_rerun() {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return;
    }
    for incomplete in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let (ctx, mut state, stored) = setup(&root, false);
        arm(&ctx, &mut state, &stored, "first");
        let before = state.active_doc().unwrap().buffer.text();
        let after = if incomplete {
            // Overflow stderr's 512 KiB limit without truncating the test result.
            before.replace(
                "appendFileSync('selected.log', 'first-0\\n')",
                "console.error('x'.repeat(600000))",
            )
        } else {
            before.replace("first-0", "first-1")
        };
        state.active_doc_mut().unwrap().replace_all_text(&after);
        execute_command(&mut state, &ctx, SAVE);
        finish(&mut state, &ctx, &stored);
        {
            let model = stored.lock().unwrap();
            assert_eq!(model.status, if incomplete { "Output truncated" } else { "Finished" });
            assert_eq!(model.history.len(), 1);
            assert_eq!(model.auto.stale(), incomplete);
            assert_eq!(model.continuous.is_some(), !incomplete);
        }
        if !incomplete {
            RunCommand::Last.execute(&mut state, &ctx);
            finish(&mut state, &ctx, &stored);
            let model = stored.lock().unwrap();
            assert_eq!(model.history.len(), 2);
            assert!(model.continuous.is_none());
            assert_eq!(
                fs::read_to_string(root.join("selected.log")).unwrap(),
                "first-1\nfirst-1\n"
            );
        }
        click(&ctx, &mut state, "History");
        let expected = if incomplete { "Run on Save" } else { "Run Selected" };
        let label = format!("{} · {expected}", Provider::Node.label());
        let output = frame(&ctx, &mut state, Vec::new());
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
fn node_manual_run_is_revoked_on_tab_change_and_racing_cancellation() {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let (ctx, mut state, stored) = setup(&root, false);
    arm(&ctx, &mut state, &stored, "first");
    state.open_file(&root.join("other.test.cjs")).unwrap();
    poll(&mut state, &ctx);
    assert!(stored.lock().unwrap().continuous.is_none());
    state.active_doc_mut().unwrap().insert_text("// unrelated\n");
    execute_command(&mut state, &ctx, SAVE);
    assert!(stored.lock().unwrap().pending.is_none());
    assert!(!root.join("side-effect").exists());
    let second = tempfile::tempdir().unwrap();
    let root = second.path().canonicalize().unwrap();
    let (ctx, mut state, stored) = setup(&root, false);
    arm(&ctx, &mut state, &stored, "first");
    let source = state.active_doc().unwrap().buffer.text().replace("first-0", "first-1");
    state.active_doc_mut().unwrap().replace_all_text(&source);
    execute_command(&mut state, &ctx, SAVE);
    assert!(stored.lock().unwrap().pending.is_some());
    stored.lock().unwrap().stop();
    finish(&mut state, &ctx, &stored);
    let model = stored.lock().unwrap();
    assert!(model.continuous.is_none() && model.history.is_empty());
    assert_eq!(model.status, "Cancelled");
    assert!(!root.join("unexpected.log").exists() && !root.join("side-effect").exists());
}
