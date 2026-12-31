//! Explorer metrics are independent of the other views in the sidebar.
use super::{TreeRows, VsrAppState};
use crate::theme::{hex_to_color32, ThemePalette};
use egui::{pos2, Color32, FontId, Painter, Rect, Stroke, StrokeKind};
use std::path::Path;

pub(in crate::ui::sidebar) fn color(state: &VsrAppState, key: &str, fallback: Color32) -> Color32 {
    state.theme.raw_color(key).map_or(fallback, |hex| hex_to_color32(hex, fallback))
}

pub(in crate::ui::sidebar) fn label(
    painter: &Painter,
    rect: Rect,
    text: &str,
    font: FontId,
    color: Color32,
) {
    if !rect.is_positive() {
        return;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(
        crate::ui::review::text(text).into_owned(),
        font,
        color,
    );
    job.wrap.max_width = rect.width();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = painter.layout_job(job);
    let pos = pos2(rect.left(), rect.center().y - galley.size().y * 0.5);
    painter.with_clip_rect(rect).galley(pos, galley, color);
}

pub(in crate::ui::sidebar) fn highlight(
    painter: &Painter,
    mut rect: Rect,
    fill: Color32,
    border: Option<Color32>,
) {
    rect.min.x += 5.;
    rect.max.x -= 4.;
    if rect.is_positive() {
        painter.rect_filled(rect, 4, fill);
        if let Some(color) = border {
            painter.rect_stroke(rect, 4, (1., color), StrokeKind::Inside);
        }
    }
}

pub(in crate::ui::sidebar) struct TreeStyle {
    indent: f32,
    active: Option<Color32>,
    idle: Option<Color32>,
    selected: Color32,
    foreground: Option<Color32>,
}

impl TreeStyle {
    pub(in crate::ui::sidebar) fn new(state: &VsrAppState, hovered: bool) -> Self {
        let p = &state.palette;
        let modern = state.theme.id == "dark-modern" && p.side_bar_bg == Color32::from_gray(0x18);
        let extra = &state.settings.extra;
        let guides = extra.get("workbench.tree.renderIndentGuides").and_then(|v| v.as_str());
        let indent = extra
            .get("workbench.tree.indent")
            .and_then(|v| v.as_u64())
            .filter(|n| (4..=40).contains(n))
            .map_or(super::super::INDENT, |n| n as f32);
        let active =
            if modern { Color32::from_gray(0x58) } else { p.side_bar_fg.gamma_multiply(0.42) };
        let selected = if modern { Color32::from_rgb(0x37, 0x37, 0x3d) } else { p.list_hover_bg };
        Self {
            indent,
            active: (guides != Some("none"))
                .then(|| color(state, "tree.indentGuidesStroke", active)),
            idle: (guides == Some("always") || (hovered && guides != Some("none"))).then(|| {
                color(state, "tree.inactiveIndentGuidesStroke", p.side_bar_fg.gamma_multiply(0.2))
            }),
            selected: color(state, "list.inactiveSelectionBackground", selected),
            foreground: state
                .theme
                .raw_color("list.inactiveSelectionForeground")
                .map(|hex| hex_to_color32(hex, p.side_bar_fg)),
        }
    }

    pub(in crate::ui::sidebar) fn select(
        &self,
        painter: &Painter,
        rect: Rect,
        p: &ThemePalette,
        focused: bool,
        normal: Color32,
    ) -> Color32 {
        let fill = if focused { p.list_active_selection_bg } else { self.selected };
        let border = (focused || fill == p.side_bar_bg).then_some(p.focus_border);
        highlight(painter, rect, fill, border);
        if focused {
            p.list_active_selection_fg
        } else {
            self.foreground.unwrap_or(normal)
        }
    }

    // Reserve room for decorations on every row so siblings stay aligned
    // even if only one has a Git badge. Walk only visible guide slots.
    pub(in crate::ui::sidebar) fn row_x(
        &self,
        painter: &Painter,
        rect: Rect,
        rows: &TreeRows<'_>,
        mut index: usize,
        depth: usize,
        active_dir: Option<&Path>,
    ) -> f32 {
        let depth = depth.min(((rect.width() - 83.) / self.indent) as usize);
        if self.idle.is_some() || (self.active.is_some() && active_dir.is_some()) {
            for slot in (0..depth).rev() {
                let Some(parent) = rows.parent(index) else { break };
                let active = active_dir == Some(rows.row(parent).1.path.as_path());
                if let Some(color) = if active { self.active } else { self.idle } {
                    let x = rect.left() + 21.5 + slot as f32 * self.indent;
                    painter.vline(x, rect.y_range(), Stroke::new(1.0_f32, color));
                }
                index = parent;
            }
        }
        rect.left() + 24. + depth as f32 * self.indent
    }
}
