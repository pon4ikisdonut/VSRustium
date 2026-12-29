use super::*;
use egui::{Key, Modifiers};

fn key(key: Key, modifiers: Modifiers, pressed: bool) -> Event {
    Event::Key { key, modifiers, pressed, repeat: false, physical_key: None }
}

fn press(book: &mut Notebook, modifiers: Modifiers, button: Key) {
    book.frame(vec![key(button, modifiers, true)]);
    book.frame(vec![key(button, modifiers, false)]);
}

fn blank() -> Notebook {
    let mut book = Notebook::new(json!([]));
    book.state.active_doc_mut().unwrap().replace_all_text(
        &json!({
            "nbformat":4, "metadata":{"keep":true}, "cells":[
                {"cell_type":"code","source":[],"outputs":[],"execution_count":null},
                {"cell_type":"markdown","source":""},
                {"cell_type":"raw","source":""}
            ]
        })
        .to_string(),
    );
    book.frame(vec![]);
    book.frame(vec![]);
    book
}

#[test]
fn keyboard_run_stays_put_then_apply_next_commits_source_and_matching_reply_once() {
    let mut book = blank();
    let mock = book.mock();
    let original = book.state.active_doc().unwrap().buffer.text();
    let source = "print('Ω')";
    book.frame(vec![Event::Paste(source.into())]);
    press(&mut book, Modifiers::ALT, Key::ArrowDown);
    assert_eq!(book.draft().index, 0);
    press(&mut book, Modifiers::CTRL, Key::Enter);
    assert_eq!(mock.commands.try_recv().unwrap(), Request::Run { id: 1, source: source.into() });
    press(&mut book, Modifiers::CTRL, Key::Enter);
    press(&mut book, Modifiers::SHIFT, Key::Enter);
    assert!(book.draft().exec.busy() && book.draft().index == 0);
    let reply = json!({"id":1, "execution_count":3, "outputs":[
        {"output_type":"stream","name":"stdout","text":"Ω\n"}
    ]});
    mock.replies.send(Ok(reply.clone())).unwrap();
    // A key pressed while waiting must not commit a reply before it is shown.
    press(&mut book, Modifiers::SHIFT, Key::Enter);
    assert!(book.draft().exec.reply.is_some());
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), original);
    press(&mut book, Modifiers::SHIFT, Key::Enter);
    assert_eq!(book.draft().index, 1);
    assert!(book.draft().exec.kernel.is_some() && book.draft().exec.reply.is_none());
    assert!(mock.commands.try_recv().is_err());
    let applied = book.state.active_doc().unwrap().buffer.text();
    let saved = parse(&applied).unwrap();
    assert_eq!(saved["cells"][0]["source"], json!([source]));
    assert_eq!(saved["cells"][0]["outputs"], reply["outputs"]);
    assert_eq!(saved["cells"][0]["execution_count"], 3);
    assert_eq!(saved["metadata"]["keep"], true);
    press(&mut book, Modifiers::ALT, Key::ArrowUp);
    assert_eq!(book.draft().index, 0);
    press(&mut book, Modifiers::ALT, Key::ArrowDown);
    assert_eq!(book.draft().index, 1);
    book.click("Close");
    let doc = book.state.active_doc_mut().unwrap();
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), original);
    assert!(doc.redo());
    assert_eq!(doc.buffer.text(), applied);
}

#[test]
fn shortcuts_cannot_approve_or_discard_an_unapplied_draft() {
    let mut book = blank();
    book.screen = egui::vec2(300., 300.);
    let original = book.state.active_doc().unwrap().buffer.text();
    book.frame(vec![Event::Paste("pending".into())]);
    press(&mut book, Modifiers::CTRL, Key::Enter);
    assert!(book.draft().exec.prompt_open());
    press(&mut book, Modifiers::CTRL, Key::Enter);
    press(&mut book, Modifiers::SHIFT, Key::Enter);
    assert!(book.draft().exec.prompt_open() && book.draft().exec.kernel.is_none());
    book.escape();
    assert_eq!(book.draft().edited.as_deref(), Some("pending"));
    book.click("Close");
    assert!(book.draft().confirm_close);
    press(&mut book, Modifiers::SHIFT, Key::Enter);
    book.click("Keep Editing");
    assert_eq!(book.draft().edited.as_deref(), Some("pending"));
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), original);
    book.click("Apply & Next");
    assert_eq!(book.draft().index, 1);
    assert!(book.draft().exec.kernel.is_none() && !book.draft().exec.prompt_open());
    book.frame(vec![]);
    book.frame(vec![Event::Paste("# Title".into())]);
    press(&mut book, Modifiers::CTRL, Key::Enter);
    assert!(book.draft().markdown_preview);
    press(&mut book, Modifiers::SHIFT, Key::Enter);
    assert_eq!(book.draft().index, 2);
    assert!(!book.draft().markdown_preview);
    book.frame(vec![Event::Text("raw".into())]);
    press(&mut book, Modifiers::NONE, Key::Enter);
    press(&mut book, Modifiers::SHIFT, Key::Enter);
    assert_eq!(book.draft().index, 2);
    let saved = parse(&book.state.active_doc().unwrap().buffer.text()).unwrap();
    assert_eq!(saved["cells"][0]["source"], json!(["pending"]));
    assert_eq!(saved["cells"][1]["source"], "# Title");
    assert_eq!(saved["cells"][2]["source"], "raw\n");
    book.click("Close");
    let doc = book.state.active_doc_mut().unwrap();
    for _ in 0..3 {
        assert!(doc.undo());
    }
    assert_eq!(doc.buffer.text(), original);
}

#[test]
fn menus_repeats_mixed_events_and_popups_cannot_run_the_kernel() {
    let mut book = blank();
    let mock = book.mock();
    book.click("Cells");
    press(&mut book, Modifiers::CTRL, Key::Enter);
    press(&mut book, Modifiers::SHIFT, Key::Enter);
    assert!(book.draft().menu.is_some());
    book.escape();
    let popup = egui::Id::new("other-popup");
    book.ctx.memory_mut(|m| m.toggle_popup(popup));
    press(&mut book, Modifiers::CTRL, Key::Enter);
    book.ctx.memory_mut(|m| m.close_popup());
    book.frame(vec![Event::Paste("paste".into()), key(Key::Enter, Modifiers::CTRL, true)]);
    book.frame(vec![key(Key::Enter, Modifiers::CTRL, true)]);
    book.frame(vec![key(Key::Enter, Modifiers::CTRL, false)]);
    assert!(mock.commands.try_recv().is_err());
    assert!(!book.draft().exec.busy());
    assert_eq!(book.draft().index, 0);
}

#[test]
fn failed_apply_stays_on_the_draft_instead_of_skipping_a_cell() {
    let mut book = blank();
    let original = r#"{"nbformat":4,"cells":[{"cell_type":"code","source":"a","source":""},{"cell_type":"raw","source":"b"}]}"#;
    book.state.active_doc_mut().unwrap().replace_all_text(original);
    book.frame(vec![]);
    book.frame(vec![]);
    book.frame(vec![Event::Text("unapplied".into())]);
    press(&mut book, Modifiers::SHIFT, Key::Enter);
    let draft = book.draft();
    assert!(draft.apply_error && draft.index == 0);
    assert_eq!(draft.edited.as_deref(), Some("unapplied"));
    assert_eq!(book.state.active_doc().unwrap().buffer.text(), original);
    book.click("Close");
    book.click("Discard and Close");
    assert_eq!(book.state.overlay, Overlay::None);
}
