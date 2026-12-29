//! Paint-only annotations. The editor keeps exclusive ownership of input.
use egui::{pos2, text::LayoutJob, FontId, Painter, Rect};

use super::ThemePalette;

pub(super) fn paint(
    painter: &Painter,
    palette: &ThemePalette,
    row: Rect,
    code_right: f32,
    font_size: f32,
    text: &str,
) -> Option<Rect> {
    let left = (code_right + font_size).max(row.left() + 6.);
    let width = row.right() - left - 12.;
    if width < font_size * 3. || !painter.clip_rect().intersects(row) {
        return None;
    }
    let mut job = LayoutJob::simple_singleline(
        text.to_owned(),
        FontId::monospace((font_size - 1.5).max(9.)),
        palette.muted_fg,
    );
    job.wrap.max_width = width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = painter.layout_job(job);
    let origin = pos2(left + 4., row.center().y - galley.size().y * 0.5);
    let badge =
        Rect::from_min_size(origin, galley.size()).expand2(egui::vec2(4., 0.)).intersect(row);
    let clipped = painter.with_clip_rect(row);
    clipped.rect_filled(badge, 3, palette.list_hover_bg);
    clipped.galley(origin, galley, palette.muted_fg);
    Some(badge.intersect(painter.clip_rect()))
}

#[test]
fn inlay_paint_respects_the_text_end_clip_and_row_height() {
    let palette = ThemePalette::from_theme(&vsr_config::ColorTheme::dark_modern());
    let output = egui::Context::default().run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            let row = Rect::from_min_max(pos2(20., 20.), pos2(250., 42.));
            let painter = ui.painter_at(row);
            assert!(paint(&painter, &palette, row, 220., 14., "hidden").is_none());
            let long = "count: i32   ·   width: 42".repeat(4);
            let badge = paint(&painter, &palette, row, 90., 14., &long).unwrap();
            assert!(badge.left() > 90. && row.contains_rect(badge));
        });
    });
    let rows = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.rows.len()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(rows, [1]);
}
