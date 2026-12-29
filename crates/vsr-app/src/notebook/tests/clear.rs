use super::*;
use crate::notebook::clear::{prepare, Scope};
use vsr_core::{DocumentId, LanguageId};
use vsr_editor::{Cursor, EditorDocument};

fn document(text: &str) -> EditorDocument {
    EditorDocument::from_text(DocumentId(1), None, LanguageId::PlainText, text)
}

fn cleared(text: &str, scope: Scope) -> anyhow::Result<Option<String>> {
    let book = parse(text).unwrap();
    let Some(plan) = prepare(text.to_owned(), book["cells"].as_array().unwrap(), scope)? else {
        return Ok(None);
    };
    let index = match scope {
        Scope::Cell(i) => i,
        Scope::All => 0,
    };
    let mut stale = document(&format!("{text}\n"));
    assert!(plan.apply(&mut stale, index).is_err());
    assert_eq!(stale.history.undo_len(), 0);
    let mut doc = document(text);
    plan.apply(&mut doc, index)?;
    Ok(Some(doc.buffer.text()))
}

#[test]
fn clearing_preserves_selections_and_breakpoints_across_unicode_crlf_undo_and_redo() {
    let original = concat!(
        "{\"nbformat\":4,\"cells\":[\r\n",
        "{\"cell_type\":\"code\",\"source\":\"Ω\",\"execution_count\":7,\"outputs\":[\r\n",
        "  {\"text\":\"erase 🐈\"}\r\n",
        "]},\r\n",
        "{\"cell_type\":\"code\",\r\n",
        " \"source\":\"print('猫😀')\",\"outputs\":[{\"text\":\"β\"}],\"execution_count\":23},\r\n",
        "{\"cell_type\":\"raw\",\"source\":\"tail\"}]}\r\n"
    );
    let first = original
        .replace("count\":7", "count\":null")
        .replace("[\r\n  {\"text\":\"erase 🐈\"}\r\n]", "[]");
    let all = first.replace("[{\"text\":\"β\"}]", "[]").replace("count\":23", "count\":null");
    let positions = |text: &str| {
        let at = |needle: &str| text[..text.find(needle).unwrap()].chars().count();
        let output = if text.contains("erase") { at("erase") } else { at("[]") + 2 };
        vec![
            Cursor::collapsed(at("Ω")),
            Cursor::collapsed(output),
            Cursor::selection(at("')"), at("猫😀")),
            Cursor::selection(at("tail"), at("tail") + 4),
        ]
    };
    for (button, expected, edits) in
        [("Clear Cell Outputs", &first, 2), ("Clear All Outputs", &all, 4)]
    {
        let mut book = Notebook::new(json!([]));
        let doc = book.state.active_doc_mut().unwrap();
        *doc = document(original);
        doc.cursors = positions(original);
        doc.breakpoints.insert(5);
        book.click("Cells");
        book.click(&format!("{button}…"));
        book.click(button);
        book.click("Close");
        let doc = book.state.active_doc_mut().unwrap();
        assert_eq!(doc.history.undo_len(), 1);
        let deltas = doc.take_pending_syntax_edits();
        assert_eq!(deltas.len(), edits);
        assert!(deltas.windows(2).all(|pair| pair[0].start_byte > pair[1].old_end_byte));
        let assert_cleared = |doc: &EditorDocument| {
            assert_eq!(doc.buffer.text(), *expected);
            assert_eq!(doc.cursors, positions(expected));
            assert_eq!(doc.cursors[2].selected_text(&doc.buffer), "猫😀");
            assert_eq!(doc.breakpoints.iter().copied().collect::<Vec<_>>(), [3]);
        };
        assert_cleared(doc);
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), original);
        assert_eq!(doc.cursors, positions(original));
        assert_eq!(doc.breakpoints.iter().copied().collect::<Vec<_>>(), [5]);
        assert!(doc.redo());
        assert_cleared(doc);
    }
}

#[test]
fn clears_only_direct_code_fields_without_reserializing_other_content() {
    let output = r#"[ {"data":{"image/png":"unread","text/html":"never","x/future":{"a":1e4}}}, {"text":"😀 ]"} ]"#;
    let first = format!(
        r#"{{"id":"α","cell_type":"code","execution_count" : 11,"source":[ "\u0078" ],"o\u0075tputs":{output},"metadata":{{"outputs":[1]}}}}"#
    );
    let second = r#"{"cell_type":"code","source":"🦀","outputs":[ ],"execution_\u0063ount":0}"#;
    let rest = concat!(
        r##"{"cell_type":"markdown","source":"# Header","attachments":{"a":{"test":[1]}},"outputs":[42]},"##,
        r#"{"cell_type":"custom","outputs":[2],"execution_count":3,"source":"keep"},"#,
        r#"{"cell_type":"raw","source":"x","execution_count":4},"#,
        r#"{"cell_type":"code","execution_count":null,"source":[],"outputs":[  ]}"#
    );
    let original = format!("{{\"metadata\":{{\"n\":1e-2}},\"nbformat\":4,\"ce\\u006cls\":[\r\n{first},\n{second},\r\n{rest}]}}\r\n");
    let one = original.replace(output, "[]").replace(": 11", ": null");
    let all = one.replace("ount\":0", "ount\":null");
    assert_eq!(cleared(&original, Scope::Cell(0)).unwrap().unwrap(), one);
    assert_eq!(cleared(&original, Scope::All).unwrap().unwrap(), all);
    assert!(cleared(&all, Scope::All).unwrap().is_none());
    assert!(cleared(&original, Scope::Cell(2)).is_err());
    assert!(cleared(&original, Scope::Cell(50)).is_err());
}

#[test]
fn malformed_or_ambiguous_output_fields_cannot_cause_a_partial_clear() {
    for fields in [
        r#""outputs":[1],"o\u0075tputs":[]"#,
        r#""execution_count":2,"execution_count":null"#,
        r#""outputs":null"#,
        r#""execution_count":"unknown""#,
        r#""cell_type":"markdown","outputs":[2]"#,
    ] {
        let text = format!(
            r#"{{"nbformat":4,"cells":[{{"cell_type":"code","source":"","outputs":[1]}},{{"cell_type":"code","source":"x",{fields}}}]}}"#
        );
        assert!(cleared(&text, Scope::All).is_err(), "{fields}");
        assert!(cleared(&text, Scope::Cell(0)).unwrap().is_some());
    }
    let duplicate = r#"{"nbformat":4,"cells":[],"ce\u006cls":[]}"#;
    assert!(cleared(duplicate, Scope::All).is_err());
    let mut huge =
        r#"{"nbformat":4,"cells":[{"cell_type":"code","source":"","execution_count":1}]}"#
            .to_owned();
    huge.push_str(&" ".repeat(MAX_FILE - huge.len()));
    assert!(cleared(&huge, Scope::All).is_err());
}

#[test]
fn compact_confirmation_cancels_then_clears_one_or_all_with_one_undo_without_running() {
    let mut book = Notebook::new(json!([]));
    book.screen = egui::vec2(300., 300.);
    let original = json!({"nbformat":4,"metadata":{"keep":true},"cells":[
        {"cell_type":"code","source":"raise RuntimeError('must never run')","execution_count":2,
         "outputs":[{"text":"x"},{"text":"y"}]},
        {"cell_type":"code","source":["print(1)"],"execution_count":3,"outputs":[]},
        {"cell_type":"code","source":"x","outputs":[{"text":"z"}]},
        {"cell_type":"markdown","source":"# keep","attachments":{"image":{}}}
    ]})
    .to_string();
    book.state.active_doc_mut().unwrap().replace_all_text(&original);
    let mock = book.mock();
    book.click("Cells");
    book.click("Clear All Outputs…");
    let preview = book.frame(vec![]);
    for line in ["Code cells affected  3", "Outputs to remove  3", "Execution counts to reset  2"] {
        assert!(label(&preview, line).is_some(), "{line}");
    }
    for modifiers in [egui::Modifiers::CTRL, egui::Modifiers::SHIFT] {
        for pressed in [true, false] {
            book.frame(vec![Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
    }
    assert!(book.draft().menu.is_some());
    book.escape();
    assert!(book.draft().menu.is_none());
    book.click("Cells");
    book.click("Clear Cell Outputs…");
    book.click("Cancel");
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), original);
    book.click("Cells");
    book.click("Clear Cell Outputs…");
    book.click("Clear Cell Outputs");
    let one = cleared(&original, Scope::Cell(0)).unwrap().unwrap();
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), one);
    book.click("Cells");
    book.click("Clear All Outputs…");
    book.click("Clear All Outputs");
    let all = cleared(&original, Scope::All).unwrap().unwrap();
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), all);
    book.click("Cells");
    book.click("Clear All Outputs…");
    assert!(label(&book.frame(vec![]), "Clear All Outputs").is_none());
    book.click("Cancel");
    assert!(book.draft().exec.kernel.is_some());
    assert!(mock.commands.try_recv().is_err());
    book.click("Close");
    let doc = book.state.active_doc_mut().unwrap();
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), one);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), original);
    assert!(doc.redo() && doc.redo());
    assert_eq!(doc.buffer.text(), all);
}

#[test]
fn quitting_after_clear_keeps_the_kernel_and_late_reply_until_explicit_discard() {
    let mut book = Notebook::new(json!([{"text":"old"}]));
    book.state.hot_exit_enabled = false;
    let mock = book.mock();
    book.click("Cells");
    book.click("Clear All Outputs…");
    book.click("Clear All Outputs");
    let cleared = book.state.active_doc().unwrap().buffer.text();
    assert!(!cleared.contains("old"));
    assert!(book.state.has_dirty_tabs());
    book.frame(vec![]);
    book.frame(vec![]);
    book.frame(vec![Event::Paste("pending".into())]);
    let edited = book.draft().edited.unwrap();
    assert!(edited.contains("pending"));
    let quit = |book: &mut Notebook| {
        crate::actions::execute_command(&mut book.state, &book.ctx, "workbench.action.quit");
        assert_eq!(book.state.overlay, Overlay::Notebook);
        assert!(book.draft().confirm_close);
    };
    quit(&mut book);
    book.click("Keep Editing");
    assert_eq!(book.draft().edited.as_ref(), Some(&edited));
    book.click("Run Cell");
    assert_eq!(mock.commands.try_recv().unwrap(), Request::Run { id: 1, source: edited });
    quit(&mut book);
    let reply = json!({"id":1, "execution_count":1,"outputs":[{"text":"new"}]});
    mock.replies.send(Ok(reply.clone())).unwrap();
    book.click("Keep Editing");
    assert_eq!(book.draft().exec.reply.as_deref(), Some(&reply));
    assert!(book.draft().exec.kernel.is_some());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), cleared);
    book.click("Revert Cell");
    // Even an idle kernel holds state that the editor cannot checkpoint.
    quit(&mut book);
    book.escape();
    assert!(book.draft().exec.kernel.is_some());
    quit(&mut book);
    book.click("Discard and Quit");
    assert!(matches!(mock.commands.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    assert!(book.ctx.data(|d| d.get_temp::<Draft>(slot())).is_none());
    assert_eq!(book.state.overlay, Overlay::ConfirmQuit);
    assert!(!book.state.should_quit);
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), cleared);
}

#[test]
fn pending_clear_is_revoked_on_document_change_and_cannot_discard_a_late_result() {
    let mut book = Notebook::new(json!([{"text":"keep"}]));
    let original = book.state.active_doc().unwrap().buffer.text();
    book.click("Cells");
    book.click("Clear All Outputs…");
    let mut draft = book.draft();
    draft.exec.reply = Some(Arc::new(json!({"outputs":[{"text":"new"}],"execution_count":9})));
    book.ctx.data_mut(|d| d.insert_temp(slot(), draft));
    book.frame(vec![]);
    assert!(book.draft().menu.is_none());
    assert!(book.draft().exec.reply.is_some());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), original);
    book.click("Revert Cell");
    book.click("Cells");
    book.click("Clear Cell Outputs…");
    let replacement = original.replace("keep", "changed");
    book.state.active_doc_mut().unwrap().replace_all_text(&replacement);
    let frame = book.frame(vec![]);
    assert!(book.draft().menu.is_none());
    assert!(label(&frame, "Clear Cell Outputs").is_none());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), replacement);
    assert!(book.draft().exec.kernel.is_none());
}
