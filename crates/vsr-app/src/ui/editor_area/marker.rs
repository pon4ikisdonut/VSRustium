//! A compact diagnostic just above the active editor. The buttons stay
//! reachable in a split pane. Diagnostics are text, never links or Markdown.
use super::{icons, strip, Ui, VsrAppState};
use crate::state::markers;
use crate::ui::review;
use egui::{pos2, vec2, Align2, CursorIcon, FontId, Rect, Sense, Stroke};
use vsr_core::DiagnosticSeverity;

enum Action {
    Close,
    Step(bool),
}

pub(super) fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let Some((report, index, count, all)) = markers::details(state) else { return };
    if ui.available_height() < 74.0 || ui.available_width() < 58.0 {
        return;
    }
    let p = &state.palette;
    let color = p.diagnostic_color(report.severity);
    let rect = strip(ui, 47.0);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0, p.side_bar_bg);
    painter.hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0_f32, color));
    painter.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0_f32, p.border));
    let y = rect.top() + 12.5;
    let mut right = rect.right() - 4.;
    let mut action = None;
    let scope = if all { "in files" } else { "in this editor" };
    for (n, (glyph, hint, trigger)) in [
        ('\u{ea76}', "Close (Escape)".to_owned(), Action::Close),
        ('\u{eab4}', format!("Next problem {scope}"), Action::Step(true)),
        ('\u{eab7}', format!("Previous problem {scope}"), Action::Step(false)),
    ]
    .into_iter()
    .enumerate()
    {
        if n > 0 && rect.width() < 140. {
            break;
        }
        let button = Rect::from_center_size(pos2(right - 10.0, y), vec2(21., 20.));
        let resp = ui
            .interact(button, ui.id().with(("marker", n)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(hint);
        if resp.hovered() || resp.has_focus() {
            painter.rect_filled(button, 3, p.list_hover_bg);
        }
        icons::codicon(&painter, button.center(), glyph, 16., p.foreground);
        if resp.clicked() {
            action = Some(trigger);
        }
        right -= 23.;
    }
    let left = rect.left() + 10.;
    let glyph = match report.severity {
        DiagnosticSeverity::Error => '\u{ea87}',
        DiagnosticSeverity::Warning => '\u{ea6c}',
        DiagnosticSeverity::Information => '\u{ea74}',
        DiagnosticSeverity::Hint => return,
    };
    icons::codicon(&painter, pos2(left + 7., y), glyph, 15., color);
    let label = Rect::from_min_max(pos2(left + 21., rect.top()), pos2(right, y + 10.));
    let line = ui.painter_at(label);
    let mut heading = if rect.width() >= 270. {
        format!("{} · {index} of {count}", report.severity.as_str().to_ascii_uppercase())
    } else {
        format!("{index}/{count}")
    };
    if let Some(source) = &report.source {
        heading.push_str("     ");
        heading.push_str(&review::visible(source, 96));
    }
    if let Some(code) = &report.code {
        heading.push_str("  ");
        heading.push_str(&review::visible(code, 64));
    }
    let detail =
        Rect::from_min_max(pos2(left, rect.top() + 23.), rect.right_bottom() - vec2(7., 2.));
    let body = review::visible(report.message.lines().next().unwrap_or_default(), 512);
    line.text(
        label.left_center(),
        Align2::LEFT_CENTER,
        &heading,
        FontId::proportional(12.),
        p.muted_fg,
    );
    painter.with_clip_rect(detail).text(
        detail.left_center(),
        Align2::LEFT_CENTER,
        body,
        FontId::proportional(13.),
        p.foreground,
    );
    ui.interact(detail, ui.id().with("problem-text"), Sense::hover()).on_hover_ui(|ui| {
        ui.set_max_width(420.);
        ui.label(heading);
        ui.label(review::code(&report.message.chars().take(2048).collect::<String>()).as_ref());
        ui.weak(format!(
            "Ln {}, Col {}",
            report.range.start.line.saturating_add(1),
            report.range.start.character.saturating_add(1)
        ));
    });
    match action {
        Some(Action::Close) => markers::dismiss(state),
        Some(Action::Step(next)) => markers::navigate(state, ui.ctx(), next, all),
        None => {}
    }
}
