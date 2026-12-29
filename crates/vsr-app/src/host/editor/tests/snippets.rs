use super::*;
use crate::host::editor::snippet::insert;

#[test]
fn host_snippets_reject_unsafe_forms_and_limits_atomically() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut state = example(tmp.path())?;
    assert!(insert(&mut state, "valid", None).is_err());
    let doc = state.active_doc_mut().unwrap();
    doc.cursors.truncate(1);
    let before = doc.cursors.clone();
    for bad in [
        "",
        "$CLIPBOARD",
        "${TM_FILENAME}",
        "${command:bad}",
        "${1:$CLIPBOARD}",
        "${1:${2:bad}}",
        "${1|a,b|}",
        "${1/x/y/g}",
        "${1:bad",
        "$0$0",
        "$1000",
        "$01",
        "$1${1:late}",
        "a\0b",
        &"x".repeat(8193),
        &"$1".repeat(65),
        &format!("${{1:{}}}{}", "a".repeat(4096), "$1".repeat(16)),
    ] {
        assert!(insert(&mut state, bad, None).is_err());
    }
    assert!(insert(&mut state, "text", Some((0, 4))).is_err()); // split CRLF
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.cursors, before);
    assert_eq!(doc.buffer.text(), INPUT);
    assert!(!doc.has_journal() && !doc.is_dirty());
    assert_eq!(doc.history.undo_len(), 0);
    doc.buffer = TextBuffer::from_text(&"x".repeat(MAX_EDITOR_BYTES));
    doc.cursors = vec![Cursor::collapsed(0)];
    assert!(insert(&mut state, "x", None).is_err());
    assert!(state.snippet_session.is_none());
    insert(&mut state, "y", Some((0, 1)))?;
    assert_eq!(state.active_doc().unwrap().buffer.len_bytes(), MAX_EDITOR_BYTES);
    assert!(state.active_doc_mut().unwrap().undo());
    Ok(())
}

#[test]
fn host_snippets_bound_rendered_mirrors_and_reject_joined_line_breaks() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut state = isolated(tmp.path())?;
    state.new_untitled_tab();
    let doc = state.active_doc_mut().unwrap();
    doc.buffer = TextBuffer::from_text("x\ry");
    doc.cursors = vec![Cursor::collapsed(2)];
    assert!(insert(&mut state, "$1\nok", None).is_err());
    let body = format!("${{1:{}}}{}", "a".repeat(4096), "$1".repeat(15));
    insert(&mut state, &body, None)?;
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.len_bytes(), 65536 + 3);
    assert_eq!(doc.history.undo_len(), 1);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "x\ry");
    Ok(())
}

#[test]
fn host_snippets_live_node_linked_fields_crlf_tab_and_undo() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut state = example(tmp.path())?;
    state.active_doc_mut().unwrap().cursors.truncate(1);
    activate(&mut state, &ctx, tmp.path())?;
    host::registered(&mut state, "selection.snippet")?;
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "Inserted");
    let doc = state.active_doc().unwrap();
    let expanded = "🚀<tag>\r\n🌙\r\n</tag>\r\nx日y\n🦀Z\r\n";
    assert_eq!(doc.buffer.text(), expanded);
    assert_eq!(doc.cursors, [Cursor::selection(2, 5)]);
    assert_eq!(doc.history.undo_len(), 1);
    assert!(state.handle_snippet_tab(0, false));
    assert_eq!(state.active_doc().unwrap().cursors, [Cursor::selection(8, 9)]);
    assert!(state.handle_snippet_tab(0, true));
    let doc = state.active_doc_mut().unwrap();
    let before = doc.cursors.clone();
    doc.insert_text("b");
    state.update_snippet_session_after_edit(0, &before);
    assert!(state.active_doc().unwrap().buffer.text().starts_with("🚀<b>\r\n🌙\r\n</b>"));
    assert!(state.handle_snippet_tab(0, false));
    assert!(state.handle_snippet_tab(0, false));
    assert!(state.snippet_session.is_none());
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.cursors, [Cursor::collapsed(13)]);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), expanded);
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), INPUT);
    assert_eq!(doc.cursors, [Cursor::selection(3, 1)]);
    assert!(!doc.is_dirty());
    Ok(())
}

#[test]
fn host_snippets_live_node_exact_locations_and_rejections() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let ctx = egui::Context::default();
    let mut state = example(tmp.path())?;
    state.active_doc_mut().unwrap().cursors.truncate(1);
    activate(&mut state, &ctx, tmp.path())?;
    for (command, expected) in [
        ("selection.snippetRange", "🚀$CLIPBOARD } \\\r\nx日y\n🦀Z\r\n"),
        ("selection.snippetPosition", "🚀aß\r\nx日y\n🦀()Z\r\n"),
    ] {
        host::registered(&mut state, command)?;
        wait(&mut state, &ctx);
        assert_eq!(state.status_toast.as_ref().unwrap().message, "Inserted");
        let doc = state.active_doc_mut().unwrap();
        assert_eq!(doc.buffer.text(), expected);
        if command == "selection.snippetPosition" {
            assert_eq!(doc.cursors, [Cursor::collapsed(11)]);
        }
        assert!(doc.undo());
    }
    for command in ["selection.snippetReject", "selection.snippet"] {
        state.status_toast = None;
        host::registered(&mut state, command)?;
        if command == "selection.snippet" {
            state.active_doc_mut().unwrap().cursors = vec![Cursor::collapsed(0)];
        }
        wait(&mut state, &ctx);
        assert_eq!(state.status_toast.as_ref().unwrap().message, "Not inserted");
        assert_eq!(state.active_doc().unwrap().buffer.text(), INPUT);
        assert!(state.snippet_session.is_none());
    }
    host::registered(&mut state, "selection.snippetAfterShow")?;
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "Inserted");
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "🚀aß\r\nx日y\n🪐-🪐Z\r\n");
    assert_eq!(doc.cursors, [Cursor::selection(9, 10)]);
    assert!(doc.undo());
    assert_eq!(doc.cursors, [Cursor::selection(9, 10)]);
    assert_eq!(doc.buffer.text(), INPUT);
    Ok(())
}
