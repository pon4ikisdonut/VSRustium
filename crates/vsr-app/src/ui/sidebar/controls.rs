//! Compact controls shared by Search and Source Control.
use std::path::Path;

use egui::{vec2, Align2, Color32, FontId, Rect, Response, RichText, Stroke, StrokeKind, Ui};

use super::VsrAppState;
use crate::theme::ThemePalette;

pub(super) fn take_keyboard(state: &mut VsrAppState) {
    state.editor_focused = false;
    state.terminal_focused = false;
    state.debug_console_focused = false;
}

pub(super) fn popup(ui: &Ui, button: &Response, contents: impl FnOnce(&mut Ui)) {
    let id = button.id.with("menu");
    if button.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    egui::popup_below_widget(ui, id, button, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        ui.set_min_width(182.0);
        ui.spacing_mut().interact_size.y = 22.0;
        ui.spacing_mut().item_spacing.y = 1.0;
        contents(ui);
    });
}

pub(super) fn confirmation(ui: &Ui, p: &ThemePalette, action: &str, message: &str) -> Option<bool> {
    confirmation_modal(ui.ctx(), ui.id().with(action), p, action, message)
}

pub(in crate::ui) fn confirmation_modal(
    ctx: &egui::Context,
    id: egui::Id,
    p: &ThemePalette,
    action: &str,
    message: &str,
) -> Option<bool> {
    let dialog = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ui.ctx().screen_rect().width() - 70.0).clamp(170.0, 360.0));
        ui.add_space(8.0);
        ui.label(RichText::new(crate::ui::review::text(message)).size(14.0).color(p.foreground));
        ui.add_space(14.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Cancel").clicked() {
                Some(false)
            } else if ui
                .add(
                    egui::Button::new(RichText::new(action).color(p.accent_foreground))
                        .fill(p.accent),
                )
                .clicked()
            {
                Some(true)
            } else {
                None
            }
        })
        .inner
    });
    if dialog.should_close() {
        Some(false)
    } else {
        dialog.inner
    }
}

/// Right-align a count and return the remaining space for the label.
pub(super) fn count_badge(ui: &Ui, p: &ThemePalette, mut rect: Rect, count: usize) -> Rect {
    let text = count.to_string();
    let size = vec2((text.len() as f32 * 6.5 + 9.0).max(18.0), 16.0);
    let badge = Rect::from_center_size(rect.right_center() - vec2(size.x * 0.5 + 12.0, 0.0), size);
    ui.painter().rect_filled(badge, 8, p.input_border);
    ui.painter().text(
        badge.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(11.0),
        p.side_bar_fg,
    );
    rect.max.x = badge.left() - 6.0;
    rect
}

pub(super) fn file_label(ui: &Ui, p: &ThemePalette, rect: Rect, path: &Path, color: Color32) {
    let painter = ui.painter_at(rect);
    let left = rect.left_center();
    p.file_icons.paint(&painter, left + vec2(8.0, 0.0), path, 16.0, p.side_bar_fg);
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    let title = painter.text(
        left + vec2(if p.file_icons.visible() { 20.0 } else { 0.0 }, 0.0),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(13.0),
        color,
    );
    if let Some(parent) = path.parent().filter(|_| title.right() + 8.0 < rect.right()) {
        painter.text(
            title.right_center() + vec2(7.0, 0.0),
            Align2::LEFT_CENTER,
            parent.to_string_lossy(),
            FontId::proportional(11.5),
            p.muted_fg,
        );
    }
}

pub(super) fn focus_border(ui: &Ui, p: &ThemePalette, rect: Rect, focused: bool) {
    let color = if focused { p.focus_border } else { p.input_border };
    ui.painter().rect_stroke(rect, 3, Stroke::new(1.0_f32, color), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ActivityView;
    use egui::{pos2, Context, Event, Pos2};

    fn frame(ctx: &Context, app: &mut VsrAppState, events: Vec<Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(860.0, 500.0))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            let panel = egui::SidePanel::left("sidebar")
                .frame(egui::Frame::NONE)
                .default_width(170.0)
                .show(ctx, |ui| super::super::show(app, ui));
            assert_eq!(panel.response.rect.width(), 170.0);
            crate::ui::overlays::show(app, ctx);
        })
    }

    fn click(ctx: &Context, app: &mut VsrAppState, pos: Pos2) {
        frame(ctx, app, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(
                ctx,
                app,
                vec![Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
    }

    fn label_center(ctx: &Context, app: &mut VsrAppState, label: &str) -> Pos2 {
        frame(ctx, app, vec![])
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing sidebar label {label:?}"))
    }

    #[test]
    fn search_inputs_and_flags_fit_the_minimum_sidebar_width() {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut app = VsrAppState::new(None, crate::LogBuffer::default()).expect("app");
        app.active_view = ActivityView::Search;
        app.editor_focused = true;
        frame(&ctx, &mut app, vec![]);
        assert!(!app.editor_focused);
        frame(&ctx, &mut app, vec![Event::Text("needle".into())]);
        assert_eq!(app.search.query, "needle");
        for x in [101.0, 122.0, 143.0] {
            click(&ctx, &mut app, pos2(x, 53.0));
        }
        assert!(app.search.case_sensitive && app.search.whole_word && app.search.use_regex);
        click(&ctx, &mut app, pos2(10.0, 53.0));
        assert!(app.search.show_replace);
        click(&ctx, &mut app, pos2(48.0, 83.0));
        frame(&ctx, &mut app, vec![Event::Text("replacement".into())]);
        assert_eq!(app.search.replace_text, "replacement");
        click(&ctx, &mut app, pos2(147.0, 106.0));
        click(&ctx, &mut app, pos2(48.0, 148.0));
        frame(&ctx, &mut app, vec![Event::Text("*.rs".into())]);
        assert_eq!(app.search.include_glob, "*.rs");
        assert_eq!(app.search.query, "needle");
    }

    #[test]
    fn search_results_collapse_then_reopen_at_the_match() {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut app = VsrAppState::new(None, crate::LogBuffer::default()).expect("app");
        let temp = tempfile::tempdir().expect("workspace");
        let path = temp.path().join("sample.txt");
        let prefix = "λ".repeat(400);
        std::fs::write(&path, format!("abc\n{prefix}needle")).expect("fixture");
        app.workspace_root = Some(temp.path().to_owned());
        app.active_view = ActivityView::Search;
        app.search.query = "needle".into();
        let options = vsr_workspace::SearchOptions::literal(&app.search.query);
        app.search.summary =
            vsr_workspace::search_workspace(temp.path(), &options).expect("search");
        let file = pos2(55.0, 115.0);
        let hit = pos2(68.0, 137.0);
        click(&ctx, &mut app, file);
        click(&ctx, &mut app, hit);
        assert!(app.active_doc().is_none());
        click(&ctx, &mut app, file);
        click(&ctx, &mut app, hit);
        assert_eq!(app.active_doc().expect("opened result").cursors[0].head, 404);
    }

    #[test]
    fn preview_requires_confirmation_before_replacement() {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut app = VsrAppState::new(None, crate::LogBuffer::default()).expect("app");
        app.active_view = ActivityView::Search;
        app.search.query = "before\u{202e}".into();
        app.search.replace_text = "after".into();
        app.search.show_replace = true;
        app.search.replace_preview.push(vsr_workspace::ReplacePreview {
            path: "sample.txt".into(),
            line: 1,
            old_line: "before\u{202e}".into(),
            new_line: "after".into(),
            replacement_count: 1,
        });
        click(&ctx, &mut app, pos2(146.0, 83.0));
        assert!(ctx.memory(|m| m.top_modal_layer().is_some()));
        assert!(frame(&ctx, &mut app, vec![]).shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(r"before\u{202e}"))
        }));
        assert_eq!(app.search.query, "before\u{202e}");
        assert!(!app.search.replace_apply_running);
        assert!(app.search.replace_error.is_none());
    }

    #[test]
    fn source_control_focuses_the_message_and_confirms_amend() {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut app = VsrAppState::new(None, crate::LogBuffer::default()).expect("app");
        app.active_view = ActivityView::SourceControl;
        app.git.current.root = Some("repo".into());
        app.editor_focused = true;
        app.git.current.amend = true;
        let message = label_center(&ctx, &mut app, "Amend message (optional)");
        click(&ctx, &mut app, message);
        assert!(!app.editor_focused);
        frame(&ctx, &mut app, vec![Event::Text("update".into())]);
        assert_eq!(app.git.current.commit_message, "update");
        let amend = label_center(&ctx, &mut app, "Amend");
        click(&ctx, &mut app, amend);
        assert_eq!(
            app.overlay,
            crate::state::Overlay::ConfirmAmend {
                root: "repo".into(),
                message: Some("update".into()),
            }
        );
        assert!(ctx.memory(|m| m.top_modal_layer().is_some()));
        assert_eq!(app.git.current.commit_message, "update");
    }
}
