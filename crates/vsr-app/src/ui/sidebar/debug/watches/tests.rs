use super::*;
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect};

#[test]
fn narrow_watch_panel_keeps_controls_visible_and_only_commits_on_approval() {
    let ctx = egui::Context::default();
    crate::fonts::install_fonts(&ctx, None);
    ctx.style_mut(|style| style.animation_time = 0.);
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
    state.debug.dap_state = Some(vsr_lsp::DapState::Stopped);
    state.debug.selected_frame = Some(42);
    let frame = |state: &mut VsrAppState, events| {
        let p = state.palette.clone();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 620.))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::SidePanel::left("narrow").frame(egui::Frame::NONE).exact_width(176.).show(
                ctx,
                |ui| {
                    ui.spacing_mut().item_spacing.y = 0.;
                    list(state, ui, &p);
                },
            );
        })
    };
    let click = |state: &mut VsrAppState, label: &str| {
        frame(state, vec![]);
        let output = frame(state, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let pos = t.visual_bounding_rect().center();
                    assert!(s.clip_rect.contains(pos) && pos.x < 176., "clipped {label}");
                    Some(pos)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        for pressed in [true, false] {
            frame(
                state,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
    };

    click(&mut state, "\u{ea60}");
    frame(&mut state, vec![]);
    let long = "long_variable_name".repeat(12);
    frame(&mut state, vec![Event::Text(long.clone())]);
    assert!(state.debug.watches.rows.is_empty());
    click(&mut state, "Watch");
    assert_eq!(state.debug.watches.rows[0].expression, long);
    state.debug.watches.rows[0].status = Status::Error("missing variable ".repeat(90));
    click(&mut state, "\u{eb37}");
    assert!(matches!(state.debug.watches.rows[0].status, Status::Queued));
    click(&mut state, "Edit");
    frame(&mut state, vec![]);
    frame(&mut state, vec![Event::Text(" + 1".into())]);
    click(&mut state, "Cancel");
    assert_eq!(state.debug.watches.rows[0].expression, long);
    click(&mut state, "Edit");
    frame(&mut state, vec![]);
    frame(&mut state, vec![Event::Text(" + 2".into())]);
    click(&mut state, "Apply");
    assert!(state.debug.watches.rows[0].expression.contains("+ 2"));
    click(&mut state, "×");
    assert!(state.debug.watches.rows.is_empty());
}
