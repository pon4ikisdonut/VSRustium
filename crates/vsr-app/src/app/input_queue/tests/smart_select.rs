use super::{dispatch_frame, editing_app, key_event, run_batch, shifted_command};
use crate::app::VsrApp;
use crate::state::Overlay;
use egui::{Context, Event, Key, Modifiers};
use vsr_core::{command::selection_keys, LanguageId};
use vsr_editor::{Cursor, EditorDocument};

fn editor(root: &std::path::Path, text: &str) -> anyhow::Result<(VsrApp, Context)> {
    let (mut app, ctx) = editing_app(root)?;
    app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::PlainText, text);
    Ok((app, ctx))
}

fn modifiers() -> Modifiers {
    let mac = cfg!(target_os = "macos");
    Modifiers { ctrl: mac, command: mac, mac_cmd: mac, shift: true, alt: !mac }
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers: modifiers(),
    }
}

fn step(app: &mut VsrApp, ctx: &Context, expand: bool) {
    let arrow = if expand { Key::ArrowRight } else { Key::ArrowLeft };
    run_batch(app, ctx, vec![key(arrow), key_event(arrow, false)]);
}

#[test]
fn nested_reverse_selection_round_trips_unicode_crlf_paragraph_and_file() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let text = "🍎\r\n  f([  мир, x  ]);\r\nlast\r\n\r\nend";
    let (mut app, ctx) = editor(tmp.path(), text)?;
    let doc = app.state.active_doc_mut().unwrap();
    let initial = Cursor { anchor: 12, head: 11, preferred_col: Some(19) };
    doc.cursors[0] = initial;
    let version = doc.version;
    let stages = [
        "мир",
        "мир, x",
        "  мир, x  ",
        "[  мир, x  ]",
        "([  мир, x  ])",
        "f([  мир, x  ]);",
        "  f([  мир, x  ]);",
        "🍎\r\n  f([  мир, x  ]);\r\nlast",
        text,
    ];
    for selected in stages {
        step(&mut app, &ctx, true);
        let doc = app.state.active_doc().unwrap();
        let cursor = doc.primary_cursor();
        assert_eq!(cursor.selected_text(&doc.buffer), selected);
        assert!(cursor.is_reversed());
    }
    // At EOF repeated expansion should not consume a shrink step.
    step(&mut app, &ctx, true);
    for selected in stages.into_iter().rev().skip(1) {
        step(&mut app, &ctx, false);
        let doc = app.state.active_doc().unwrap();
        assert_eq!(doc.primary_cursor().selected_text(&doc.buffer), selected);
    }
    step(&mut app, &ctx, false);
    step(&mut app, &ctx, false);
    let doc = app.state.active_doc().unwrap();
    assert_eq!(doc.primary_cursor(), initial);
    assert_eq!(doc.buffer.text(), text);
    assert_eq!(doc.version, version);
    assert!(!doc.history.can_undo() && !doc.is_dirty());
    Ok(())
}

#[test]
fn merging_selections_restores_each_caret_and_replaces_text_only_once() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let text = "(one + two)\r\n";
    let (mut app, ctx) = editor(tmp.path(), text)?;
    let original = [Cursor::collapsed(2), Cursor::selection(9, 8)];
    app.state.active_doc_mut().unwrap().cursors = original.to_vec();
    let words = [Cursor::selection(1, 4), Cursor::selection(10, 7)];
    step(&mut app, &ctx, true);
    assert_eq!(app.state.active_doc().unwrap().cursors, words);
    step(&mut app, &ctx, true);
    let merged = app.state.active_doc().unwrap().cursors.clone();
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].range(), (1, 10));
    step(&mut app, &ctx, false);
    assert_eq!(app.state.active_doc().unwrap().cursors, words);
    step(&mut app, &ctx, false);
    assert_eq!(app.state.active_doc().unwrap().cursors, original);
    step(&mut app, &ctx, true);
    run_batch(
        &mut app,
        &ctx,
        vec![key(Key::ArrowRight), key_event(Key::ArrowRight, false), Event::Text("🌐".into())],
    );
    let doc = app.state.active_doc_mut().unwrap();
    assert_eq!(doc.buffer.text(), "(🌐)\r\n");
    assert!(doc.undo());
    assert_eq!(doc.buffer.text(), text);
    assert_eq!(doc.cursors, merged);
    step(&mut app, &ctx, false);
    assert_eq!(app.state.active_doc().unwrap().cursors, merged);
    Ok(())
}

#[test]
fn palette_uses_current_syntax_and_shrink_discards_manual_cursor_changes() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let text = "fn f() {\r\n    let n = 2 * значение + 3;\r\n}";
    let (mut app, ctx) = editor(tmp.path(), text)?;
    let doc = app.state.active_doc_mut().unwrap();
    doc.language = LanguageId::Rust;
    let at = text.split_once("значение").unwrap().0.chars().count();
    doc.cursors[0] = Cursor::collapsed(at + 1);
    step(&mut app, &ctx, true);
    let palette = |app: &mut VsrApp, name: &str| {
        let open = Event::Key {
            key: Key::P,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: shifted_command(),
        };
        run_batch(
            app,
            &ctx,
            vec![
                open,
                key_event(Key::P, false),
                Event::Text(name.into()),
                key_event(Key::Enter, true),
                key_event(Key::Enter, false),
            ],
        );
        assert_eq!(app.state.overlay, Overlay::None);
    };
    palette(&mut app, "Expand Selection");
    let doc = app.state.active_doc().unwrap();
    assert_eq!(doc.primary_cursor().selected_text(&doc.buffer), "2 * значение");
    palette(&mut app, "Shrink Selection");
    let doc = app.state.active_doc().unwrap();
    assert_eq!(doc.primary_cursor().selected_text(&doc.buffer), "значение");
    let selected = doc.primary_cursor();
    run_batch(
        &mut app,
        &ctx,
        vec![key_event(Key::ArrowLeft, true), key_event(Key::ArrowLeft, false)],
    );
    assert_ne!(app.state.active_doc().unwrap().primary_cursor(), selected);
    app.state.active_doc_mut().unwrap().cursors[0] = selected;
    step(&mut app, &ctx, false);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), selected);
    Ok(())
}

#[test]
fn blank_lines_and_tab_changes_never_split_crlf_or_restore_another_selection() -> anyhow::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path(), "a\r\n\r\nb")?;
    app.state.active_doc_mut().unwrap().cursors[0] = Cursor::collapsed(3);
    step(&mut app, &ctx, true);
    let line = Cursor::selection(3, 5);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), line);
    step(&mut app, &ctx, false);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::collapsed(3));
    step(&mut app, &ctx, true);
    let other = app.state.new_untitled_tab();
    let doc = app.state.active_doc_mut().unwrap();
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::PlainText, "other");
    doc.cursors[0] = line;
    step(&mut app, &ctx, false);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), line);
    app.state.close_tab(other);
    step(&mut app, &ctx, false);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), line);
    Ok(())
}

#[test]
fn depth_and_caret_limits_keep_the_previous_set_reversible() -> anyhow::Result<()> {
    use crate::actions::execute_command;
    let tmp = tempfile::tempdir()?;
    let text = format!("{}abc{}", "(".repeat(280), ")".repeat(280));
    let (mut app, ctx) = editor(tmp.path(), &text)?;
    let doc = app.state.active_doc_mut().unwrap();
    let cursors = (0..513).map(Cursor::collapsed).collect::<Vec<_>>();
    doc.cursors.clone_from(&cursors);
    execute_command(&mut app.state, &ctx, "editor.action.smartSelect.expand");
    assert_eq!(app.state.active_doc().unwrap().cursors, cursors);
    app.state.active_doc_mut().unwrap().cursors = vec![Cursor::collapsed(281)];
    for _ in 0..130 {
        execute_command(&mut app.state, &ctx, "editor.action.smartSelect.expand");
    }
    assert_eq!(app.state.active_doc().unwrap().primary_cursor().len_chars(), 3 + 127 * 2);
    for _ in 0..128 {
        execute_command(&mut app.state, &ctx, "editor.action.smartSelect.shrink");
    }
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::collapsed(281));
    Ok(())
}

#[test]
fn shortcuts_respect_user_rules_terminal_find_modal_and_text_focus() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editor(tmp.path(), "abc def")?;
    let untouched = |app: &mut VsrApp| {
        for arrow in [Key::ArrowRight, Key::ArrowLeft] {
            let left = dispatch_frame(app, &ctx, modifiers(), vec![key(arrow)]);
            assert!(
                matches!(left.as_slice(), [Event::Key { pressed: true, .. }]),
                "{arrow:?} lost in terminal={}, find={}, overlay={:?}: {left:?}",
                app.state.terminal_focused,
                app.state.find_bar.open,
                app.state.overlay
            );
        }
    };
    app.state.terminal_focused = true;
    untouched(&mut app);
    app.state.terminal_focused = false;
    app.state.find_bar.open = true;
    untouched(&mut app);
    app.state.find_bar.open = false;
    app.state.overlay = Overlay::CommandPalette;
    untouched(&mut app);
    app.state.overlay = Overlay::None;
    app.state.keybindings.extend_from_jsonc(&format!(
        r#"[{{"key":"{}","command":"-editor.action.smartSelect.expand"}}]"#,
        selection_keys::EXPAND,
    ))?;
    step(&mut app, &ctx, true);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::collapsed(0));
    app.state.keybindings.extend_from_jsonc(&format!(
        r#"[{{"key":"{}","command":"editor.action.selectAll","when":"editorTextFocus"}}]"#,
        selection_keys::EXPAND,
    ))?;
    step(&mut app, &ctx, true);
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::selection(0, 7));
    // Draw the field on every frame. egui discards the focus of a widget
    // that has vanished before the next key press.
    for arrow in [Key::ArrowRight, Key::ArrowLeft] {
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.text_edit_singleline(&mut String::new()).request_focus();
            });
        });
        assert!(crate::app::editing_text_field(&ctx));
        let left = dispatch_frame(&mut app, &ctx, modifiers(), vec![key(arrow)]);
        assert!(matches!(left.as_slice(), [Event::Key { pressed: true, .. }]));
    }
    assert_eq!(app.state.active_doc().unwrap().primary_cursor(), Cursor::selection(0, 7));
    Ok(())
}
