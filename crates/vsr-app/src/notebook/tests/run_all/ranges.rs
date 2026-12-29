use super::*;
use crate::notebook::run_all::Intent;

const ABOVE: &str = "Run Above…";
const FROM: &str = "Run Cell and Below…";

fn opened(text: &str) -> Notebook {
    let mut book = Notebook::new(json!([]));
    let path = book._profile.path().join("range.ipynb");
    std::fs::write(&path, text).unwrap();
    book.state.open_file(&path).unwrap();
    book.state.overlay = Overlay::Notebook;
    book.screen = egui::vec2(840., 720.);
    book
}

fn review(book: &mut Notebook, index: usize, action: &str) {
    book.enter_python(std::env::current_exe().unwrap().to_str().unwrap());
    for _ in 0..index {
        book.click("Next");
    }
    book.click(action);
    assert_eq!(book.draft().index, index);
    assert!(book.draft().batch.is_some() && book.draft().exec.kernel.is_none());
}

// Use the actual pending review from the modal. Never execute the test binary.
fn approve_mock(book: &mut Notebook) -> Mock {
    let mock = book.mock();
    let mut draft = book.draft();
    draft.batch.as_mut().unwrap().start(&mut draft.exec);
    book.ctx.data_mut(|d| d.insert_temp(slot(), draft));
    mock
}

#[test]
fn markdown_boundary_reviews_only_eligible_cells_and_escape_never_starts_python() {
    let mut book = opened(BOOK);
    review(&mut book, 1, ABOVE);
    book.frame(vec![]);
    let frame = book.frame(vec![]);
    for title in ["Run Above · Cell 1", "Trust and Run Above Locally", "x=41"] {
        assert!(label(&frame, title).is_some(), "{title}");
    }
    assert!(label(&frame, "print(x+1)").is_none());
    book.click("Cancel");
    book.click(FROM);
    book.frame(vec![]);
    let frame = book.frame(vec![]);
    for title in [
        "Run Cell and Below · Cells 2–5 · 2 to run",
        "Trust and Run From Here Locally",
        "print(x+1)",
        "never()",
    ] {
        assert!(label(&frame, title).is_some(), "{title}");
    }
    assert!(label(&frame, "x=41").is_none());
    book.escape();
    assert!(book.draft().batch.is_none() && book.draft().exec.kernel.is_none());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), BOOK);
}

#[test]
fn range_controls_respect_first_cell_pending_drafts_and_existing_kernel() {
    let mut book = Notebook::new(json!([]));
    book.screen = egui::vec2(300., 300.);
    book.click(ABOVE);
    assert!(book.draft().batch.is_none());
    book.click("Next");
    book.frame(vec![]);
    book.frame(vec![Event::Paste("pending".into())]);
    for action in [ABOVE, FROM] {
        book.click(action);
        assert!(book.draft().batch.is_none());
        assert!(book.draft().edited.unwrap().contains("pending"));
    }
    book.click("Revert Cell");
    let mock = book.mock();
    for action in [ABOVE, FROM] {
        book.click(action);
        assert!(book.draft().batch.is_none());
        assert!(mock.commands.try_recv().is_err());
    }
}

#[test]
fn above_excludes_current_skips_blank_and_applies_two_results_as_one_edit() {
    let mut book = opened(BOOK);
    review(&mut book, 4, ABOVE);
    let mock = approve_mock(&mut book);
    for (id, source) in [(1, "x=41"), (2, "print(x+1)")] {
        assert_eq!(mock.commands.try_recv().unwrap(), Request::Run { id, source: source.into() });
        mock.replies.send(Ok(reply(id))).unwrap();
        book.frame(vec![]);
    }
    assert!(mock.commands.try_recv().is_err());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), BOOK);
    book.click("Apply Results");
    assert_eq!(book.draft().index, 4);
    let expected =
        BOOK.replace("count\":7", "count\":1").replace(r#"[{"text":"old"}]"#, "[]").replace(
            r#""metadata":{"custom":true}"#,
            r#""metadata":{"custom":true},"execution_count":2,"outputs":[]"#,
        );
    let doc = book.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), expected);
    assert_eq!(doc.history.undo_len(), 1);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), BOOK);
    assert!(doc.redo());
    assert_eq!(doc.buffer.text(), expected);
    assert_eq!(std::fs::read_to_string(doc.path.as_ref().unwrap()).unwrap(), BOOK);
}

#[test]
fn below_includes_current_and_keeps_outputs_before_and_after_a_failure() {
    let mut book = opened(BOOK);
    review(&mut book, 3, FROM);
    let mock = approve_mock(&mut book);
    assert_eq!(
        mock.commands.try_recv().unwrap(),
        Request::Run { id: 1, source: "print(x+1)".into() }
    );
    let mut error = reply(1);
    error["outputs"] = json!([{"output_type":"error"}]);
    mock.replies.send(Ok(error)).unwrap();
    book.frame(vec![]);
    assert!(mock.commands.try_recv().is_err());
    book.click("Apply Results");
    let expected = BOOK.replace(
        r#""metadata":{"custom":true}"#,
        r#""metadata":{"custom":true},"execution_count":1,"outputs":[{"output_type":"error"}]"#,
    );
    let doc = book.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), expected);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), BOOK);
}

#[test]
fn a_reopened_workspace_revokes_even_completed_range_results() {
    let mut book = opened(BOOK);
    review(&mut book, 4, FROM);
    let mock = approve_mock(&mut book);
    assert_eq!(mock.commands.try_recv().unwrap(), Request::Run { id: 1, source: "never()".into() });
    mock.replies.send(Ok(reply(1))).unwrap();
    book.frame(vec![]);
    book.state.git = Default::default();
    let frame = book.frame(vec![]);
    assert!(label(&frame, "Apply Results").is_none());
    let mut draft = book.draft();
    assert!(draft.exec.kernel.is_none());
    let mut batch = draft.batch.take().unwrap();
    assert!(batch
        .update(Intent::Apply, &mut draft.exec, book.state.active_doc_mut().unwrap())
        .is_err());
    book.click("Back");
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), BOOK);
    assert!(mock.commands.try_recv().is_err());
}

#[test]
fn code_budget_counts_only_the_requested_range_and_never_falls_back_to_all() {
    let book = Notebook::new(json!([]));
    let valid = |cells: Vec<Value>, scope| {
        let data = json!({"nbformat":4,"cells":cells});
        Batch::prepare(data.to_string(), &data, workspace(&book.state), scope).is_ok()
    };
    let code = json!({"cell_type":"code","source":"run()"});
    let other = json!({"cell_type":"markdown","source":"keep"});
    assert!(!valid(vec![code.clone()], Scope::Above(0)));
    assert!(!valid(vec![code.clone()], Scope::Above(1)));
    assert!(!valid(vec![code.clone()], Scope::From(1)));
    assert!(!valid(vec![code.clone(), other.clone()], Scope::From(1)));
    assert!(!valid(vec![other, code.clone()], Scope::Above(1)));
    assert!(valid(vec![code.clone(); 33], Scope::From(1)));
    assert!(!valid(vec![code.clone(); 34], Scope::From(1)));
    let huge = json!({"cell_type":"code","source":"x".repeat(MAX_CELL+1)});
    assert!(valid(vec![code.clone(), huge.clone()], Scope::Above(1)));
    assert!(!valid(vec![code, huge], Scope::From(1)));
}

#[test]
fn real_run_from_here_skips_side_effects_and_stops_at_error_when_configured() {
    let Some(python) = std::env::var_os("VSRUSTIUM_TEST_JUPYTER_PYTHON") else { return };
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("must-not-run");
    let marker = format!("open({}, 'w').close()", serde_json::to_string(&path).unwrap());
    let text = json!({"nbformat":4,"cells":[
        {"cell_type":"code","source":marker,"execution_count":9,"outputs":[{"text":"keep before"}]},
        {"cell_type":"code","source":"x = 40"},
        {"cell_type":"code","source":"print(x + 2)"},
        {"cell_type":"code","source":"raise ValueError('stop')"},
        {"cell_type":"code","source":marker,"outputs":[{"text":"keep after"}]}
    ]})
    .to_string();
    let mut book = opened(&text);
    book.enter_python(python.to_str().unwrap());
    book.click("Next");
    book.click(FROM);
    book.click("Trust and Run From Here Locally");
    let start = Instant::now();
    while book.draft().exec.busy() {
        assert!(start.elapsed() < Duration::from_secs(40));
        book.frame(vec![]);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!path.exists());
    book.click("Apply Results");
    book.click("Shut Down Kernel");
    let doc = book.state.active_doc_mut().unwrap();
    let saved = parse(&text).unwrap();
    let result = parse(&doc.buffer.text()).unwrap();
    for i in [0, 4] {
        assert_eq!(result["cells"][i], saved["cells"][i]);
    }
    assert_eq!(result["cells"][1]["execution_count"], 1);
    assert_eq!(plain(&result["cells"][2]).trim(), "42");
    assert!(result["cells"][3]["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|output| output["output_type"] == "error" && output["evalue"] == "stop"));
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), text);
}
