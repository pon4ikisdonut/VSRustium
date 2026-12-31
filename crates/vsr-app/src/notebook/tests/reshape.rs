use super::*;
use crate::notebook::cells::{Command, Menu, Reshape};
use egui::{Key, Modifiers};

fn change(
    book: &mut Notebook,
    index: usize,
    edit: Reshape,
) -> anyhow::Result<(usize, Option<usize>)> {
    let doc = book.state.active_doc_mut().unwrap();
    let snapshot = parse(&doc.buffer.text()).unwrap();
    Command::Reshape(edit).apply(doc, &snapshot, index)
}

fn press(book: &mut Notebook, modifiers: Modifiers, key: Key) {
    for pressed in [true, false] {
        book.frame(vec![Event::Key { key, modifiers, pressed, repeat: false, physical_key: None }]);
    }
}

fn here(book: &Notebook) -> Option<usize> {
    caret(&book.ctx, binding(&book.state).with(("notebook-source", book.draft().index)))
}

#[test]
fn reshape_split_keeps_crlf_emoji_ids_neighbors_and_exact_attachment_bytes() {
    let mut book = Notebook::new(json!([]));
    let path = book._profile.path().join("orbit.ipynb");
    let head = concat!(
        "\u{feff}{\"nbformat\":4,\"nbformat_minor\":5,\"cells\":[\r\n",
        r#"    {"cell_type":"raw","source":"甲","id":"vsr-1","metadata":{"custom": 9e+01}},"#,
        "\n\t",
    );
    let tail = concat!(
        " ,\r\n",
        r#"  {"cell_type":"code","id":"vsr-3","source":"","metadata":{},"execution_count":1,"outputs":[{"text":"keep"}]}"#,
        "\n]}\r\n"
    );
    let data = r#"{"p":{"image/png":[ "png" ], "x/unknown":900719925474099312345}}"#;
    let original = format!(
        r#"{head}{{"id":"left","cell_type":"markdown","sour\u0063e":["😀λ\r","\n","![plot](attachment:p)"],"metadata":{{ "name":"origin", "factor":1e-02 }},"attachments":{data}}}{tail}"#
    );
    std::fs::write(&path, &original).unwrap();
    book.state.open_file(&path).unwrap();
    // Saving intentionally normalizes a mixed file to the selected line
    // ending. Compare the in-memory buffer to test exact structural edits.
    let head = head.strip_prefix('\u{feff}').unwrap();
    let before = book.state.active_doc().unwrap().buffer.text();
    assert_eq!(before, original.strip_prefix('\u{feff}').unwrap());
    assert_eq!(change(&mut book, 1, Reshape::Split(2)).unwrap(), (2, Some(0)));
    let once = book.state.active_doc().unwrap().buffer.text();
    let raw = &once;
    assert!(raw.starts_with(head) && raw.ends_with(tail));
    assert_eq!(raw.matches(data).count(), 2);
    assert_eq!(raw.matches("1e-02").count(), 1);
    let parsed = parse(&book.state.active_doc().unwrap().buffer.text()).unwrap();
    assert_eq!(parsed["cells"][1]["source"], json!(["😀λ\r\n"]));
    assert_eq!(parsed["cells"][1]["id"], "left");
    assert_eq!(parsed["cells"][2]["metadata"], json!({}));
    assert_eq!(parsed["cells"][2]["id"], "vsr-2");
    assert_eq!(parsed["cells"][2]["source"], json!(["![plot](attachment:p)"]));
    assert_eq!(change(&mut book, 2, Reshape::Previous).unwrap(), (1, Some(4)));
    let doc = book.state.active_doc_mut().unwrap();
    let joined = doc.buffer.text();
    assert!(doc.to_save_bytes().starts_with(b"\xef\xbb\xbf"));
    let raw = &joined;
    assert!(raw.starts_with(head) && raw.ends_with(tail));
    assert_eq!(raw.matches(data).count(), 1);
    assert_eq!(
        parse(&doc.buffer.text()).unwrap()["cells"][1]["source"],
        json!(["😀λ\r\n", "![plot](attachment:p)"])
    );
    assert_eq!(doc.history.undo_len(), 2);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), once);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), before);
    assert!(!doc.is_dirty());
    assert!(doc.redo() && doc.redo());
    assert_eq!(doc.buffer.text(), joined);
    assert_eq!(std::fs::read(path).unwrap(), original.as_bytes());
}

#[test]
fn reshape_join_combines_raw_attachments_and_preserves_legacy_source_kind() {
    let mut book = Notebook::new(json!([]));
    let original = r#"{"nbformat":4,"nbformat_minor":4,"cells":[{"cell_type":"raw","source":"甲","metadata":{"format":"text/plain"},"attachments":{"a":{"mime":9e+10}}},{"cell_type":"raw","source":["🌍","c"],"attachments":{"\u0061":{"mime":9e+10},"b":{"custom": [ 1e-2 ]}}}]}"#;
    book.state.active_doc_mut().unwrap().replace_all_text(original);
    assert_eq!(change(&mut book, 0, Reshape::Next).unwrap(), (0, Some(2)));
    let doc = book.state.active_doc_mut().unwrap();
    let raw = doc.buffer.text();
    assert_eq!(raw.matches("9e+10").count(), 1);
    assert!(raw.contains(r#""b":{"custom": [ 1e-2 ]}"#));
    let parsed = parse(&raw).unwrap();
    assert_eq!(parsed["cells"][0]["source"], "甲\n🌍c");
    assert!(parsed["cells"][0].get("id").is_none());
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), original);
    assert_eq!(change(&mut book, 1, Reshape::Split(1)).unwrap(), (2, Some(0)));
    let cell = &parse(&book.state.active_doc().unwrap().buffer.text()).unwrap()["cells"][2];
    assert!(cell.get("id").is_none());
    assert_eq!(cell["source"], json!(["c"]));
}

#[test]
fn reshape_rejects_lost_data_bad_ids_and_oversized_changes_before_editing() {
    let mut book = Notebook::new(json!([]));
    let a = r#"{"cell_type":"markdown","id":"a","source":"a","attachments":{"p":{"mime":"x"}}}"#;
    let b = r#"{"cell_type":"markdown","id":"b","source":"b"}"#;
    let mut cases = vec![
        (a.to_string(), b.to_string(), Reshape::Split(2)),
        (a.to_string(), b.to_string(), Reshape::Previous),
        (a.to_string(), b.replace("markdown", "raw"), Reshape::Next),
        (a.to_string(), b.replace(r#""id":"b","#, ""), Reshape::Next),
        (a.to_string(), b.replace(r#""id":"b""#, r#""id":"a""#), Reshape::Split(0)),
        (a.to_string(), b.replace(r#""id":"b""#, r#""id":"?""#), Reshape::Next),
        (
            a.replace(r#""source":"a""#, r#""source":"a","sour\u0063e":"b""#),
            b.to_string(),
            Reshape::Split(0),
        ),
        (
            a.replace(r#""source":"a""#, &format!(r#""source":"{}""#, "x".repeat(MAX_CELL))),
            b.to_string(),
            Reshape::Next,
        ),
    ];
    for field in [
        r#""attachments":{"\u0070":{"mime":"y"}}"#,
        r#""metadata":{"tags":["keep"]}"#,
        r#""metadata":{"deletable":false}"#,
        r#""metadata":{"a":1,"\u0061":2}"#,
        r#""unexpected":9e+100"#,
        r#""outputs":[{"text":"keep"}]"#,
        r#""execution_count":23"#,
    ] {
        cases.push((a.to_string(), format!("{{{field},{}", &b[1..]), Reshape::Next));
    }
    for field in [
        r#""metadata":{"editable":false}"#,
        r#""metadata":{"trusted":true}"#,
        r#""outputs":[{"text":"keep"}]"#,
        r#""execution_count":2"#,
    ] {
        cases.push((format!("{{{field},{}", &a[1..]), b.to_string(), Reshape::Split(0)));
    }
    for (left, right, action) in cases {
        let raw = format!(r#"{{"nbformat":4,"nbformat_minor":5,"cells":[{left},{right}]}}"#);
        book.state.active_doc_mut().unwrap().replace_all_text(&raw);
        let version = book.state.active_doc().unwrap().version;
        assert!(change(&mut book, 0, action).is_err());
        assert_eq!(book.state.active_doc().unwrap().version, version);
        assert_eq!(book.state.active_doc().unwrap().buffer.text(), raw);
    }
    let mut large = format!(r#"{{"nbformat":4,"cells":[{a}]}}"#);
    large.push_str(&" ".repeat(MAX_FILE - large.len()));
    book.state.active_doc_mut().unwrap().replace_all_text(&large);
    assert!(change(&mut book, 0, Reshape::Split(1)).is_err());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), large);
}

#[test]
fn reshape_keyboard_and_cells_menu_retain_focus_and_never_request_execution() {
    let mut book = Notebook::new(json!([]));
    let mock = book.mock();
    let original = book.state.active_doc().unwrap().buffer.text();
    book.frame(vec![]);
    press(&mut book, Modifiers::NONE, Key::Home);
    press(&mut book, Modifiers::NONE, Key::ArrowRight);
    assert_eq!(here(&book), Some(1));
    press(&mut book, Modifiers::CTRL, Key::K);
    assert_eq!(book.draft().edited.as_deref(), Some("x = 41"));
    press(&mut book, Modifiers::CTRL | Modifiers::SHIFT, Key::Pipe);
    assert_eq!(book.draft().index, 1);
    assert_eq!(book.draft().edited.as_deref(), Some(" = 41"));
    assert_eq!(here(&book), Some(0));
    let parsed = parse(&book.state.active_doc().unwrap().buffer.text()).unwrap();
    assert_eq!(parsed["cells"][0]["source"], "x");
    assert_eq!(parsed["cells"][1]["outputs"], json!([]));
    assert_eq!(parsed["cells"][1]["execution_count"], Value::Null);
    book.click("Cells");
    press(&mut book, Modifiers::CTRL | Modifiers::ALT | Modifiers::SHIFT, Key::J);
    assert_eq!(book.draft().index, 0);
    assert_eq!(book.draft().edited.as_deref(), Some("x\n = 41"));
    assert_eq!(here(&book), Some(2));
    book.click("Cells");
    book.click("Split Cell");
    book.frame(vec![]);
    assert_eq!(book.draft().index, 1);
    book.click("Cells");
    book.click("Join With Next Cell");
    book.frame(vec![]);
    assert_eq!(book.draft().edited.as_deref(), Some(" = 41\nprint(x)"));
    assert_eq!(here(&book), Some(6));
    assert!(book.draft().exec.kernel.is_some() && mock.commands.try_recv().is_err());
    book.click("Close");
    let doc = book.state.active_doc_mut().unwrap();
    for _ in 0..4 {
        assert!(doc.undo());
    }
    assert_eq!(doc.buffer.text(), original);
}

#[test]
fn reshape_shortcuts_reject_stale_dirty_and_busy_notebooks() {
    let mut book = Notebook::new(json!([]));
    let mock = book.mock();
    let original = book.state.active_doc().unwrap().buffer.text();
    let prefix = |book: &mut Notebook| press(book, Modifiers::CTRL, Key::K);
    let suffix =
        |book: &mut Notebook| press(book, Modifiers::CTRL | Modifiers::SHIFT, Key::Backslash);
    book.frame(vec![]);
    prefix(&mut book);
    press(&mut book, Modifiers::CTRL, Key::Enter);
    assert!(mock.commands.try_recv().is_err());
    prefix(&mut book);
    book.frame(vec![Event::Paste("draft".into())]);
    suffix(&mut book);
    assert!(book.draft().edited.unwrap().contains("draft"));
    prefix(&mut book);
    suffix(&mut book);
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), original);
    book.click("Revert Cell");
    book.click("Run Cell");
    assert!(matches!(mock.commands.try_recv().unwrap(), Request::Run { .. }));
    prefix(&mut book);
    suffix(&mut book);
    assert!(book.draft().exec.busy());
    mock.replies.send(Ok(json!({"id":1,"execution_count":1,"outputs":[]}))).unwrap();
    book.frame(vec![]);
    prefix(&mut book);
    suffix(&mut book);
    assert!(book.draft().exec.reply.is_some());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), original);
    book.click("Revert Cell");
    book.click("Cells");
    let changed = r#"{"nbformat":4,"cells":[{"cell_type":"raw","source":"keep"}]}"#;
    book.state.active_doc_mut().unwrap().replace_all_text(changed);
    press(&mut book, Modifiers::CTRL | Modifiers::ALT, Key::J);
    assert!(book.draft().menu.is_none());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), changed);
}

#[test]
fn reshape_direct_click_explains_why_existing_results_block_join() {
    let mut book = Notebook::new(json!([{"output_type":"stream","name":"stdout","text":"old"}]));
    let original = book.state.active_doc().unwrap().buffer.text();
    book.click("Cells");
    book.click("Join With Next Cell");
    let draft = book.draft();
    assert!(matches!(draft.menu, Some(Menu::Blocked(message)) if message.contains("results")));
    book.click("Cancel");
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), original);
}
