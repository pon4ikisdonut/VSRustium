use super::*;
use crate::host::{
    self, activation, payload,
    snapshot_tests::{isolated, wait, with_node},
    Host, Process, VsrAppState, Workspace,
};
use serde_json::json;
use std::{fs, path::Path};
use vsr_editor::Cursor;

mod snippets;

const INPUT: &str = "🚀aß\r\nx日y\n🦀Z\r\n";

fn example(root: &Path) -> Result<VsrAppState> {
    let mut state = isolated(root)?;
    let path = root.join("example.txt");
    fs::write(&path, INPUT)?;
    state.open_file(&path).expect("editor");
    let doc = state.active_doc_mut().unwrap();
    doc.cursors = vec![Cursor::selection(3, 1), Cursor::selection(5, 7), Cursor::collapsed(10)];
    doc.cursors[1].preferred_col = Some(6);
    Ok(state)
}

fn activate(state: &mut VsrAppState, ctx: &egui::Context, root: &Path) -> Result<()> {
    fs::write(root.join("package.json"), include_str!("fixture/package.json"))?;
    fs::write(root.join("index.cjs"), include_str!("fixture/index.cjs"))?;
    state.host = Host {
        process: Some(Process::spawn()?),
        source: Some(root.to_owned()),
        workspace: Some(Workspace::capture(state)),
        ..Host::default()
    };
    host::submit(state, activation(root)?.0)?;
    wait(state, ctx);
    assert!(state.host.commands.iter().any(|(id, _)| id == "selection.upper"));
    Ok(())
}

#[test]
fn host_word_ranges_live_node_validates_and_replaces_words_in_one_undo() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut state = isolated(tmp.path())?;
    let input = "🚀 alpha_beta.foo  -12.5ms\r\n\rтест-два\u{2028}🦀\nend";
    let path = tmp.path().join("words.txt");
    fs::write(&path, input)?;
    state.open_file(&path).expect("editor");
    let doc = state.active_doc_mut().unwrap();
    doc.cursors = vec![Cursor::collapsed(12), Cursor::collapsed(35), Cursor::collapsed(40)];
    let before = doc.cursors.clone();
    assert_eq!(selections(doc)?, [(13, 13), (36, 36), (42, 42)]);
    activate(&mut state, &ctx, tmp.path())?;
    host::registered(&mut state, "selection.rangeChecks")?;
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "Word range checks passed");
    assert_eq!(state.active_doc().unwrap().history.undo_len(), 0);
    host::registered(&mut state, "selection.words")?;
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "Words: 3");
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "🚀 ALPHA_BETA.foo  -12.5ms\r\n\rтест-ДВА\u{2028}🦀\nEND");
    assert_eq!(doc.history.undo_len(), 1);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), input);
    assert_eq!(doc.cursors, before);
    assert_eq!(fs::read_to_string(path)?, input);

    for (length, expected) in [(0, "Words: 0"), (8192, "Words: 1"), (8193, "Words: 0")] {
        state.new_untitled_tab();
        let doc = state.active_doc_mut().unwrap();
        doc.buffer = TextBuffer::from_text(&"x".repeat(length));
        host::registered(&mut state, "selection.words")?;
        wait(&mut state, &ctx);
        assert_eq!(state.status_toast.as_ref().unwrap().message, expected);
        if length != 8192 {
            assert!(!state.active_doc().unwrap().is_dirty());
        }
    }
    Ok(())
}

#[test]
fn host_selections_exact_offsets_limit_and_activation_scope() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut state = example(tmp.path())?;
    for request in [json!({"command":"ordinary"}), json!({"treeCommand":{"id":"item"}})] {
        let (body, _) = payload(&state, request, None)?;
        assert_eq!(body["doc"]["selections"], json!([[4, 2], [6, 8], [12, 12]]));
    }
    let (body, _) = payload(&state, json!({"entry":"activate"}), Some("delayed".into()))?;
    assert!(body["doc"].get("selections").is_none());
    let request = json!({"command":"ordinary"});
    let doc = state.active_doc_mut().unwrap();
    doc.cursors[1] = Cursor::collapsed(4);
    assert!(payload(&state, request.clone(), None).is_err(), "inside CRLF");
    let doc = state.active_doc_mut().unwrap();
    doc.buffer = TextBuffer::from_text(&"x".repeat(LIMIT));
    doc.cursors = (0..LIMIT).map(Cursor::collapsed).collect();
    let (body, _) = payload(&state, request.clone(), None)?;
    assert_eq!(body["doc"]["selections"].as_array().unwrap().len(), LIMIT);
    state.active_doc_mut().unwrap().cursors.push(Cursor::collapsed(LIMIT));
    assert!(host::submit(&mut state, request).unwrap_err().to_string().contains("512"));
    assert!(payload(&state, json!({"entry":"activate"}), Some("delayed".into())).is_err());
    assert!(state.host.pending.is_none());
    Ok(())
}

#[test]
fn host_selections_invalid_edit_rejects_entire_batch() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut state = example(tmp.path())?;
    let doc = state.active_doc_mut().unwrap();
    let before = doc.cursors.clone();
    for (a, b) in [(1, 2), (5, 6), (4, 3), (9, usize::MAX)] {
        let edit = Edit::Changes(vec![(0, 0, "partial".into()), (a, b, "bad".into())]);
        assert!(edit.apply(doc, false).is_err());
    }
    let overlap = Edit::Changes(vec![(0, 3, "partial".into()), (2, 4, "overlap".into())]);
    assert!(overlap.apply(doc, false).is_err());
    let edits = vec![(0, 0, "x"); LIMIT + 1];
    assert!(serde_json::from_str::<Edit>(&serde_json::to_string(&edits)?).is_err());
    assert!(Edit::Changes(vec![(0, 0, "x".repeat(MAX_EDITOR_BYTES))]).apply(doc, false).is_err());
    assert!(Edit::Text("x".repeat(MAX_EDITOR_BYTES + 1)).apply(doc, true).is_err());
    assert!(Edit::Text("\n".repeat(MAX_EDITOR_BYTES / 2 + 1)).apply(doc, true).is_err());
    assert_eq!(doc.buffer.text(), INPUT);
    assert_eq!(doc.cursors, before);
    assert_eq!(doc.history.undo_len(), 0);
    assert!(!doc.has_journal());
    doc.buffer = TextBuffer::from_text("x\n");
    // Both changes fit after CRLF -> LF conversion but not on the wire.
    let part = "\r\n".repeat(MAX_EDITOR_BYTES / 4 + 1);
    let raw = Edit::Changes(vec![(0, 0, part.clone()), (1, 1, part)]);
    assert!(raw.apply(doc, false).is_err());
    assert_eq!(doc.buffer.text(), "x\n");
    assert!(!doc.has_journal());
    Ok(())
}

#[test]
fn host_selections_joined_crlf_keeps_next_snapshot_valid() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut state = isolated(tmp.path())?;
    state.new_untitled_tab();
    let doc = state.active_doc_mut().unwrap();
    doc.buffer = TextBuffer::from_text("🚀\rxy\n🦀");
    doc.cursors = vec![Cursor::selection(4, 2)];
    Edit::Changes(vec![(3, 4, String::new()), (4, 5, String::new())]).apply(doc, false)?;
    assert_eq!(doc.buffer.text(), "🚀\r\n🦀");
    assert_eq!(selections(doc)?, [(2, 2)]);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "🚀\rxy\n🦀");
    assert_eq!(selections(doc)?, [(5, 3)]);
    assert!(doc.redo());
    assert_eq!(selections(doc)?, [(2, 2)]);
    Ok(())
}

#[test]
fn host_selections_live_node_protocol_lines_and_normalized_byte_limit() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut state = isolated(tmp.path())?;
    state.new_untitled_tab();
    let doc = state.active_doc_mut().unwrap();
    let mixed = "🚀\ra\u{2028}🦀b\r\n🌙c\n";
    doc.buffer = TextBuffer::from_text(mixed);
    doc.cursors = vec![Cursor::selection(2, 3), Cursor::selection(6, 5), Cursor::selection(9, 10)];
    assert_eq!(selections(doc)?, [(3, 4), (8, 7), (12, 13)]);
    activate(&mut state, &ctx, tmp.path())?;
    host::registered(&mut state, "selection.upper")?;
    wait(&mut state, &ctx);
    // U+2028 remains one UTF-16 unit on the same line in the Node API.
    assert_eq!(
        state.status_toast.as_ref().unwrap().message,
        r#"[[1,1,false,"a"],[1,4,true,"b"],[2,3,false,"c"]]"#
    );
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "🚀\rA\u{2028}🦀B\r\n🌙C\n");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), mixed);

    state.new_untitled_tab();
    let doc = state.active_doc_mut().unwrap();
    let input = format!("ab\r\n{}", "x".repeat(MAX_EDITOR_BYTES - 5));
    doc.buffer = TextBuffer::from_text(&input);
    doc.cursors = vec![Cursor::selection(0, 2)];
    host::registered(&mut state, "selection.boundary")?;
    wait(&mut state, &ctx);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.len_bytes(), MAX_EDITOR_BYTES);
    assert_eq!(doc.buffer.slice_chars(0, 5), "ABC\r\n");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), input);
    assert_eq!(doc.cursors, [Cursor::selection(0, 2)]);
    Ok(())
}

#[test]
fn host_selections_live_node_replaces_all_and_undo_restores_cursors() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut state = example(tmp.path())?;
    activate(&mut state, &ctx, tmp.path())?;
    let before = state.active_doc().unwrap().cursors.clone();
    host::registered(&mut state, "selection.upper")?;
    wait(&mut state, &ctx);
    assert_eq!(
        state.status_toast.as_ref().unwrap().message,
        r#"[[0,2,true,"aß"],[1,2,false,"x日"],[2,2,false,""]]"#
    );
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "🚀ASS\r\nX日y\n🦀•Z\r\n");
    assert_eq!(doc.cursors[0], Cursor::selection(4, 1));
    assert_eq!(doc.cursors[1].range(), (6, 8));
    assert_eq!(doc.cursors[2], Cursor::collapsed(12));
    let after = doc.cursors.clone();
    assert_eq!(doc.take_journal().len(), 3);
    assert_eq!(doc.history.undo_len(), 1);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), INPUT);
    assert_eq!(doc.cursors, before);
    assert!(!doc.is_dirty());
    assert!(doc.redo());
    assert_eq!(doc.cursors, after);
    assert!(doc.undo());
    host::registered(&mut state, "selection.invalid")?;
    wait(&mut state, &ctx);
    assert!(state.status_toast.as_ref().unwrap().message.contains("UTF-16"));
    assert_eq!(state.active_doc().unwrap().buffer.text(), INPUT);
    host::registered(&mut state, "selection.insert")?;
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "🚀ABaß\r\nx日y\n🦀Z\r\n");
    assert!(state.active_doc_mut().unwrap().undo());
    assert_eq!(state.active_doc().unwrap().cursors, before);
    assert_eq!(fs::read_to_string(tmp.path().join("example.txt"))?, INPUT);

    state.new_untitled_tab();
    let doc = state.active_doc_mut().unwrap();
    doc.insert_text(&"x".repeat(LIMIT));
    doc.cursors = (0..LIMIT).map(Cursor::collapsed).collect();
    let before = doc.cursors.clone();
    host::registered(&mut state, "selection.upper")?;
    wait(&mut state, &ctx);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "•x".repeat(LIMIT));
    assert_eq!(doc.cursors.len(), LIMIT);
    assert!(doc.undo());
    assert_eq!(doc.cursors, before);
    assert_eq!(doc.buffer.text(), "x".repeat(LIMIT));
    doc.cursors.push(Cursor::collapsed(LIMIT));
    assert!(host::registered(&mut state, "selection.upper").is_err());
    assert!(state.host.pending.is_none());
    Ok(())
}

#[test]
fn host_selections_reject_secondary_changes_and_switch_away_then_back() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut state = example(tmp.path())?;
    activate(&mut state, &ctx, tmp.path())?;
    let tab = state.active_tab.unwrap();
    let before = state.active_doc().unwrap().cursors.clone();
    for switch in [false, true] {
        host::registered(&mut state, "selection.upper")?;
        if switch {
            state.new_untitled_tab();
        } else {
            state.active_doc_mut().unwrap().cursors[1] = Cursor::selection(7, 5);
        }
        host::poll(&mut state, &ctx);
        state.select_tab(tab);
        state.active_doc_mut().unwrap().cursors.clone_from(&before);
        wait(&mut state, &ctx);
        assert!(state.status_toast.as_ref().unwrap().message.contains("edit skipped"));
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.buffer.text(), INPUT);
        assert_eq!(doc.history.undo_len(), 0);
        assert_eq!(doc.cursors, before);
    }
    Ok(())
}

#[test]
fn show_text_document_live_node_uses_dirty_utf16_snapshot_and_acknowledges_selection() -> Result<()>
{
    if !with_node() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut state = example(tmp.path())?;
    let doc = state.active_doc_mut().unwrap();
    doc.cursors = vec![Cursor::collapsed(3)];
    doc.insert_text("!");
    doc.cursors.push(Cursor::collapsed(0));
    let version = doc.version;
    let text = doc.buffer.text();
    activate(&mut state, &ctx, tmp.path())?;
    state.editor_focused = false;
    state.terminal_focused = true;
    host::registered(&mut state, "selection.showChecks")?;
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "Selection confirmed");
    let doc = state.active_doc().unwrap();
    assert_eq!(doc.cursors, [Cursor::selection(6, 11)]);
    assert_eq!(state.reveal_target, Some((doc.id, version, doc.cursor_position())));
    assert!(doc.is_dirty() && !state.editor_focused && state.terminal_focused);
    assert_eq!(doc.version, version);
    assert_eq!(doc.history.undo_len(), 1);
    assert_eq!(doc.buffer.text(), text);

    host::registered(&mut state, "selection.showEdit")?;
    wait(&mut state, &ctx);
    assert!(state.editor_focused && !state.terminal_focused);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "🚀aß!\r\nx日y\nokZ\r\n");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), text);
    assert_eq!(doc.cursors, [Cursor::selection(10, 11)]);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), INPUT);
    assert_eq!(fs::read_to_string(tmp.path().join("example.txt"))?, INPUT);
    Ok(())
}

#[test]
fn show_text_document_live_node_rejects_stale_requests_before_reporting_success() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut state = example(tmp.path())?;
    activate(&mut state, &ctx, tmp.path())?;
    let tab = state.active_tab.unwrap();
    for mode in ["selection", "tab", "version"] {
        state.status_toast = None;
        host::registered(&mut state, "selection.staleShow")?;
        match mode {
            "selection" => state.active_doc_mut().unwrap().cursors[1] = Cursor::collapsed(6),
            "tab" => {
                state.new_untitled_tab();
            }
            _ => state.active_doc_mut().unwrap().insert_text("user"),
        }
        let doc = state.active_doc().unwrap();
        let before = (doc.cursors.clone(), doc.buffer.text());
        wait(&mut state, &ctx);
        assert_eq!(state.status_toast.as_ref().unwrap().message, "Navigation rejected");
        let doc = state.active_doc().unwrap();
        assert_eq!((doc.cursors.clone(), doc.buffer.text()), before);
        state.select_tab(tab);
    }
    state.new_untitled_tab();
    host::registered(&mut state, "selection.show")?;
    wait(&mut state, &ctx);
    assert!(state.status_toast.as_ref().unwrap().message.contains("local file"));
    Ok(())
}
