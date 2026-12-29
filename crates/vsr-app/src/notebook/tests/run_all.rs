use super::*;
use crate::notebook::run_all::{workspace, Batch, Scope};

mod ranges;

const BOOK: &str = concat!(
    "{\r\n \"nbformat\":4,\"nbformat_minor\":5,\"metadata\":{\"exact\":1e-2},\"cells\":[\r\n",
    r#"{"id":"a","cell_type":"code","source":["\u0078=41"],"execution_count":7,"outputs":[{"text":"old"}]},"#,
    r##"{"id":"b","cell_type":"markdown","source":"# Ω","attachments":{"a":{"mime":[1,2]}}},"##,
    r#"{"id":"c","cell_type":"code","source":"  ","outputs":[{"text":"keep"}]},"#,
    r#"{"id":"d","cell_type":"code","source":"print(x+1)","metadata":{"custom":true}},"#,
    r#"{"id":"e","cell_type":"code","source":"never()","outputs":[{"text":"skip"}]}"#,
    "\r\n]}\r\n"
);

fn running() -> (Notebook, Mock) {
    running_with(BOOK)
}

fn running_with(text: &str) -> (Notebook, Mock) {
    let mut book = Notebook::new(json!([]));
    let path = book._profile.path().join("mock.ipynb");
    std::fs::write(&path, text).unwrap();
    book.state.open_file(&path).unwrap();
    book.state.overlay = Overlay::Notebook;
    let mock = book.mock();
    let mut draft = book.draft();
    let mut batch =
        Batch::prepare(text.into(), &parse(text).unwrap(), workspace(&book.state), Scope::All)
            .unwrap();
    batch.start(&mut draft.exec);
    draft.batch = Some(batch);
    book.ctx.data_mut(|d| d.insert_temp(slot(), draft));
    assert_eq!(mock.commands.try_recv().unwrap(), Request::Run { id: 1, source: "x=41".into() });
    (book, mock)
}

fn reply(id: u64) -> Value {
    json!({"id": id, "status": "ok", "execution_count":id, "outputs":[]})
}

#[test]
fn review_is_explicit_and_never_uses_an_unapplied_edit_or_live_kernel() {
    let mut book = Notebook::new(json!([]));
    let python = std::env::current_exe().unwrap();
    book.enter_python(python.to_str().unwrap());
    book.click("Run All…");
    book.frame(vec![]);
    let frame = book.frame(vec![]);
    for text in ["Trust and Run All Locally", "x = 41", "print(x)"] {
        assert!(label(&frame, text).is_some(), "{text}");
    }
    assert!(book.draft().exec.kernel.is_none());
    book.click("Cancel");
    assert!(book.draft().batch.is_none());
    book.frame(vec![]);
    book.frame(vec![Event::Paste("pending".into())]);
    book.click("Run All…");
    assert!(book.draft().batch.is_none());
    assert!(book.draft().edited.unwrap().contains("pending"));
    book.click("Revert Cell");
    let mock = book.mock();
    book.click("Run All…");
    assert!(book.draft().batch.is_none());
    assert!(mock.commands.try_recv().is_err());
}

#[test]
fn error_stops_even_with_truncated_output_and_one_explicit_apply_preserves_other_bytes() {
    let (mut book, mock) = running();
    mock.replies.send(Ok(reply(99))).unwrap();
    book.frame(vec![]);
    assert!(mock.commands.try_recv().is_err());
    mock.replies.send(Ok(reply(1))).unwrap();
    book.frame(vec![]);
    assert_eq!(
        mock.commands.try_recv().unwrap(),
        Request::Run { id: 2, source: "print(x+1)".into() }
    );
    let error = json!({"id":2,"execution_count":2,"status":"error","outputs":[{"text":"[Output truncated]"}]});
    mock.replies.send(Ok(error.clone())).unwrap();
    book.frame(vec![]);
    book.click("Previous Result");
    book.click("Next Result");
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), BOOK);
    book.click("Apply Results");
    let both = BOOK
        .replace(r#""execution_count":7,"outputs":[{"text":"old"}]"#, r#""execution_count":1,"outputs":[]"#)
        .replace(r#""metadata":{"custom":true}"#, r#""metadata":{"custom":true},"execution_count":2,"outputs":[{"text":"[Output truncated]"}]"#);
    let doc = book.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), both);
    assert_eq!(std::fs::read_to_string(doc.path.as_ref().unwrap()).unwrap(), BOOK);
    assert_eq!(doc.history.undo_len(), 1);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), BOOK);
    assert!(mock.commands.try_recv().is_err());
}

#[test]
fn apply_results_maps_selections_and_breakpoints_across_unicode_crlf_undo_and_redo() {
    use vsr_editor::{Cursor, EditorDocument};

    let original = concat!(
        "{\"nbformat\":4,\"metadata\":{\"exact\":1e-2},\"cells\":[\r\n",
        r#"{"cell_type":"code","source":[ "\u0078=41" ],"execution_count":321,"o\u0075tputs" : ["#,
        "\r\n  {\"text\":\"erase 🐈 and this line\"}\r\n]},\r\n",
        r#"{"cell_type":"code","source":"print('猫😀')","outputs":[]}"#,
        ",\r\n",
        r#"{"cell_type":"code","source":"print(x)","metadata":{"outputs":[9],"custom":true}}"#,
        ",\r\n",
        r#"{"cell_type":"custom","source":"tail","outputs":[1],"future":1e4}"#,
        "\r\n]}\r\n"
    );
    let expected = original
        .replace("count\":321", "count\":1")
        .replace("[\r\n  {\"text\":\"erase 🐈 and this line\"}\r\n]", r#"[{"text":"😀"}]"#)
        .replace(r#""outputs":[]"#, r#""outputs":[{"text":"longer Ω猫😀\n"}],"execution_count":2"#)
        .replace(r#""custom":true}"#, r#""custom":true},"execution_count":3,"outputs":[]"#);
    let positions = |text: &str| {
        let at = |needle: &str| text[..text.find(needle).unwrap()].chars().count();
        let brace = at("},\r\n{\"cell_type\":\"custom\"");
        vec![
            Cursor::collapsed(at(r#"\u0078"#)),
            Cursor::collapsed(at(" : [") + 3 + 10),
            Cursor::selection(at("')"), at("猫😀')")),
            Cursor::collapsed(at("print(x)")),
            Cursor::selection(brace, brace + 1),
            Cursor::selection(at("tail"), at("tail") + 4),
        ]
    };
    let (mut book, mock) = running_with(original);
    let doc = book.state.active_doc_mut().unwrap();
    doc.cursors = positions(original);
    doc.breakpoints.insert(4);
    doc.breakpoints.insert(6);
    for (id, output) in [(1, "😀"), (2, "longer Ω猫😀\n"), (3, "")] {
        let mut result = reply(id);
        if !output.is_empty() {
            result["outputs"] = json!([{"text":output}]);
        }
        mock.replies.send(Ok(result)).unwrap();
        book.frame(vec![]);
        if id < 3 {
            assert!(
                matches!(mock.commands.try_recv(), Ok(Request::Run { id: next, .. }) if next == id + 1)
            );
        }
    }
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), original);
    book.click("Apply Results");
    let doc = book.state.active_doc_mut().unwrap();
    let check = |doc: &EditorDocument, text: &str, rows: [usize; 2]| {
        assert_eq!(doc.buffer.text(), text);
        assert_eq!(doc.cursors, positions(text));
        assert_eq!(doc.cursors[2].selected_text(&doc.buffer), "猫😀");
        assert_eq!(doc.cursors[4].selected_text(&doc.buffer), "}");
        assert_eq!(doc.breakpoints.iter().copied().collect::<Vec<_>>(), rows);
    };
    let deltas = doc.take_pending_syntax_edits();
    assert_eq!(deltas.len(), 5);
    assert!(deltas.windows(2).all(|pair| pair[0].start_byte >= pair[1].old_end_byte));
    assert_eq!(doc.history.undo_len(), 1);
    check(doc, &expected, [2, 4]);
    assert!(doc.undo());
    check(doc, original, [4, 6]);
    assert!(doc.redo());
    check(doc, &expected, [2, 4]);
    assert_eq!(std::fs::read_to_string(doc.path.as_ref().unwrap()).unwrap(), original);
}

#[test]
fn unchanged_results_skip_history_and_stale_snapshots_cannot_apply() {
    let source = r#"{"nbformat":4,"cells":[{"cell_type":"code","source":"x=41","outputs":[],"execution_count":1}]}"#;
    let (mut book, mock) = running_with(source);
    mock.replies.send(Ok(reply(1))).unwrap();
    book.frame(vec![]);
    book.click("Apply Results");
    let doc = book.state.active_doc().unwrap();
    assert_eq!(doc.buffer.text(), source);
    assert_eq!(doc.history.undo_len(), 0);

    let (mut book, mock) = running_with(source);
    let mut changed = reply(1);
    changed["outputs"] = json!([{"text":"new"}]);
    mock.replies.send(Ok(changed)).unwrap();
    book.frame(vec![]);
    let mut draft = book.draft();
    let mut batch = draft.batch.take().unwrap();
    let doc = book.state.active_doc_mut().unwrap();
    let replacement = source.replace("x=41", "x=42");
    doc.replace_all_text(&replacement);
    assert!(batch.update(crate::notebook::run_all::Intent::Apply, &mut draft.exec, doc).is_err());
    assert_eq!(doc.buffer.text(), replacement);
    assert_eq!(doc.history.undo_len(), 1);
}

#[test]
fn oversized_reply_does_not_add_partial_changes_to_an_earlier_result() {
    let (mut book, mock) = running();
    mock.replies.send(Ok(reply(1))).unwrap();
    book.frame(vec![]);
    assert!(matches!(mock.commands.try_recv(), Ok(Request::Run { id: 2, .. })));
    let mut large = reply(2);
    large["outputs"] = json!([{"text":"X".repeat(MAX_FILE)}]);
    mock.replies.send(Ok(large)).unwrap();
    book.frame(vec![]);
    book.click("Apply Results");
    let expected = BOOK.replace("count\":7", "count\":1").replace(r#"[{"text":"old"}]"#, "[]");
    let doc = book.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), expected);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), BOOK);
    assert!(mock.commands.try_recv().is_err());
}

#[test]
fn interrupt_and_late_success_do_not_start_the_next_cell() {
    let (mut book, mock) = running();
    book.click("Interrupt");
    assert_eq!(mock.commands.try_recv().unwrap(), Request::Interrupt { id: 1 });
    mock.replies.send(Ok(reply(1))).unwrap();
    book.frame(vec![]);
    book.click("Back");
    assert!(book.draft().exec.reply.is_none());
    assert!(!book.draft().exec.busy());
    assert!(mock.commands.try_recv().is_err());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), BOOK);
}

#[test]
fn result_arriving_during_interrupt_click_cannot_race_a_second_command() {
    let (mut book, mock) = running();
    book.frame(vec![]);
    let pos = label(&book.frame(vec![]), "Interrupt").unwrap();
    book.frame(vec![Event::PointerMoved(pos)]);
    let pointer = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    mock.replies.send(Ok(reply(1))).unwrap();
    book.frame(vec![pointer(true)]);
    book.frame(vec![pointer(false)]);
    book.click("Back");
    assert!(mock.commands.try_recv().is_err());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), BOOK);
}

#[test]
fn excessive_combined_output_stops_before_the_next_request_and_discard_keeps_old_outputs() {
    let (mut book, mock) = running();
    for id in 1..=2 {
        let mut large = reply(id);
        large["outputs"] = json!([{"text":"X".repeat(MAX_FILE/2)}]);
        mock.replies.send(Ok(large)).unwrap();
        book.frame(vec![]);
        if id == 1 {
            assert!(matches!(mock.commands.try_recv(), Ok(Request::Run { id: 2, .. })));
        }
    }
    book.click("Discard Results");
    assert!(mock.commands.try_recv().is_err());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), BOOK);
}

#[test]
fn shutdown_disconnect_or_changed_workspace_cannot_chain_a_run() {
    let (mut book, mock) = running();
    book.click("Shut Down Kernel");
    assert!(book.draft().exec.kernel.is_none());
    assert!(matches!(mock.commands.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    let (mut book, mock) = running();
    mock.replies.send(Err("kernel gone".into())).unwrap();
    book.frame(vec![]);
    book.click("Back");
    assert!(book.draft().exec.kernel.is_none());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), BOOK);
    let (mut book, mock) = running();
    mock.replies.send(Ok(reply(1))).unwrap();
    book.state.workspace_root = Some(book._profile.path().to_owned());
    book.frame(vec![]);
    assert!(book.draft().exec.kernel.is_none());
    assert!(matches!(mock.commands.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
}

#[test]
fn native_close_pauses_queue_and_replacing_document_revokes_pending_execution() {
    let (mut book, mock) = running();
    assert!(intercept_close(&book.ctx));
    mock.replies.send(Ok(reply(1))).unwrap();
    book.frame(vec![]);
    assert!(mock.commands.try_recv().is_err());
    book.click("Keep Editing");
    book.frame(vec![]);
    assert_eq!(
        mock.commands.try_recv().unwrap(),
        Request::Run { id: 2, source: "print(x+1)".into() }
    );
    mock.replies.send(Ok(reply(2))).unwrap();
    let replacement = BOOK.replace("never()", "changed()");
    book.state.active_doc_mut().unwrap().replace_all_text(&replacement);
    book.frame(vec![]);
    assert!(book.draft().batch.is_none() && book.draft().exec.kernel.is_none());
    assert!(matches!(mock.commands.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
}

#[test]
fn rejects_ambiguous_code_and_bounds_the_whole_run_before_starting() {
    let stale = parse(BOOK).unwrap();
    let book = Notebook::new(json!([]));
    let key = workspace(&book.state);
    assert!(Batch::prepare(BOOK.replace("never()", "changed()"), &stale, key.clone(), Scope::All)
        .is_err());
    let invalid = |text: String| {
        let book = parse(&text).unwrap();
        assert!(Batch::prepare(text, &book, key.clone(), Scope::All).is_err());
    };
    invalid(BOOK.replace(r#""source":"never()""#, r#""source":"x","sour\u0063e":"y""#));
    invalid(BOOK.replace("never()", &"x".repeat(MAX_CELL)));
    invalid(BOOK.replace(r#""exact":1e-2"#, r#""language_info":{"name":"julia"}"#));
    let cell = json!({"cell_type":"code","source":"x"});
    let cells = vec![cell; 33];
    invalid(json!({"nbformat":4,"cells":cells}).to_string());
}

#[test]
fn real_run_all_when_configured() {
    let Some(python) = std::env::var_os("VSRUSTIUM_TEST_JUPYTER_PYTHON") else { return };
    let mut book = Notebook::new(json!([]));
    let source = book.state.active_doc().unwrap().buffer.text().replace(
        "print(x)",
        r"assert str(get_ipython().history_manager.hist_file) == ':memory:'\nassert In[1]\nprint(x+1)",
    );
    let path = book._profile.path().join("batch.ipynb");
    std::fs::write(&path, &source).unwrap();
    book.state.open_file(&path).unwrap();
    book.state.overlay = Overlay::Notebook;
    book.enter_python(python.to_str().unwrap());
    book.click("Run All…");
    book.click("Trust and Run All Locally");
    let start = Instant::now();
    while book.draft().exec.busy() {
        assert!(start.elapsed() < Duration::from_secs(40));
        book.frame(vec![]);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), source);
    book.click("Apply Results");
    let contents = book.state.active_doc().unwrap().buffer.text();
    let result = parse(&contents).unwrap();
    assert_eq!(result["cells"][0]["execution_count"], 1);
    assert_eq!(result["cells"][1]["execution_count"], 2);
    assert_eq!(plain(&result["cells"][1]).trim(), "42");
    assert_eq!(std::fs::read_to_string(path).unwrap(), source);
    book.click("Shut Down Kernel");
}
