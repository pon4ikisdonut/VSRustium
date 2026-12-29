use super::*;
use crate::state::markers::details;
use egui::Modifiers;
use vsr_core::{Diagnostic, DiagnosticSeverity, Position, Range};

fn f8(alt: bool, shift: bool) -> Vec<Event> {
    [true, false]
        .into_iter()
        .map(|pressed| Event::Key {
            key: Key::F8,
            physical_key: Some(Key::F8),
            pressed,
            repeat: false,
            modifiers: Modifiers { alt, shift, ..Modifiers::NONE },
        })
        .collect()
}

#[test]
fn marker_navigation_shortcuts_wrap_and_dismiss_without_undoing_text() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(temp.path())?;
    let issue = |line| {
        Diagnostic::new(
            Range::new(Position::new(line, 0), Position::new(line, 1)),
            DiagnosticSeverity::Error,
            "missing item",
        )
    };
    let a = app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().insert_text("first\nsecond\n");
    app.state.active_doc_mut().unwrap().set_diagnostics(vec![issue(1), issue(0)]);
    let b = app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().insert_text("other");
    app.state.active_doc_mut().unwrap().set_diagnostics(vec![issue(0)]);
    app.state.select_tab(a);
    run_batch(&mut app, &ctx, f8(true, false));
    assert_eq!(details(&app.state).unwrap().2, 2);
    assert_eq!(app.state.active_doc().unwrap().cursor_position(), Position::zero());
    run_batch(&mut app, &ctx, f8(true, true));
    assert_eq!(app.state.active_doc().unwrap().cursor_position(), Position::new(1, 0));
    run_batch(&mut app, &ctx, f8(false, false));
    assert_eq!(details(&app.state).unwrap().2, 3);
    // Changing scope resumes after the visible item, including at the end of a file.
    assert_eq!(app.state.active_tab, Some(b));
    assert_eq!(details(&app.state).unwrap().1, 3);
    run_batch(&mut app, &ctx, f8(false, false));
    assert_eq!(app.state.active_tab, Some(a));
    assert_eq!(details(&app.state).unwrap().1, 1);
    assert_eq!(app.state.active_doc().unwrap().cursor_position(), Position::zero());
    run_batch(&mut app, &ctx, f8(false, true));
    assert_eq!(app.state.active_tab, Some(b));
    run_batch(&mut app, &ctx, f8(false, true));
    assert_eq!(app.state.active_tab, Some(a));
    run_batch(&mut app, &ctx, vec![key_event(Key::Escape, true), key_event(Key::Escape, false)]);
    assert!(details(&app.state).is_none());
    assert_eq!(app.state.active_doc().unwrap().cursor_position(), Position::new(1, 0));
    assert!(app.state.active_doc_mut().unwrap().undo());
    assert_eq!(app.state.active_doc().unwrap().buffer.text(), "");
    Ok(())
}

#[test]
fn marker_navigation_shortcuts_yield_to_other_input_and_user_overrides() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx) = editing_app(tmp.path())?;
    app.state.new_untitled_tab();
    app.state.active_doc_mut().unwrap().set_diagnostics(vec![Diagnostic::new(
        Range::default(),
        DiagnosticSeverity::Information,
        "message",
    )]);
    for mode in 0..3 {
        app.state.find_bar.open = mode == 0;
        app.state.terminal_focused = mode == 1;
        app.state.overlay = if mode == 2 { Overlay::CommandPalette } else { Overlay::None };
        let remaining =
            dispatch_frame(&mut app, &ctx, Modifiers::NONE, vec![key_event(Key::F8, true)]);
        assert!(matches!(remaining.as_slice(), [Event::Key { key: Key::F8, pressed: true, .. }]));
        assert!(details(&app.state).is_none());
    }
    app.state.overlay = Overlay::None;
    app.state.keybindings.extend_from_jsonc(
        r#"[{"key":"f8","command":"workbench.action.toggleSidebarVisibility"}]"#,
    )?;
    let old = app.state.sidebar_visible;
    run_batch(&mut app, &ctx, f8(false, false));
    assert_ne!(old, app.state.sidebar_visible);
    assert!(details(&app.state).is_none());
    Ok(())
}
