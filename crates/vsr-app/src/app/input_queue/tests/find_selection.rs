use super::{editing_app, key_event, run_batch, shortcut};
use crate::actions::execute_command;
use egui::{Event, Key, Modifiers};
use vsr_core::LanguageId;
use vsr_editor::{Cursor, EditorDocument};

const TEXT: &str = "x x🌟x\r\nx x";

#[test]
fn find_selection_tab_visits_replace_before_buttons_and_shift_tab_returns() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(temp.path())?;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::Rust, TEXT);
    run_batch(&mut app, &ctx, vec![shortcut(Key::H), key_event(Key::H, false)]);
    run_batch(&mut app, &ctx, vec![Event::Text("x".into())]);
    let query = ctx.memory(|m| m.focused()).expect("query");
    let tab = || vec![key_event(Key::Tab, true), key_event(Key::Tab, false)];
    run_batch(&mut app, &ctx, tab());
    run_batch(&mut app, &ctx, vec![Event::Text("new".into())]);
    let replacement = ctx.memory(|m| m.focused()).expect("replacement");
    assert_ne!(replacement, query);
    assert_eq!(app.state.find_bar.query, "x");
    assert_eq!(app.state.find_bar.replace_text, "new");
    let mut back = tab();
    for event in &mut back {
        if let Event::Key { modifiers, .. } = event {
            *modifiers = Modifiers::SHIFT;
        }
    }
    run_batch(&mut app, &ctx, back);
    run_batch(&mut app, &ctx, vec![Event::Text(" 🌟".into())]);
    assert_eq!(ctx.memory(|m| m.focused()), Some(query));
    assert_eq!(app.state.find_bar.query, "x 🌟");
    assert_eq!(app.state.find_bar.replace_text, "new");
    run_batch(&mut app, &ctx, tab());
    assert_eq!(ctx.memory(|m| m.focused()), Some(replacement));
    run_batch(&mut app, &ctx, tab());
    assert!(!matches!(ctx.memory(|m| m.focused()), Some(id) if id == query || id == replacement));
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), TEXT);
    Ok(())
}

fn toggle() -> Vec<Event> {
    let mut event = key_event(Key::L, true);
    if let Event::Key { modifiers, .. } = &mut event {
        *modifiers = Modifiers::ALT;
        if cfg!(target_os = "macos") {
            modifiers.command = true;
            modifiers.mac_cmd = true;
        }
    }
    let mut events = vec![event];
    if !cfg!(target_os = "macos") {
        events.push(Event::Text("l".into()));
    }
    events.push(key_event(Key::L, false));
    events
}

#[test]
fn find_selection_survives_navigation_and_scales_with_its_own_replacements() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(temp.path())?;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::Rust, TEXT);
    doc.cursors = vec![Cursor::selection(8, 2)];
    app.state.find_bar.query = "x".into();
    run_batch(&mut app, &ctx, vec![shortcut(Key::F), key_event(Key::F, false)]);
    assert_eq!(app.state.find_bar.total_matches, 5);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor().range(), (2, 3));
    run_batch(&mut app, &ctx, toggle());
    assert_eq!(app.state.find_bar.query, "x");
    assert_eq!(app.state.find_bar.total_matches, 3);
    let mut previous = key_event(Key::Enter, true);
    if let Event::Key { modifiers, .. } = &mut previous {
        *modifiers = Modifiers::SHIFT;
    }
    run_batch(&mut app, &ctx, vec![previous, key_event(Key::Enter, false)]);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor().range(), (7, 8));
    run_batch(&mut app, &ctx, vec![key_event(Key::Enter, true), key_event(Key::Enter, false)]);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor().range(), (2, 3));
    run_batch(&mut app, &ctx, vec![shortcut(Key::H), key_event(Key::H, false)]);
    run_batch(
        &mut app,
        &ctx,
        vec![Event::Text("芽芽".into()), key_event(Key::Enter, true), key_event(Key::Enter, false)],
    );
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "x 芽芽🌟x\r\nx x");
    assert_eq!(app.state.find_bar.total_matches, 2);
    run_batch(&mut app, &ctx, vec![shortcut(Key::Enter), key_event(Key::Enter, false)]);
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "x 芽芽🌟芽芽\r\n芽芽 x");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), "x 芽芽🌟x\r\nx x");
    // Undo is not a Find edit. Neither stale scope nor full file may be used.
    run_batch(&mut app, &ctx, vec![shortcut(Key::Enter), key_event(Key::Enter, false)]);
    assert_eq!(app.state.find_bar.total_matches, 0);
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "x 芽芽🌟x\r\nx x");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), TEXT);
    assert!(!doc.history.can_undo());
    run_batch(&mut app, &ctx, vec![key_event(Key::Escape, true), key_event(Key::Escape, false)]);
    assert!(!app.state.find_bar.open);
    run_batch(&mut app, &ctx, vec![shortcut(Key::F), key_event(Key::F, false)]);
    assert_eq!(app.state.find_bar.total_matches, 5);
    Ok(())
}

#[test]
fn find_selection_requires_one_original_range_and_never_targets_another_tab() -> anyhow::Result<()>
{
    let temp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(temp.path())?;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::Rust, TEXT);
    doc.cursors = vec![Cursor::selection(2, 3), Cursor::selection(7, 8)];
    run_batch(&mut app, &ctx, toggle());
    assert!(!app.state.find_bar.open);
    assert_eq!(app.state.active_doc().unwrap().cursors.len(), 2);
    app.state.active_doc_mut().unwrap().cursors = vec![Cursor::selection(2, 8)];
    app.state.find_bar.query = "x".into();
    run_batch(&mut app, &ctx, toggle());
    assert!(app.state.find_bar.open);
    assert_eq!(app.state.find_bar.total_matches, 3);
    execute_command(&mut app.state, &ctx, "editor.action.startFindReplaceAction");
    app.state.find_bar.replace_text = "wrong".into();
    app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().insert_text(TEXT);
    run_batch(&mut app, &ctx, vec![shortcut(Key::Enter), key_event(Key::Enter, false)]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), TEXT);
    assert_eq!(app.state.find_bar.total_matches, 0);
    Ok(())
}
