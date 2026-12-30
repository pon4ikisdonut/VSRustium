//! One viewport for both sides. Keep gutters fixed while scrolling long
//! lines and paint only visible rows, including in the final file preview.
use super::{
    compare::Comparison,
    source::{Hunk, Lines, Side, Source},
};
use crate::theme::ThemePalette;
use egui::{pos2, vec2, Align2, Color32, FontId, Id, Rect, ScrollArea, Sense, Ui};

fn luminance(color: Color32) -> f32 {
    let linear = |c: u8| {
        let v = f32::from(c) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
}

pub(super) fn readable(text: Color32, bg: Color32) -> Color32 {
    let (a, b) = (luminance(text), luminance(bg));
    if text.a() == 255 && (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5 {
        text
    } else if b > 0.179 {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

fn tint(side: Side, bg: Color32) -> Color32 {
    let (red, green, blue) = match side {
        Side::Current => (34, 179, 133),
        Side::Incoming => (44, 143, 234),
        Side::Base => (212, 156, 58),
    };
    let blend = |a: u8, b: u16| ((u16::from(a) * 3 + b) / 4) as u8;
    Color32::from_rgb(blend(bg.r(), red), blend(bg.g(), green), blend(bg.b(), blue))
}

#[test]
fn custom_theme_fallback_keeps_code_and_gutters_readable_for_every_side() {
    for bg in [Color32::BLACK, Color32::WHITE, Color32::GRAY] {
        for side in [Side::Current, Side::Base, Side::Incoming] {
            let row = tint(side, bg);
            let (a, b) = (luminance(readable(row, row)), luminance(row));
            assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5);
        }
    }
}

struct Ink {
    bg: Color32,
    code: Color32,
    number: Color32,
}

impl Ink {
    fn new(p: &ThemePalette, bg: Color32) -> Self {
        Self { bg, code: readable(p.editor_fg, bg), number: readable(p.editor_line_number_fg, bg) }
    }
}

pub(super) fn headings(
    ui: &mut Ui,
    p: &ThemePalette,
    source: &Source,
    hunk: Hunk,
    comparison: &Comparison,
) {
    let sides = comparison.pair.sides();
    let narrow = ui.available_width() < 530.;
    let header = |ui: &mut Ui, side: Side| {
        let bg = tint(side, p.editor_bg);
        let label = hunk.label(source, side).chars().take(120).collect::<String>();
        let count = hunk.lines(side).len();
        let size = match count {
            0 => "empty".into(),
            1 => "1 line".into(),
            _ => format!("{count} lines"),
        };
        let text = format!("{}  ·  {size}   {}", side.name(), crate::ui::review::text(&label));
        egui::Frame::new().fill(bg).inner_margin(egui::Margin::symmetric(6, 3)).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&text).strong().color(readable(p.editor_fg, bg)),
                )
                .truncate(),
            )
            .on_hover_text(text);
        });
    };
    if narrow {
        for side in sides {
            header(ui, side);
        }
    } else {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 1.;
            ui.columns(2, |cols| {
                for (col, side) in cols.iter_mut().zip(sides) {
                    header(col, side);
                }
            });
        });
    }
}

pub(super) fn show(
    ui: &mut Ui,
    p: &ThemePalette,
    text: &str,
    lines: &Lines,
    mut comparison: Option<&mut Comparison>,
    height: f32,
    id: Id,
) {
    let font = FontId::monospace(13.);
    let glyph = ui.fonts(|f| f.glyph_width(&font, 'M')).max(1.);
    let row = ui.fonts(|f| f.row_height(&font)).ceil() + 4.;
    let width = ui.available_width();
    let start = ui.cursor().left();
    let reveal = comparison.as_mut().and_then(|view| view.reveal.take());
    let comparison = comparison.as_deref();
    let stacked = comparison.is_some() && width < 530.;
    let column = if comparison.is_some() && !stacked { width / 2. } else { width };
    let total = comparison.map_or_else(|| lines.len(), |view| view.rows);
    let stride = if stacked { row * 2. } else { row };
    let gutter =
        (lines.len().to_string().len() as f32 + if stacked { 5. } else { 3. }) * glyph + 9.;
    let content = width + (lines.columns as f32 * glyph + gutter + 10. - column).max(0.);
    let normal = Ink::new(p, p.editor_bg);
    let sides = comparison.map_or([Side::Current, Side::Incoming], |view| view.pair.sides());
    let changed = sides.map(|side| Ink::new(p, tint(side, p.editor_bg)));
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.;
        let mut scroll = ScrollArea::both().id_salt(id);
        if let Some(first) = reveal {
            let context = (height * 0.35).min((height - stride).max(0.));
            scroll = scroll.vertical_scroll_offset((first as f32 * stride - context).max(0.));
        }
        scroll.auto_shrink([false, true]).max_height(height).min_scrolled_height(row).show_rows(
            ui,
            stride,
            total.max(1),
            |ui, rows| {
                ui.set_min_width(content);
                for i in rows {
                    let (area, _) = ui.allocate_exact_size(vec2(content, stride), Sense::hover());
                    if total == 0 {
                        ui.painter().text(
                            area.left_center(),
                            Align2::LEFT_CENTER,
                            "(empty)",
                            font.clone(),
                            p.foreground,
                        );
                        continue;
                    }
                    let (indices, difference) =
                        comparison.map_or(([Some(i), None], false), |view| view.row(i));
                    let offset = (start - area.left()).max(0.);
                    for side in 0..if comparison.is_some() { 2 } else { 1 } {
                        let origin = if stacked {
                            pos2(start, area.top() + row * side as f32)
                        } else {
                            pos2(start + column * side as f32, area.top())
                        };
                        let cell = Rect::from_min_size(origin, vec2(column - 1., row));
                        let painter = ui.painter_at(cell);
                        let ink = if difference && indices[side].is_some() {
                            &changed[side]
                        } else {
                            &normal
                        };
                        painter.rect_filled(cell, 0., ink.bg);
                        let prefix = if stacked {
                            match sides[side] {
                                Side::Current => "C ",
                                Side::Incoming => "I ",
                                Side::Base => "B ",
                            }
                        } else {
                            ""
                        };
                        let y = cell.center().y;
                        let x = origin.x + gutter;
                        let Some(index) = indices[side] else {
                            painter.text(
                                pos2(x - 7., y),
                                Align2::RIGHT_CENTER,
                                format!("{prefix}·"),
                                font.clone(),
                                ink.number,
                            );
                            continue;
                        };
                        let mark = if !difference {
                            ' '
                        } else if indices.contains(&None) {
                            '+'
                        } else {
                            '!'
                        };
                        painter.text(
                            pos2(x - 7., y),
                            Align2::RIGHT_CENTER,
                            if index >= lines.document_lines {
                                format!("{prefix}· {mark}")
                            } else {
                                format!("{prefix}{} {mark}", index + 1)
                            },
                            font.clone(),
                            ink.number,
                        );
                        let limit = (column / glyph) as usize + 3;
                        let value = lines.visible(text, index, (offset / glyph) as usize, limit);
                        painter.with_clip_rect(cell.with_min_x(x)).text(
                            pos2(x - offset % glyph, y),
                            Align2::LEFT_CENTER,
                            value,
                            font.clone(),
                            ink.code,
                        );
                    }
                }
            },
        );
    });
}
