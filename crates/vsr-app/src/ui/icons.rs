//! Crisp vector-painted codicon-style icons so the UI never shows missing glyphs.

use egui::{pos2, vec2, Align2, Color32, FontId, Painter, Rect, Shape, Stroke};

/// Draws the Explorer (overlapping files) icon centered in `rect`.
pub fn draw_explorer_icon(painter: &Painter, rect: Rect, color: Color32) {
    let s = rect.size().min_elem() * 0.72;
    let c = rect.center();
    let stroke = Stroke::new(1.4_f32, color);

    // Back sheet
    let back_tl = pos2(c.x - s * 0.36, c.y - s * 0.44);
    let back_br = pos2(c.x + s * 0.16, c.y + s * 0.24);
    painter.line_segment([back_tl, pos2(back_br.x, back_tl.y)], stroke);
    painter.line_segment([back_tl, pos2(back_tl.x, back_br.y)], stroke);
    painter
        .line_segment([pos2(back_tl.x, back_br.y), pos2(back_tl.x + s * 0.16, back_br.y)], stroke);
    painter
        .line_segment([pos2(back_br.x, back_tl.y), pos2(back_br.x, back_tl.y + s * 0.16)], stroke);

    // Front sheet
    let ftl = pos2(c.x - s * 0.16, c.y - s * 0.22);
    let fbr = pos2(c.x + s * 0.38, c.y + s * 0.46);
    let fold = s * 0.18;
    let pts =
        vec![ftl, pos2(fbr.x - fold, ftl.y), pos2(fbr.x, ftl.y + fold), fbr, pos2(ftl.x, fbr.y)];
    painter.add(Shape::closed_line(pts, stroke));
    painter.line_segment([pos2(fbr.x - fold, ftl.y), pos2(fbr.x - fold, ftl.y + fold)], stroke);
    painter.line_segment([pos2(fbr.x - fold, ftl.y + fold), pos2(fbr.x, ftl.y + fold)], stroke);
}

/// Draws the Search (magnifying glass) icon centered in `rect`.
pub fn draw_search_icon(painter: &Painter, rect: Rect, color: Color32) {
    let s = rect.size().min_elem() * 0.72;
    let c = rect.center();
    let stroke = Stroke::new(1.5_f32, color);
    let lens_center = pos2(c.x - s * 0.08, c.y - s * 0.08);
    let r = s * 0.30;
    painter.circle_stroke(lens_center, r, stroke);
    let dir = vec2(0.707, 0.707);
    painter.line_segment([lens_center + dir * r, lens_center + dir * (r + s * 0.32)], stroke);
}

/// Draws the Source Control (branch/fork) icon centered in `rect`.
pub fn draw_git_icon(painter: &Painter, rect: Rect, color: Color32) {
    let s = rect.size().min_elem() * 0.72;
    let c = rect.center();
    let stroke = Stroke::new(1.4_f32, color);
    let r = s * 0.11;

    let top_l = pos2(c.x - s * 0.24, c.y - s * 0.30);
    let bot_l = pos2(c.x - s * 0.24, c.y + s * 0.30);
    let top_r = pos2(c.x + s * 0.24, c.y - s * 0.12);

    painter.line_segment([pos2(top_l.x, top_l.y + r), pos2(bot_l.x, bot_l.y - r)], stroke);
    painter.line_segment([pos2(top_r.x, top_r.y + r), pos2(top_r.x, c.y + s * 0.06)], stroke);
    painter.line_segment(
        [pos2(top_r.x, c.y + s * 0.06), pos2(bot_l.x + r * 0.7, bot_l.y - r * 0.7)],
        stroke,
    );

    painter.circle_stroke(top_l, r, stroke);
    painter.circle_stroke(bot_l, r, stroke);
    painter.circle_stroke(top_r, r, stroke);
}

/// Draws the Run & Debug (play triangle with small bug dot) icon centered in `rect`.
pub fn draw_debug_icon(painter: &Painter, rect: Rect, color: Color32) {
    let s = rect.size().min_elem() * 0.72;
    let c = rect.center();
    let stroke = Stroke::new(1.4_f32, color);

    let tri = vec![
        pos2(c.x - s * 0.18, c.y - s * 0.36),
        pos2(c.x + s * 0.36, c.y),
        pos2(c.x - s * 0.18, c.y + s * 0.36),
    ];
    painter.add(Shape::closed_line(tri, stroke));

    // Small bug indicator circle on lower left
    let bug_c = pos2(c.x - s * 0.32, c.y + s * 0.26);
    painter.circle_filled(bug_c, s * 0.11, color);
}

/// Draws the Extensions (4-square grid with one offset) icon centered in `rect`.
pub fn draw_extensions_icon(painter: &Painter, rect: Rect, color: Color32) {
    let s = rect.size().min_elem() * 0.70;
    let c = rect.center();
    let stroke = Stroke::new(1.3_f32, color);
    let box_s = s * 0.34;
    let gap = s * 0.08;

    let draw_box = |tl: egui::Pos2| {
        let br = pos2(tl.x + box_s, tl.y + box_s);
        let pts = vec![tl, pos2(br.x, tl.y), br, pos2(tl.x, br.y)];
        painter.add(Shape::closed_line(pts, stroke));
    };

    // Left-top, left-bottom, right-bottom
    draw_box(pos2(c.x - box_s - gap * 0.5, c.y - box_s * 0.5));
    draw_box(pos2(c.x - box_s - gap * 0.5, c.y + box_s * 0.5 + gap - box_s * 0.15));
    draw_box(pos2(c.x + gap * 0.5, c.y + box_s * 0.5 + gap - box_s * 0.15));
    // Floating top-right square (rotated slightly via offset)
    let off_tl = pos2(c.x + gap * 1.1, c.y - box_s - gap * 0.35);
    draw_box(off_tl);
}

/// Draws the Settings gear icon centered in `rect`.
pub fn draw_gear_icon(painter: &Painter, rect: Rect, color: Color32) {
    let s = rect.size().min_elem() * 0.72;
    let c = rect.center();
    let stroke = Stroke::new(1.4_f32, color);
    painter.circle_stroke(c, s * 0.20, stroke);
    painter.circle_stroke(c, s * 0.34, stroke);
    for i in 0..8 {
        let angle = (i as f32) * std::f32::consts::FRAC_PI_4;
        let dir = vec2(angle.cos(), angle.sin());
        painter.line_segment(
            [c + dir * (s * 0.33), c + dir * (s * 0.46)],
            Stroke::new(2.0_f32, color),
        );
    }
}

/// Draws a sidebar layout toggle icon.
pub fn draw_sidebar_toggle_icon(painter: &Painter, rect: Rect, color: Color32, filled: bool) {
    let w = rect.width() * 0.66;
    let h = rect.height() * 0.56;
    let c = rect.center();
    let outer = Rect::from_center_size(c, vec2(w, h));
    let stroke = Stroke::new(1.2_f32, color);
    painter.add(Shape::closed_line(
        vec![outer.left_top(), outer.right_top(), outer.right_bottom(), outer.left_bottom()],
        stroke,
    ));
    let div_x = outer.left() + outer.width() * 0.32;
    painter.line_segment([pos2(div_x, outer.top()), pos2(div_x, outer.bottom())], stroke);
    if filled {
        painter.rect_filled(
            Rect::from_min_max(outer.left_top(), pos2(div_x, outer.bottom())),
            0,
            color.linear_multiply(0.85),
        );
    }
}

/// Draws a bottom panel layout toggle icon.
pub fn draw_panel_toggle_icon(painter: &Painter, rect: Rect, color: Color32, filled: bool) {
    let w = rect.width() * 0.66;
    let h = rect.height() * 0.56;
    let c = rect.center();
    let outer = Rect::from_center_size(c, vec2(w, h));
    let stroke = Stroke::new(1.2_f32, color);
    painter.add(Shape::closed_line(
        vec![outer.left_top(), outer.right_top(), outer.right_bottom(), outer.left_bottom()],
        stroke,
    ));
    let div_y = outer.bottom() - outer.height() * 0.34;
    painter.line_segment([pos2(outer.left(), div_y), pos2(outer.right(), div_y)], stroke);
    if filled {
        painter.rect_filled(
            Rect::from_min_max(pos2(outer.left(), div_y), outer.right_bottom()),
            0,
            color.linear_multiply(0.85),
        );
    }
}

/// Draws a split-editor toggle icon.
pub fn draw_split_editor_icon(painter: &Painter, rect: Rect, color: Color32) {
    let w = rect.width() * 0.64;
    let h = rect.height() * 0.58;
    let c = rect.center();
    let outer = Rect::from_center_size(c, vec2(w, h));
    let stroke = Stroke::new(1.2_f32, color);
    painter.add(Shape::closed_line(
        vec![outer.left_top(), outer.right_top(), outer.right_bottom(), outer.left_bottom()],
        stroke,
    ));
    painter.line_segment([pos2(c.x, outer.top()), pos2(c.x, outer.bottom())], stroke);
}

/// Draws a small tree chevron pointing right (collapsed) or down (expanded).
pub fn draw_chevron(
    painter: &Painter,
    center: egui::Pos2,
    size: f32,
    expanded: bool,
    color: Color32,
) {
    let stroke = Stroke::new(1.3_f32, color);
    if expanded {
        painter.line_segment(
            [
                pos2(center.x - size * 0.35, center.y - size * 0.18),
                pos2(center.x, center.y + size * 0.20),
            ],
            stroke,
        );
        painter.line_segment(
            [
                pos2(center.x, center.y + size * 0.20),
                pos2(center.x + size * 0.35, center.y - size * 0.18),
            ],
            stroke,
        );
    } else {
        painter.line_segment(
            [
                pos2(center.x - size * 0.18, center.y - size * 0.35),
                pos2(center.x + size * 0.20, center.y),
            ],
            stroke,
        );
        painter.line_segment(
            [
                pos2(center.x + size * 0.20, center.y),
                pos2(center.x - size * 0.18, center.y + size * 0.35),
            ],
            stroke,
        );
    }
}

/// Draws a small close `×` icon centered at `center`.
pub fn draw_close_x(painter: &Painter, center: egui::Pos2, half: f32, color: Color32) {
    let stroke = Stroke::new(1.3_f32, color);
    painter.line_segment(
        [pos2(center.x - half, center.y - half), pos2(center.x + half, center.y + half)],
        stroke,
    );
    painter.line_segment(
        [pos2(center.x + half, center.y - half), pos2(center.x - half, center.y + half)],
        stroke,
    );
}

/// Draws a crisp folder icon in the explorer tree.
pub fn draw_folder_icon(painter: &Painter, rect: Rect, open: bool, color: Color32) {
    let s = rect.size().min_elem() * 0.80;
    let c = rect.center();
    let l = c.x - s * 0.5;
    let r = c.x + s * 0.5;
    let t = c.y - s * 0.38;
    let b = c.y + s * 0.38;
    let pts = vec![
        pos2(l, t),
        pos2(l + s * 0.38, t),
        pos2(l + s * 0.50, t + s * 0.16),
        pos2(r, t + s * 0.16),
        pos2(r, b),
        pos2(l, b),
    ];
    let fill = if open { color } else { color.linear_multiply(0.78) };
    painter.add(Shape::convex_polygon(pts, fill, Stroke::NONE));
}

/// Draws a compact colored language badge pill in explorer/tabs (zero missing glyphs).
pub fn draw_file_badge(painter: &Painter, rect: Rect, label: &str, color: Color32) {
    let badge = Rect::from_center_size(
        rect.center(),
        vec2(rect.width().min(16.0), rect.height().min(14.0)),
    );
    painter.rect_filled(badge, 2, color.linear_multiply(0.22));
    painter.text(badge.center(), Align2::CENTER_CENTER, label, FontId::monospace(8.5), color);
}
