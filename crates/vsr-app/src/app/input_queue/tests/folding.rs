use super::{dispatch_frame, editing_app, key_event, run_batch, shifted_command, shortcut};
use crate::app::VsrApp;
use crate::state::{Overlay, PanelTab};
use egui::{Context, Event, Key};
use vsr_core::{LanguageId, Position};
use vsr_editor::EditorDocument;

const TEXT: &str =
    "fn a() {\r\n  if x {\r\n    🦀();\r\n  }\r\n  y();\r\n}\r\nfn b() {\r\n  z();\r\n}";

fn editor(path: &std::path::Path) -> anyhow::Result<(VsrApp, Context)> {
    let (mut app, ctx) = editing_app(path)?;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::Rust, TEXT);
    doc.set_cursor_position(Position::new(2, 5));
    Ok((app, ctx))
}

fn key(key: Key, physical_key: Option<Key>) -> Event {
    Event::Key { key, physical_key, pressed: true, repeat: false, modifiers: shifted_command() }
}

fn folded(app: &VsrApp) -> Vec<usize> {
    app.state.active_doc().unwrap().folded_lines.iter().copied().collect()
}

fn palette(app: &mut VsrApp, ctx: &Context, name: &str) {
    run_batch(
        app,
        ctx,
        vec![
            key_event(Key::F1, true),
            Event::Text(name.into()),
            key_event(Key::Enter, true),
            key_event(Key::Enter, false),
        ],
    );
    assert_eq!(app.state.overlay, Overlay::None);
}

#[test]
fn command_palette_fold_executes_the_exact_action_in_a_batched_f1_frame() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path())?;
    app.state.active_doc_mut().unwrap().set_cursor_position(Position::zero());
    let before = app.state.active_doc().unwrap().buffer.text();
    palette(&mut app, &ctx, "fold");
    assert_eq!(folded(&app), [0]);
    palette(&mut app, &ctx, "VIEW: UNFOLD");
    assert!(folded(&app).is_empty());
    palette(&mut app, &ctx, "editor.fold");
    assert_eq!(folded(&app), [0]);
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), before);
    Ok(())
}

#[test]
fn recursive_chords_preserve_children_siblings_and_the_previous_undo() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path())?;
    let doc = app.state.active_doc_mut().unwrap();
    doc.insert_text("草");
    let draft = doc.buffer.text();
    let version = doc.version;
    doc.set_cursor_position(Position::new(4, 3));
    doc.folded_lines.insert(6);
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::OpenBracket)]);
    assert_eq!(folded(&app), [0, 1, 6]);
    assert_eq!(app.state.active_doc().unwrap().cursor_position(), Position::zero());
    run_batch(&mut app, &ctx, vec![key(Key::CloseBracket, None)]);
    assert_eq!(folded(&app), [1, 6]);
    // The parent is open. Recursive unfold must still reach the folded child.
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::CloseBracket)]);
    assert_eq!(folded(&app), [6]);
    palette(&mut app, &ctx, "Fold Recursively");
    assert_eq!(folded(&app), [0, 1, 6]);
    palette(&mut app, &ctx, "Unfold Recursively");
    assert_eq!(folded(&app), [6]);
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.version, version);
    assert_eq!(doc.buffer.text(), draft);
    assert!(doc.is_dirty() && doc.undo());
    assert_eq!(doc.buffer.text(), TEXT);
    assert_eq!(doc.cursor_position(), Position::new(2, 5));
    assert!(!doc.history.can_undo());
    Ok(())
}

#[test]
fn fold_levels_use_exact_depth_and_keep_the_current_block_open() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path())?;
    let doc = app.state.active_doc_mut().unwrap();
    let source = format!("here\r\n{}value\r\n{}", "{\r\n".repeat(7), "}\r\n".repeat(7));
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::Rust, &source);
    for (i, digit) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7]
        .into_iter()
        .enumerate()
    {
        run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(digit)]);
        assert_eq!(folded(&app), [i + 1]);
        run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::J)]);
    }
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.cursor_position(), Position::zero());
    assert_eq!(doc.buffer.text(), source);
    assert!(!doc.history.can_undo());
    doc.set_cursor_position(Position::new(2, 0));
    palette(&mut app, &ctx, "Fold Level 2");
    assert!(folded(&app).is_empty());
    palette(&mut app, &ctx, "Fold Level 3");
    assert_eq!(folded(&app), [3]);
    palette(&mut app, &ctx, "Fold Level 7");
    assert_eq!(folded(&app), [3, 7]);
    assert_eq!(app.state.active_doc().unwrap().cursor_position(), Position::new(2, 0));
    Ok(())
}

#[test]
fn recursive_and_level_chords_respect_user_bindings_and_multiple_carets() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path())?;
    let mut mac = vec![shortcut(Key::K), shortcut(Key::OpenBracket)];
    for event in &mut mac {
        if let Event::Key { modifiers, .. } = event {
            modifiers.mac_cmd = true;
            modifiers.ctrl = false;
        }
    }
    run_batch(&mut app, &ctx, mac);
    assert_eq!(folded(&app), [1]);
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::J)]);
    app.state.active_doc_mut().unwrap().set_cursor_position(Position::new(2, 5));
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"ctrl+k ctrl+[","command":"-editor.foldRecursively"},
        {"key":"ctrl+k ctrl+1","command":"editor.foldRecursively"},
        {"key":"ctrl+k ctrl+2 ctrl+g","command":"editor.unfoldRecursively","when":"editorTextFocus"}
    ]"#,
    )?;
    let hint = |id| crate::keybindings::hint(&app.state.keybindings, id, "");
    assert_eq!(hint("editor.foldLevel1"), None);
    assert_eq!(hint("editor.foldLevel2"), None);
    assert_eq!(hint("editor.foldRecursively").as_deref(), Some("Ctrl+K Ctrl+1"));
    assert_eq!(hint("editor.unfoldRecursively").as_deref(), Some("Ctrl+K Ctrl+2 Ctrl+G"));
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::OpenBracket)]);
    assert!(folded(&app).is_empty());
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::Num1)]);
    assert_eq!(folded(&app), [1]);
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::Num2), shortcut(Key::G)]);
    assert!(folded(&app).is_empty());
    assert!(!app.state.split_editor);
    assert_eq!(app.state.overlay, Overlay::None);
    let doc = app.state.active_doc_mut().unwrap();
    doc.add_cursor_char(0);
    let cursors = doc.cursors.clone();
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::Num1)]);
    assert!(folded(&app).is_empty());
    assert_eq!(app.state.active_doc().unwrap().cursors, cursors);
    Ok(())
}

#[test]
fn nested_folds_use_real_shifted_keys_and_ctrl_k_without_edits() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path())?;
    let version = app.state.active_doc().unwrap().version;
    let panel = app.state.panel_visible;
    let fold = key(Key::OpenCurlyBracket, Some(Key::OpenBracket));
    run_batch(&mut app, &ctx, vec![fold.clone()]);
    assert_eq!(folded(&app), [1]);
    assert_eq!(app.state.active_doc().unwrap().cursor_position(), Position::new(1, 0));
    run_batch(&mut app, &ctx, vec![key_event(Key::ArrowDown, true)]);
    assert_eq!(app.state.active_doc().unwrap().cursor_position().line, 2);
    assert!(folded(&app).is_empty(), "the caret cannot disappear inside the body");
    run_batch(&mut app, &ctx, vec![key(Key::OpenBracket, None)]);
    run_batch(&mut app, &ctx, vec![key(Key::CloseCurlyBracket, None)]);
    assert!(folded(&app).is_empty());
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::Num0)]);
    assert_eq!(folded(&app), [0, 1, 6]);
    assert_eq!(app.state.active_doc().unwrap().cursor_position().line, 0);
    run_batch(&mut app, &ctx, vec![key(Key::CloseBracket, None)]);
    assert_eq!(folded(&app), [1, 6]);
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::J)]);
    assert!(folded(&app).is_empty());
    assert_eq!(app.state.panel_visible, panel);
    let doc = app.state.active_doc().unwrap();
    assert_eq!(doc.version, version);
    assert_eq!(doc.buffer.text(), TEXT);
    assert!(!doc.is_dirty() && !doc.history.can_undo());
    Ok(())
}

#[test]
fn palette_preserves_selection_and_only_folds_the_active_split_editor() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path())?;
    let left = app.state.active_tab.unwrap();
    app.state.focus_group(true);
    let right = app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::Rust, TEXT);
    doc.set_selection(Position::new(2, 6), Position::new(2, 2));
    let selection = doc.primary_cursor();
    for (name, expected) in [("Fold All", vec![6]), ("Unfold All", vec![])] {
        palette(&mut app, &ctx, name);
        assert_eq!(folded(&app), expected);
        assert_eq!(app.state.active_doc().unwrap().primary_cursor(), selection);
        assert_eq!(app.state.split_tabs(), Some([left, right]));
        assert_eq!(app.state.active_tab, Some(right));
        app.state.focus_group(false);
        assert!(folded(&app).is_empty());
        app.state.focus_group(true);
    }
    Ok(())
}

#[test]
fn layout_fallback_obeys_user_rules_and_leaves_fields_terminal_and_dialogs_alone(
) -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path())?;
    let untouched = |app: &mut VsrApp| {
        let left = dispatch_frame(app, &ctx, shifted_command(), vec![key(Key::OpenBracket, None)]);
        assert!(matches!(left.as_slice(), [Event::Key { key: Key::OpenBracket, .. }]));
    };
    app.state.overlay = Overlay::QuickOpen;
    untouched(&mut app);
    app.state.overlay = Overlay::None;
    app.state.panel_visible = true;
    app.state.active_panel_tab = PanelTab::Terminal;
    app.state.terminal_focused = true;
    untouched(&mut app);
    app.state.terminal_focused = false;
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.text_edit_singleline(&mut String::new()).request_focus();
        });
    });
    untouched(&mut app);
    ctx.memory_mut(|m| m.stop_text_input());
    let physical = key(Key::Semicolon, Some(Key::OpenBracket));
    run_batch(&mut app, &ctx, vec![physical.clone()]);
    assert_eq!(folded(&app), [1]);
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"ctrl+shift+;","command":"editor.unfold"},
        {"key":"ctrl+shift+[ ctrl+j","command":"editor.foldAll"}
    ]"#,
    )?;
    run_batch(&mut app, &ctx, vec![physical]);
    assert!(folded(&app).is_empty());
    run_batch(&mut app, &ctx, vec![key(Key::OpenBracket, None), shortcut(Key::J)]);
    assert_eq!(folded(&app), [0, 1, 6]);
    app.state.keybindings.extend_from_jsonc(
        r#"[
        {"key":"ctrl+shift+]","command":"-editor.unfold"},
        {"key":"ctrl+k ctrl+j","command":"editor.unfold"}
    ]"#,
    )?;
    run_batch(&mut app, &ctx, vec![key(Key::CloseCurlyBracket, None)]);
    assert_eq!(folded(&app), [0, 1, 6]);
    run_batch(&mut app, &ctx, vec![shortcut(Key::K), shortcut(Key::J)]);
    assert_eq!(folded(&app), [1, 6]);
    Ok(())
}
