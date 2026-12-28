use super::*;
use crate::notebook::cells::{edit, Change};
use vsr_editor::TextBuffer;

fn change(text: &str, index: usize, action: Change) -> (String, usize) {
    let (op, selected) = edit(text, &parse(text).unwrap(), index, action).unwrap();
    let mut buffer = TextBuffer::from_text(text);
    op.apply(&mut buffer);
    let next = buffer.text();
    assert!(parse(&next).is_some());
    (next, selected)
}

#[test]
fn raw_moves_insertions_and_deletions_keep_mixed_newlines_and_escaped_fields() {
    let first = r#"{"cell_type":"code","id":"vsr-1","source":["x ] }"],"outputs":[{"data":{"x/custom":[1e+02,"😀"]}}]}"#;
    let second = "{\r\n \"cell_type\":\"markdown\", \"id\":\"vsr-3\", \"source\":\"🐈\"\n}";
    let third = r#"{"cell_type":"raw","source":"a","i\u0064":"vsr-2","metadata":{"id":"vsr-4"}}"#;
    let head = "{\r\n \"metadata\":{\"name\":\"猫\"}, \"nbformat\":4,\"nbformat_minor\":5,\"ce\\u006cls\":[\r\n  ";
    let tail = "\n ]\r\n}\n";
    let source = format!("{head}{first},  \n  {second} ,\r\n  {third}{tail}");
    let (moved, index) = change(&source, 1, Change::Up);
    assert_eq!(index, 0);
    assert_eq!(moved, format!("{head}{second},  \n  {first} ,\r\n  {third}{tail}"));
    assert_eq!(change(&moved, index, Change::Down), (source.clone(), 1));
    let (added, index) = change(&source, 1, Change::Code);
    assert_eq!(index, 2);
    let book = parse(&added).unwrap();
    assert_eq!(
        book["cells"][2],
        json!({
            "id":"vsr-4", "cell_type":"code", "execution_count":null,
            "metadata":{}, "source":[], "outputs":[]
        })
    );
    assert_eq!(change(&added, 2, Change::Delete), (source.clone(), 2));
    let (more, index) = change(&added, 3, Change::Markdown);
    assert_eq!(index, 4);
    assert_eq!(
        parse(&more).unwrap()["cells"][4],
        json!({
            "id":"vsr-5","cell_type":"markdown","metadata":{},"source":[]
        })
    );
    assert_eq!(change(&more, 4, Change::Delete), (added, 3));
    let (without_first, index) = change(&source, 0, Change::Delete);
    assert_eq!(index, 0);
    assert_eq!(without_first, format!("{head}{second} ,\r\n  {third}{tail}"));
}

#[test]
fn empty_and_legacy_books_keep_their_version_and_reject_unsafe_edits() {
    for space in ["", " ", "\r\n  "] {
        let source = format!(r#"{{"nbformat":4,"nbformat_minor":4,"cells":[{space}]}}"#);
        let (added, index) = change(&source, 0, Change::Markdown);
        let book = parse(&added).unwrap();
        assert_eq!(index, 0);
        assert!(book["cells"][0].get("id").is_none());
        assert_eq!(book["nbformat_minor"], 4);
        let (empty, selected) = change(&added, 0, Change::Delete);
        assert_eq!(selected, 0);
        assert_eq!(parse(&empty).unwrap(), parse(&source).unwrap());
        for action in [Change::Delete, Change::Up, Change::Down] {
            assert!(edit(&source, &parse(&source).unwrap(), 0, action).is_err());
        }
        for action in [Change::Up, Change::Down] {
            assert!(edit(&added, &book, 0, action).is_err());
        }
    }
    for source in [
        r#"{"nbformat":4,"cells":[],"ce\u006cls":[]}"#,
        r#"{"nbformat":4,"nbformat_minor":4,"nbformat_minor":5,"cells":[]}"#,
        r#"{"nbformat":4,"nbformat_minor":5,"cells":[{"id":"a","i\u0064":"b"}]}"#,
        r#"{"nbformat":4,"nbformat_minor":5,"cells":[{"id":"a"},{"id":"a"}]}"#,
        r#"{"nbformat":4,"cells":[null]}"#,
    ] {
        assert!(edit(source, &parse(source).unwrap(), 0, Change::Code).is_err());
    }
    let mut large = r#"{"nbformat":4,"cells":[]}"#.to_owned();
    large.push_str(&" ".repeat(MAX_FILE - large.len()));
    assert!(edit(&large, &parse(&large).unwrap(), 0, Change::Code).is_err());
}

#[test]
fn compact_menu_edits_an_empty_notebook_and_each_change_has_one_undo() {
    let mut notebook = Notebook::new(json!([]));
    notebook.screen = egui::vec2(300., 300.);
    let original = r#"{"nbformat":4,"nbformat_minor":5,"metadata":{},"cells":[]}"#;
    notebook.state.active_doc_mut().unwrap().replace_all_text(original);
    let mut versions = vec![original.to_owned()];
    for (command, selected) in
        [("Add Markdown", 0), ("Add Code", 1), ("Move Up", 0), ("Move Down", 1)]
    {
        notebook.click("Cells");
        notebook.click(command);
        notebook.frame(vec![]);
        let draft = notebook.draft();
        assert_eq!(draft.index, selected);
        assert!(draft.menu.is_none() && draft.exec.kernel.is_none());
        versions.push(notebook.state.active_doc().unwrap().buffer.text());
    }
    notebook.click("Cells");
    notebook.click("Delete Cell…");
    notebook.escape();
    assert_eq!(notebook.state.active_doc().unwrap().buffer.text(), versions[4]);
    notebook.click("Cells");
    notebook.click("Delete Cell…");
    notebook.click("Delete Cell");
    assert_eq!(notebook.state.active_doc().unwrap().buffer.text(), versions[1]);
    notebook.click("Close");
    let doc = notebook.state.active_doc_mut().unwrap();
    for version in versions.iter().rev() {
        assert!(doc.undo());
        assert_eq!(&doc.buffer.text(), version);
    }
    assert!(doc.redo());
    assert_eq!(doc.buffer.text(), versions[1]);
}

#[test]
fn edits_and_replies_block_navigation_and_kernel_survives_structure_changes() {
    let mut notebook = Notebook::new(json!([]));
    let mock = notebook.mock();
    let original = notebook.state.active_doc().unwrap().buffer.text();
    let mut draft = notebook.draft();
    draft.edited = Some("print(42)".into());
    notebook.ctx.data_mut(|d| d.insert_temp(slot(), draft));
    notebook.click("Cells");
    notebook.click("Next");
    assert!(notebook.draft().menu.is_none());
    assert_eq!(notebook.draft().edited.as_deref(), Some("print(42)"));
    notebook.click("Run Cell");
    assert_eq!(
        mock.commands.try_recv().unwrap(),
        Request::Run { id: 1, source: "print(42)".into() }
    );
    notebook.click("Cells");
    assert!(notebook.draft().menu.is_none());
    assert!(label(&notebook.frame(vec![]), "Interrupt").is_some());
    mock.replies.send(Ok(json!({"id":1,"execution_count":1,"outputs":[]}))).unwrap();
    notebook.frame(vec![]);
    notebook.click("Cells");
    notebook.click("Next");
    let draft = notebook.draft();
    assert!(draft.menu.is_none() && draft.exec.reply.is_some());
    assert_eq!(draft.index, 0);
    assert_eq!(notebook.state.active_doc().unwrap().buffer.text(), original);
    notebook.click("Apply Cell");
    notebook.click("Cells");
    notebook.click("Move Down");
    notebook.click("Cells");
    notebook.click("Add Markdown");
    assert!(notebook.draft().exec.kernel.is_some());
    assert!(mock.commands.try_recv().is_err());
    notebook.click("Previous");
    notebook.click("Run Cell");
    assert_eq!(
        mock.commands.try_recv().unwrap(),
        Request::Run { id: 2, source: "print(42)".into() }
    );
}

#[test]
fn pending_delete_is_bound_to_the_exact_document_revision() {
    let mut notebook = Notebook::new(json!([]));
    notebook.click("Cells");
    notebook.click("Delete Cell…");
    let replacement = r#"{"nbformat":4,"cells":[{"cell_type":"markdown","source":"keep"}]}"#;
    notebook.state.active_doc_mut().unwrap().replace_all_text(replacement);
    let frame = notebook.frame(vec![]);
    assert!(notebook.draft().menu.is_none());
    assert!(label(&frame, "Delete Cell").is_none());
    assert_eq!(notebook.state.active_doc().unwrap().buffer.text(), replacement);
}
