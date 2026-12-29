use super::*;
use crate::actions::execute_command;
use crate::state::Overlay;
use egui::{Context, Event, RawInput};
use std::sync::OnceLock;

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

fn select_all() -> Event {
    key(Key::Enter, Modifiers::ALT)
}

fn frame(ctx: &Context, state: &mut VsrAppState, events: Vec<Event>) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(760., 430.))),
        events,
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| super::super::show(state, ui, 0, true));
    });
}

fn editor(text: &str, query: &str, replace: bool) -> (Context, VsrAppState) {
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text(text);
    state.find_bar.query = query.into();
    let command = if replace { "editor.action.startFindReplaceAction" } else { "actions.find" };
    execute_command(&mut state, &ctx, command);
    frame(&ctx, &mut state, vec![]);
    frame(&ctx, &mut state, vec![]);
    assert!(crate::app::editing_text_field(&ctx));
    (ctx, state)
}

#[test]
fn alt_enter_in_both_fields_returns_focus_for_one_multi_cursor_edit() {
    for replace in [false, true] {
        let text = "🌲 и 🌲\r\n🌲";
        let (ctx, mut state) = editor(text, "🌲", replace);
        if replace {
            frame(&ctx, &mut state, vec![Event::Text("unused".into())]);
            assert_eq!(state.find_bar.replace_text, "unused");
        } else {
            frame(&ctx, &mut state, vec![key(Key::Enter, Modifiers::NONE)]);
            assert_eq!(state.active_doc().unwrap().primary_cursor().range(), (4, 5));
        }
        frame(&ctx, &mut state, vec![select_all()]);
        assert!(!state.find_bar.open && state.editor_focused);
        assert!(!crate::app::editing_text_field(&ctx));
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.buffer.text(), text);
        let selections =
            [Cursor::selection(0, 1), Cursor::selection(4, 5), Cursor::selection(7, 8)];
        assert_eq!(doc.cursors, selections);
        frame(&ctx, &mut state, vec![Event::Text("Z".into())]);
        let doc = state.active_doc_mut().unwrap();
        assert_eq!(doc.buffer.text(), "Z и Z\r\nZ");
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), text);
        assert_eq!(doc.cursors, selections);
    }
}

#[test]
fn alt_enter_uses_current_regex_including_empty_matches_and_ignores_modals() {
    let (ctx, mut state) = editor("a\r\nb", "^", false);
    assert_eq!(state.find_bar.total_matches, 0);
    state.overlay = Overlay::CommandPalette;
    frame(&ctx, &mut state, vec![key(Key::R, Modifiers::ALT), select_all()]);
    assert!(state.find_bar.open && !state.find_bar.use_regex);
    state.overlay = Overlay::None;
    execute_command(&mut state, &ctx, "actions.find");
    frame(&ctx, &mut state, vec![]);
    frame(&ctx, &mut state, vec![key(Key::R, Modifiers::ALT), select_all()]);
    assert!(state.find_bar.use_regex && !state.find_bar.open);
    assert_eq!(state.active_doc().unwrap().cursors, [Cursor::collapsed(0), Cursor::collapsed(3)]);
    frame(&ctx, &mut state, vec![Event::Text(">".into())]);
    assert_eq!(state.active_doc().unwrap().buffer.text(), ">a\r\n>b");
}

#[test]
fn alt_enter_rejects_the_whole_set_before_navigation_and_keeps_find_editable() {
    for (text, query, count) in [("x ".repeat(513), "x", 513), ("x\r\ny".into(), r"\r", 1)] {
        let (ctx, mut state) = editor(&text, "", false);
        let before = Cursor::selection(1, 0);
        state.active_doc_mut().unwrap().cursors = vec![before];
        state.find_bar.query = query.into();
        state.find_bar.use_regex = true;
        frame(&ctx, &mut state, vec![select_all()]);
        frame(&ctx, &mut state, vec![]);
        assert_eq!(state.find_bar.total_matches, count);
        assert!(state.find_bar.open && crate::app::editing_text_field(&ctx));
        assert_eq!(state.status_toast.as_ref().unwrap().level, NotificationLevel::Warning);
        assert_eq!(state.active_doc().unwrap().cursors, [before]);
        assert_eq!(state.active_doc().unwrap().buffer.text(), text);
    }
    let (ctx, mut state) = editor(&"x ".repeat(512), "x", false);
    frame(&ctx, &mut state, vec![select_all()]);
    assert!(!state.find_bar.open);
    assert_eq!(state.active_doc().unwrap().cursors.len(), 512);
}

#[test]
fn find_selection_checkbox_scopes_alt_enter_in_a_short_narrow_editor() {
    let (ctx, mut state) = editor("x x x x", "", true);
    state.active_doc_mut().unwrap().cursors = vec![Cursor::selection(5, 2)];
    state.find_bar.query = "x".into();
    let paint = |state: &mut VsrAppState, events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(252., 220.))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| super::super::show(state, ui, 0, true));
        })
    };
    paint(&mut state, vec![]);
    let output = paint(&mut state, vec![]);
    assert_eq!(state.find_bar.total_matches, 4);
    let at = output
        .shapes
        .iter()
        .find_map(|s| {
            let egui::Shape::Text(t) = &s.shape else { return None };
            let center = t.visual_bounding_rect().center();
            (t.galley.text() == "Selection" && s.clip_rect.contains(center)).then_some(center)
        })
        .expect("visible scope switch");
    paint(&mut state, vec![Event::PointerMoved(at)]);
    for pressed in [true, false] {
        paint(
            &mut state,
            vec![Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
    assert!(state.find_bar.selection.active);
    assert_eq!(state.find_bar.total_matches, 2);
    paint(&mut state, vec![select_all()]);
    assert!(!state.find_bar.open);
    assert_eq!(
        state.active_doc().unwrap().cursors,
        [Cursor::selection(2, 3), Cursor::selection(4, 5)]
    );
}

#[test]
fn find_selection_empty_result_never_falls_back_to_replace_outside_the_range() {
    let (ctx, mut state) = editor("x x x", "", true);
    state.active_doc_mut().unwrap().cursors = vec![Cursor::selection(2, 3)];
    state.find_bar.query = "x".into();
    frame(&ctx, &mut state, vec![]);
    execute_command(&mut state, &ctx, "toggleFindInSelection");
    execute_command(&mut state, &ctx, "editor.action.startFindReplaceAction");
    frame(&ctx, &mut state, vec![]);
    assert_eq!(state.find_bar.total_matches, 1);
    for _ in 0..2 {
        frame(&ctx, &mut state, vec![key(Key::Enter, Modifiers::COMMAND)]);
        frame(&ctx, &mut state, vec![]);
        assert_eq!(state.find_bar.total_matches, 0);
        assert!(state.find_bar.selection.blocked());
        assert_eq!(state.active_doc().unwrap().buffer.text(), "x  x");
    }
}

#[test]
fn alt_enter_waits_only_for_the_same_uninterrupted_search() {
    for change in ["none", "tab", "query", "replace", "reopen", "modal"] {
        let (ctx, mut state) = editor("", "", false);
        state.find_bar.query = "x".into();
        let options = state.find_bar.options();
        let doc = state.active_doc_mut().unwrap();
        doc.insert_text(&format!("x x\n{}", " ".repeat(super::super::FULL_SYNTAX_LIMIT)));
        let key = scan_key(doc, &options);
        let result = FindEngine::index(&doc.buffer, &options).unwrap();
        // Hold the real cached_scan slot until the next paint without a timer.
        let pane = Id::new("deferred-find-test");
        let worker = Arc::new(OnceLock::<Results>::new());
        ctx.data_mut(|d| d.insert_temp(pane.with("search"), (key, worker.clone())));
        let paint = |state: &mut VsrAppState, events| {
            let _ = ctx.run(RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let tab = state.tabs.len() - 1;
                    let _ =
                        show_find_bar(state, ui, tab, pane, ui.available_rect_before_wrap(), true);
                });
            });
        };
        paint(&mut state, vec![select_all()]);
        assert!(state.find_bar.open && state.find_bar.total_matches == 0);
        paint(&mut state, vec![]);
        match change {
            "none" => {}
            "tab" => {
                state.new_untitled_tab();
                state.active_doc_mut().unwrap().insert_text("x x");
            }
            "query" => {
                state.find_bar.query = "X".into();
                paint(&mut state, vec![]);
                state.find_bar.query = "x".into();
            }
            "replace" => execute_command(&mut state, &ctx, "editor.action.startFindReplaceAction"),
            "reopen" => {
                state.find_bar.open = false;
                let _ = ctx.run(Default::default(), |_| {});
                execute_command(&mut state, &ctx, "actions.find");
            }
            "modal" => state.overlay = Overlay::CommandPalette,
            _ => unreachable!(),
        }
        worker.set(Arc::new(Ok(result))).unwrap();
        paint(&mut state, vec![]);
        assert_eq!(state.find_bar.open, change != "none", "{change}");
        let expected = if change == "none" { 2 } else { 1 };
        assert_eq!(state.active_doc().unwrap().cursors.len(), expected, "{change}");
    }
}
