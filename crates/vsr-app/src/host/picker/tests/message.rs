use super::*;
use serde_json::json;

#[test]
fn message_actions_reject_invalid_frames_and_ambiguous_labels() {
    let request = json!({"id":4, "severity":"warning", "message":"🚀".repeat(1024),
        "buttons":["a".repeat(128), "B", "C", "D", "E", "F", "G", "H"]});
    let valid = |value| {
        serde_json::from_value::<Request>(value).is_ok_and(|request| request.validate().is_ok())
    };
    assert!(valid(request.clone()));
    for (field, bad) in [
        ("id", json!(5)),
        ("severity", json!("system")),
        ("message", json!(" ")),
        ("message", json!("a".repeat(4097))),
        ("buttons", json!([])),
        ("buttons", json!(["1", "2", "3", "4", "5", "6", "7", "8", "9"])),
        ("buttons", json!(["Apply", " Apply "])),
        ("buttons", json!(["a".repeat(129)])),
        ("buttons", json!([""])),
        ("buttons", json!(["Hide\u{200d}"])),
        ("buttons", json!(["Line\nBreak"])),
        ("buttons", json!(["Right\u{202e}Left"])),
        ("buttons", json!([{"title":"No objects over the wire"}])),
        ("items", json!([])),
        ("value", json!("Not an input")),
        ("command", json!("fixture.pick")),
    ] {
        let mut changed = request.clone();
        changed[field] = bad;
        assert!(!valid(changed), "{field}");
    }
}

fn dialog(request: serde_json::Value) -> Dialog {
    let request: Request = serde_json::from_value(request).unwrap();
    request.validate().unwrap();
    Dialog {
        seq: 1,
        id: Id::new("message-actions"),
        opened: None,
        request,
        source: "Fixture · cmd".into(),
        path: "Trusted folder".into(),
        query: String::new(),
        selected: 0,
        first: true,
        restore_filter: false,
        input_rejected: false,
    }
}

#[test]
fn message_actions_keep_dismissal_visible_with_a_long_prompt_on_a_small_screen() {
    let ctx = Context::default();
    let mut dialog = dialog(json!({
        "id":1, "severity":"error", "message":"A long message. ".repeat(250),
        "buttons":["A", "B", "C", "D", "E", "F", "G", "H"]
    }));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(176., 364.));
    let mut draw = || {
        ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            assert!(dialog.draw(ctx).is_none());
        })
    };
    draw();
    draw();
    let output = draw();
    for label in ["Error", "Fixture · cmd", "1  A", "Dismiss", "Stop"] {
        assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
            if t.galley.text() == label && screen.intersect(s.clip_rect).contains(t.visual_bounding_rect().center())
        )), "clipped {label}");
    }
}

#[test]
fn message_actions_present_inert_text_and_preserve_pointer_indices() {
    let ctx = Context::default();
    let mut dialog = dialog(json!({
        "id":1, "severity":"warning", "message":"Review\u{202e}\ncommand:test",
        "buttons":["Retry", "Skip"]
    }));
    let mut draw = |events| {
        let mut action = None;
        let output = frame(&ctx, events, |ctx| {
            if action.is_none() {
                action = dialog.draw(ctx);
            }
        });
        (output, action)
    };
    let mut enter = tap(Key::Enter);
    let release = enter.pop().unwrap();
    assert!(draw(enter.clone()).1.is_none());
    draw(vec![]);
    let (rendered, _) = draw(vec![]);
    let center = |label| {
        rendered
            .shapes
            .iter()
            .find_map(|s| {
                let egui::Shape::Text(t) = &s.shape else { return None };
                let center = t.visual_bounding_rect().center();
                (s.clip_rect.contains(center) && t.galley.text() == label).then_some(center)
            })
            .unwrap_or_else(|| panic!("missing {label}"))
    };
    for label in [
        "Extension Warning",
        "Fixture · cmd",
        "Trusted folder",
        r"Review\u{202e}\u{a}command:test",
        "1  Retry",
        "Dismiss",
        "Stop Extension",
    ] {
        center(label);
    }
    let pos = center("2  Skip");
    // The key which opened the dialog is still down. egui marks this as a repeat.
    assert!(draw(enter).1.is_none());
    draw(vec![release]);
    draw(tap(Key::ArrowDown));
    assert!(matches!(draw(tap(Key::Enter)).1, Some(Action::Choose(1))));
    draw(tap(Key::ArrowUp));
    assert!(matches!(draw(tap(Key::Enter)).1, Some(Action::Choose(0))));
    let press = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    assert!(draw(vec![Event::PointerMoved(pos), press(true)]).1.is_none());
    assert!(matches!(draw(vec![press(false)]).1, Some(Action::Choose(1))));
}

#[test]
fn message_actions_live_node_returns_original_choices_and_cancels_the_edit() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut state = start(&dir, &ctx)?;
    let key = |state: &mut VsrAppState, k| {
        frame(&ctx, tap(k), |ctx| crate::ui::overlays::show(state, ctx));
    };
    host::execute(&mut state, "fixture.message");
    for severity in ["Warning", "Error", "Information", "Quick Pick"] {
        wait_dialog(&mut state, &ctx);
        let dialog = state.host.picker.as_ref().unwrap().dialog.as_ref().unwrap();
        assert!(dialog.source.contains("Picker fixture"));
        match &dialog.request {
            Request::Message(message) => assert_eq!(message.title(), severity),
            Request::Pick(_) => assert_eq!(severity, "Quick Pick"),
            _ => panic!("unexpected dialog"),
        }
        if severity == "Warning" {
            key(&mut state, Key::ArrowDown);
        }
        key(&mut state, Key::Enter);
        assert_eq!(state.overlay, Overlay::None);
    }
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "private draft");
    assert!(state.active_doc_mut().unwrap().undo());
    host::execute(&mut state, "fixture.message");
    wait_dialog(&mut state, &ctx);
    key(&mut state, Key::Escape);
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "message cancelled");
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    host::execute(&mut state, "fixture.changed");
    wait_dialog(&mut state, &ctx);
    key(&mut state, Key::Enter);
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "changed action rejected");
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    Ok(())
}

#[test]
fn message_actions_live_node_drops_stale_answers_and_edits() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut state = start(&dir, &ctx)?;
    host::execute(&mut state, "fixture.message");
    wait_dialog(&mut state, &ctx);
    state.active_doc_mut().unwrap().select_all();
    frame(&ctx, tap(Key::Enter), |ctx| crate::ui::overlays::show(&mut state, ctx));
    assert!(state.host.process.is_none() && !waiting(&state));
    assert!(answer(&mut state, Action::Choose(1)).is_err());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    Ok(())
}
