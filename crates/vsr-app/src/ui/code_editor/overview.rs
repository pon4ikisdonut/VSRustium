//! Scroll controls and the syntax-coloured miniature beside the editor.
use egui::{pos2, vec2, Color32, ColorImage, FontId, Id, Painter, Rect, Sense, TextureOptions, Ui};
use vsr_editor::{EditorDocument, FindIndex, GitDiffMarker};
use vsr_syntax::{lex_highlight_range, HighlightSpan};

use super::{cached, token_color, Highlights, MINIMAP_H_PADDING};
use crate::folder_settings::Scrollbar;
use crate::theme::ThemePalette;

const VERTICAL: f32 = 14.0;
pub(super) const HORIZONTAL: f32 = 12.0;

// Keep one timer per pane. The outline, diagnostics and minimap remain usable
// even while the two thumbs are transparent or explicitly hidden.
#[derive(Clone, Copy)]
struct ScrollSample {
    doc: vsr_core::DocumentId,
    line: usize,
    x: f32,
    until: f64,
}

fn auto_opacity(ui: &Ui, id: Id, doc: &EditorDocument, bounds: Rect) -> f32 {
    let (now, focused) = ui.input(|input| (input.time, input.focused));
    let slot = id.with("scroll-sample");
    let mut sample = ScrollSample {
        doc: doc.id,
        line: doc.scroll.first_visible_line,
        x: doc.scroll.offset_x,
        until: f64::NEG_INFINITY,
    };
    ui.data_mut(|data| {
        if let Some(old) = data.get_temp::<ScrollSample>(slot).filter(|old| old.doc == sample.doc) {
            sample.until =
                if old.line != sample.line || old.x != sample.x { now + 0.5 } else { old.until };
        }
        data.insert_temp(slot, sample);
    });
    let over = ui.rect_contains_pointer(bounds)
        || ["vertical", "horizontal", "map"]
            .into_iter()
            .any(|part| ui.ctx().is_being_dragged(id.with(part)));
    if focused && !over && now < sample.until {
        ui.ctx().request_repaint_after_secs((sample.until - now) as f32);
    }
    let show = focused && (over || now < sample.until);
    if ui.style().animation_time <= 0.0 {
        return if show { 1.0 } else { 0.0 };
    }
    ui.ctx().animate_bool_with_time(id.with("scroll-reveal"), show, if show { 0.1 } else { 0.8 })
}

fn paint_thumb(
    painter: &Painter,
    rect: Rect,
    response: &egui::Response,
    palette: &ThemePalette,
    mode: Scrollbar,
    opacity: f32,
) {
    let color = if response.hovered() || response.dragged() {
        palette.scrollbar_slider_hover_bg
    } else if mode == Scrollbar::Auto {
        palette.scrollbar_slider_bg.gamma_multiply(opacity)
    } else {
        palette.scrollbar_slider_bg
    };
    if color.a() > 0 {
        painter.rect_filled(rect, 0., color);
    }
}

pub(super) struct Layout {
    pub editor: Rect,
    map: Rect,
    ruler: Rect,
}

impl Layout {
    pub fn new(bounds: Rect, map_width: f32) -> Self {
        let ruler = Rect::from_min_max(
            pos2((bounds.right() - VERTICAL).max(bounds.left()), bounds.top()),
            bounds.right_bottom(),
        );
        let map = Rect::from_min_max(
            pos2((ruler.left() - map_width).max(bounds.left()), bounds.top()),
            ruler.left_bottom(),
        );
        let editor = Rect::from_min_max(bounds.left_top(), map.left_bottom());
        Self { editor, map, ruler }
    }
}

/// Both axes use the same thumb geometry and inverse, including the minimum thumb size.
#[derive(Clone, Copy)]
struct Axis {
    start: f32,
    travel: f32,
    thumb: f32,
    max: f32,
}

impl Axis {
    fn new(start: f32, length: f32, page: f32, max: f32, minimum: f32) -> Self {
        let thumb = (length * page / (max + page).max(1.0)).max(minimum).min(length);
        Self { start, travel: length - thumb, thumb, max }
    }

    fn pos(self, value: f32) -> f32 {
        self.start + self.travel * (value / self.max.max(1.0)).clamp(0.0, 1.0)
    }

    fn value(self, pos: f32, grab: f32) -> f32 {
        self.max * ((pos - self.start - grab) / self.travel.max(f32::EPSILON)).clamp(0.0, 1.0)
    }

    /// Keep the grabbed point under the pointer. Clicking the track centres the page.
    fn interact(
        self,
        ui: &Ui,
        response: &egui::Response,
        current: f32,
        horizontal: bool,
    ) -> Option<f32> {
        if self.travel <= 0.0 || !(response.dragged() || response.clicked()) {
            return None;
        }
        let coord = |point: egui::Pos2| if horizontal { point.x } else { point.y };
        let pointer = coord(response.interact_pointer_pos()?);
        let id = response.id.with("grab");
        let grab = if response.drag_started() || response.clicked() {
            let origin = ui.input(|i| i.pointer.press_origin()).map_or(pointer, coord);
            let delta = origin - self.pos(current);
            let grab = if (0.0..=self.thumb).contains(&delta) { delta } else { self.thumb * 0.5 };
            ui.data_mut(|d| d.insert_temp(id, grab));
            grab
        } else {
            ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(self.thumb * 0.5)
        };
        Some(self.value(pointer, grab))
    }
}

/// Collapse the installed monospace font into tiny coverage masks. This preserves
/// punctuation, ascenders and descenders even at the default one-by-two texels.
fn glyph_masks(ui: &Ui, scale: usize) -> Vec<f32> {
    let width = scale;
    let height = scale * 2;
    let mut masks = vec![0.0_f32; 128 * width * height];
    ui.fonts(|fonts| {
        let chars = ('!'..='~').collect();
        let galley = fonts.layout_no_wrap(chars, FontId::monospace(14.0), Color32::WHITE);
        let atlas = fonts.texture_atlas();
        let atlas = atlas.lock();
        let image = atlas.image();
        let ppp = galley.pixels_per_point;
        for g in &galley.rows[0].glyphs {
            let uv = g.uv_rect;
            let w = (g.advance_width * ppp).max(1.0);
            let h = (g.line_height * ppp).max(1.0);
            let mask = g.chr as usize * width * height;
            for y in uv.min[1]..uv.max[1] {
                let dy = (y - uv.min[1]) as f32 + (g.font_ascent + uv.offset.y) * ppp;
                let row = ((dy * height as f32 / h) as usize).min(height - 1);
                for x in uv.min[0]..uv.max[0] {
                    let dx = (x - uv.min[0]) as f32 + uv.offset.x * ppp;
                    let col = ((dx * width as f32 / w) as usize).min(width - 1);
                    let alpha = image[(x as usize, y as usize)];
                    masks[mask + row * width + col] += alpha * (width * height) as f32 / (w * h);
                }
            }
        }
    });
    for a in &mut masks {
        *a = (*a * 2.8).min(0.86);
    }
    masks
}

fn sample_line(row: usize, rows: usize, lines: usize) -> usize {
    row * lines.saturating_sub(1) / rows.saturating_sub(1).max(1)
}

struct Raster {
    cols: usize,
    rows: usize,
    scale: usize,
    tab_size: usize,
}

impl Raster {
    fn draw(
        &self,
        doc: &EditorDocument,
        p: &ThemePalette,
        masks: &[f32],
        syntax: Option<&[HighlightSpan]>,
        semantic: &Highlights,
    ) -> ColorImage {
        let Self { cols, rows, scale, tab_size } = *self;
        let mut image = ColorImage::new([cols * scale, rows * 2 * scale], Color32::TRANSPARENT);
        let lines = doc.buffer.len_lines();
        let mut line = String::with_capacity(cols);
        for row in 0..rows {
            let idx = sample_line(row, rows, lines);
            line.clear();
            // Always cap the source slice, including minified files with a single huge line.
            line.extend(doc.buffer.rope().line(idx).chars().take(cols));
            let local;
            let start = doc.buffer.line_to_byte(idx);
            let mut server = semantic.cursor(start);
            let (offset, spans) = if let Some(spans) = syntax {
                (start, &spans[spans.partition_point(|s| s.byte_end <= start)..])
            } else {
                local = lex_highlight_range(doc.language, &line, 0, line.len());
                (0, local.as_slice())
            };
            let mut tokens = spans.iter().peekable();
            let mut col = 0;
            for (byte, ch) in line.char_indices() {
                if col >= cols {
                    break;
                }
                if ch == '\t' {
                    col += tab_size - col % tab_size;
                    continue;
                }
                if !ch.is_whitespace() {
                    let semantic_color = server.at(start + byte);
                    let byte = offset + byte;
                    while tokens.peek().is_some_and(|s| s.byte_end <= byte) {
                        tokens.next();
                    }
                    let kind = tokens
                        .peek()
                        .filter(|s| s.byte_start <= byte)
                        .map_or(vsr_syntax::HighlightKind::Plain, |s| s.kind);
                    let color = token_color(p, doc.language, kind, semantic_color);
                    let glyph = if ch.is_ascii_graphic() { ch } else { 'M' };
                    let start = glyph as usize * 2 * scale * scale;
                    for y in 0..scale * 2 {
                        for x in 0..scale {
                            let alpha = masks[start + y * scale + x];
                            image[(col * scale + x, row * 2 * scale + y)] =
                                color.gamma_multiply(alpha);
                        }
                    }
                }
                col += 1;
            }
        }
        image
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_map(
    ui: &Ui,
    id: Id,
    doc: &EditorDocument,
    p: &ThemePalette,
    rect: Rect,
    cell_width: f32,
    max_column: usize,
    scale: usize,
    tab_size: usize,
    page: f32,
    syntax: Option<&[HighlightSpan]>,
    semantic: &Highlights,
) -> Axis {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, p.editor_bg);
    let lines = doc.buffer.len_lines();
    let max = (lines - 1) as f32;
    let pitch = (scale as f32 * 2.0).min(rect.height() / (max + page));
    let height = lines as f32 * pitch;
    let side = ui.input(|i| i.max_texture_side);
    let cols = (((rect.width() - MINIMAP_H_PADDING) / cell_width).round() as usize)
        .min(max_column)
        .min(side / scale)
        .max(1);
    let rows = ((height / (scale as f32 * 2.0)).round() as usize)
        .min(lines)
        .min(side / (scale * 2))
        .max(1);
    // One cached texture per pane. Scrolling and blinking repaint one quad, never the source.
    let key = Id::new((
        (doc.id, doc.version, doc.language, syntax.is_some()),
        (cols, rows, scale, tab_size, ui.ctx().pixels_per_point().to_bits()),
        (p.revision, p.semantic_enabled, semantic.request_id),
    ));
    let texture = cached(ui, id, key, || {
        let raster = Raster { cols, rows, scale, tab_size };
        let masks = cached(
            ui,
            id.with("glyphs"),
            Id::new((scale, ui.ctx().pixels_per_point().to_bits())),
            || glyph_masks(ui, scale),
        );
        let image = raster.draw(doc, p, &masks, syntax, semantic);
        ui.ctx().load_texture("editor-minimap", image, TextureOptions::LINEAR)
    });
    let target = Rect::from_min_size(
        rect.left_top() + vec2(MINIMAP_H_PADDING * 0.5, 0.0),
        vec2(cols as f32 * cell_width, height),
    );
    painter.image(
        texture.id(),
        target,
        Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
        Color32::WHITE,
    );
    Axis::new(rect.top(), (max + page) * pitch, page, max, 4.0)
}

fn paint_markers(
    painter: &Painter,
    rect: Rect,
    doc: &EditorDocument,
    p: &ThemePalette,
    matches: &FindIndex,
    page: f32,
) {
    let lines = doc.buffer.len_lines();
    let pitch = rect.height() / ((lines - 1) as f32 + page);
    let mark = |line: usize, lane: usize, color: Color32| {
        let y = rect.top() + (line as f32 * pitch).floor();
        let x = rect.left() + 1.0 + lane as f32 * 4.0;
        painter.rect_filled(
            Rect::from_min_size(pos2(x, y), vec2(4., pitch.ceil().max(3.0))),
            0.,
            color,
        );
    };
    // Seek straight to the next pixel row for large diffs and frequent matches.
    let next = |line: usize| (((line as f32 * pitch).floor() + 1.0) / pitch).ceil() as usize;
    let mut from = 0;
    while let Some((&line, marker)) = doc.git_markers.range(from..).next() {
        let color = match marker {
            GitDiffMarker::Added => p.git_added,
            GitDiffMarker::Modified => p.git_modified,
            GitDiffMarker::Deleted => p.git_deleted,
        };
        if line >= lines {
            break;
        }
        mark(line, 0, color);
        from = next(line).max(line + 1);
    }
    let mut from = 0;
    while let Some((_, span)) = matches.at_or_after(from) {
        let line = doc.buffer.char_to_line(span.start);
        mark(line, 1, p.editor_find_match_bg);
        let end = next(line).max(line + 1);
        if end >= lines {
            break;
        }
        from = doc.buffer.line_to_char(end);
    }
    for diag in &doc.diagnostics {
        mark(diag.range.start.line, 2, p.diagnostic_color(diag.severity));
    }
    let y = rect.top() + (doc.cursor_position().line as f32 * pitch).floor();
    painter.rect_filled(
        Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), 2.)),
        0.,
        p.editor_cursor.gamma_multiply(0.8),
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    ui: &Ui,
    id: Id,
    doc: &mut EditorDocument,
    p: &ThemePalette,
    layout: &Layout,
    settings: &crate::folder_settings::Options,
    cell_width: f32,
    line_height: f32,
    text_left: f32,
    line_width: f32,
    matches: &FindIndex,
    syntax: Option<&[HighlightSpan]>,
    semantic: &Highlights,
) {
    let Layout { editor, map, ruler } = *layout;
    if ruler.height() <= 0.0 || ruler.width() <= 0.0 {
        return;
    }
    let page = (editor.height() / line_height).max(1.0);
    let max = (doc.buffer.len_lines() - 1) as f32;
    let first = doc.scroll.first_visible_line as f32;
    let mut scroll_to = None;

    if map.width() > MINIMAP_H_PADDING {
        let axis = paint_map(
            ui,
            id.with("map-texture"),
            doc,
            p,
            map,
            cell_width,
            settings.editor_minimap_max_column,
            settings.editor_minimap_scale.clamp(1, 4) as usize,
            doc.tab_size.max(1),
            page,
            syntax,
            semantic,
        );
        let resp = ui.interact(map, id.with("map"), Sense::click_and_drag());
        if settings.minimap_slider_always || resp.hovered() || resp.dragged() {
            let lens = Rect::from_min_size(
                pos2(map.left(), axis.pos(first)),
                vec2(map.width(), axis.thumb),
            );
            ui.painter_at(map).rect_filled(lens, 0., p.scrollbar_slider_bg.gamma_multiply(0.65));
        }
        scroll_to = axis.interact(ui, &resp, first, false);
    }

    let painter = ui.painter_at(ruler);
    painter.rect_filled(ruler, 0., p.editor_bg);
    painter.rect_filled(
        Rect::from_min_size(ruler.left_top(), vec2(1., ruler.height())),
        0.,
        p.border,
    );
    let opacity = if settings.vertical_scrollbar == Scrollbar::Auto
        || settings.horizontal_scrollbar == Scrollbar::Auto
    {
        auto_opacity(ui, id, doc, Rect::from_min_max(editor.min, ruler.max))
    } else {
        1.0
    };
    if max > 0.0 && settings.vertical_scrollbar != Scrollbar::Hidden {
        let axis = Axis::new(ruler.top(), ruler.height(), page, max, 20.0);
        let resp = ui.interact(ruler, id.with("vertical"), Sense::click_and_drag());
        let thumb = Rect::from_min_size(
            pos2(ruler.left(), axis.pos(first)),
            vec2(ruler.width(), axis.thumb),
        );
        paint_thumb(&painter, thumb, &resp, p, settings.vertical_scrollbar, opacity);
        if let Some(target) = axis.interact(ui, &resp, first, false) {
            scroll_to = Some(target);
        }
    }
    paint_markers(&painter, ruler, doc, p, matches, page);
    if let Some(target) = scroll_to {
        doc.scroll.first_visible_line = target.round() as usize;
        doc.scroll.offset_y = doc.scroll.first_visible_line as f32 * line_height;
        ui.ctx().request_repaint();
    }

    let width = editor.right() - text_left;
    let overflow = (line_width + 12.0 - width).max(doc.scroll.offset_x);
    if width > 0.0
        && overflow > 0.0
        && settings.horizontal_scrollbar != Scrollbar::Hidden
        && matches!(settings.editor_word_wrap, vsr_config::WordWrap::Off)
    {
        let track = Rect::from_min_max(
            pos2(text_left, editor.bottom() - HORIZONTAL),
            editor.right_bottom(),
        );
        let axis = Axis::new(track.left(), width, width, overflow, 24.0);
        let resp = ui.interact(track, id.with("horizontal"), Sense::click_and_drag());
        let thumb = Rect::from_min_size(
            pos2(axis.pos(doc.scroll.offset_x), track.top()),
            vec2(axis.thumb, HORIZONTAL),
        );
        paint_thumb(
            &ui.painter_at(editor),
            thumb,
            &resp,
            p,
            settings.horizontal_scrollbar,
            opacity,
        );
        if let Some(x) = axis.interact(ui, &resp, doc.scroll.offset_x, true) {
            doc.scroll.offset_x = x;
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_core::{DocumentId, LanguageId};

    #[test]
    fn scrollbar_reveal_is_local_to_a_pane_and_expires_after_keyboard_scrolling() {
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.animation_time = 0.);
        let mut doc = EditorDocument::from_text(
            DocumentId(7),
            None,
            LanguageId::Rust,
            &"fn main() {}\n".repeat(100),
        );
        let mut frame = |time, pos, line, x| {
            let mut result = [0_f32; 2];
            doc.scroll.first_visible_line = line;
            doc.scroll.offset_x = x;
            let input = egui::RawInput {
                time: Some(time),
                events: vec![egui::Event::PointerMoved(pos)],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for (pane, alpha) in result.iter_mut().enumerate() {
                        let bounds = Rect::from_min_size(
                            pos2(20. + pane as f32 * 400., 20.),
                            vec2(380., 400.),
                        );
                        *alpha = auto_opacity(ui, Id::new(pane), &doc, bounds);
                    }
                });
            });
            result
        };
        let outside = pos2(120., 600.);
        assert_eq!(frame(0., outside, 0, 0.), [0., 0.]);
        assert_eq!(frame(0.1, pos2(160., 130.), 0, 0.), [1., 0.]);
        assert_eq!(frame(0.2, pos2(620., 130.), 0, 0.), [0., 1.]);
        assert_eq!(frame(0.3, outside, 0, 0.), [0., 0.]);
        assert_eq!(frame(0.4, outside, 3, 0.), [1., 1.]);
        assert_eq!(frame(0.8, outside, 3, 0.), [1., 1.]);
        assert_eq!(frame(1., outside, 3, 0.), [0., 0.]);
        assert_eq!(frame(1.1, outside, 3, 24.), [1., 1.]);
        assert_eq!(frame(1.7, outside, 3, 24.), [0., 0.]);
    }

    #[test]
    fn scrollbar_hidden_tracks_do_not_capture_input_or_erase_minimap_slider() {
        let ctx = egui::Context::default();
        let palette = ThemePalette::from_theme(&vsr_config::ColorTheme::dark_modern());
        let layout = Layout::new(Rect::from_min_size(pos2(20., 20.), vec2(700., 500.)), 108.);
        let mut doc = EditorDocument::from_text(
            DocumentId(7),
            None,
            LanguageId::Rust,
            &"fn main() {}\n".repeat(1000),
        );
        let mut frame = |mode: Scrollbar, point: Option<egui::Pos2>, pressed: bool| {
            let mut settings =
                crate::folder_settings::Options::resolve(&vsr_config::Settings::default(), None);
            settings.horizontal_scrollbar = mode;
            settings.vertical_scrollbar = mode;
            settings.minimap_slider_always = true;
            let events = point
                .map(|pos| {
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]
                })
                .unwrap_or_default();
            let output = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_rect(
                        Rect::from_min_max(layout.editor.min, layout.ruler.max),
                        Sense::click_and_drag(),
                    );
                    paint(
                        ui,
                        Id::new("editor"),
                        &mut doc,
                        &palette,
                        &layout,
                        &settings,
                        0.8,
                        20.,
                        80.,
                        1800.,
                        &FindIndex::default(),
                        None,
                        &Highlights::default(),
                    );
                });
            });
            let mut thumbs = 0;
            let mut lens = false;
            for shape in output.shapes {
                if let egui::Shape::Rect(r) = shape.shape {
                    if r.fill == palette.scrollbar_slider_bg {
                        thumbs += 1;
                    }
                    if r.rect.width() == layout.map.width()
                        && r.fill == palette.scrollbar_slider_bg.gamma_multiply(0.65)
                    {
                        lens = true;
                    }
                }
            }
            assert!(lens);
            (doc.scroll.first_visible_line, doc.scroll.offset_x, thumbs)
        };
        assert_eq!(frame(Scrollbar::Visible, None, false), (0, 0., 2));
        assert_eq!(frame(Scrollbar::Hidden, None, false), (0, 0., 0));
        let vertical = layout.ruler.center();
        let horizontal = layout.editor.right_bottom() - vec2(80., 6.);
        for pos in [vertical, horizontal] {
            frame(Scrollbar::Hidden, Some(pos), true);
            assert_eq!(frame(Scrollbar::Hidden, Some(pos), false), (0, 0., 0));
        }
        frame(Scrollbar::Visible, None, false);
        frame(Scrollbar::Visible, Some(vertical), true);
        assert!(frame(Scrollbar::Visible, Some(vertical), false).0 > 0);
        frame(Scrollbar::Visible, Some(horizontal), true);
        assert!(frame(Scrollbar::Visible, Some(horizontal), false).1 > 0.);
    }

    #[test]
    fn overview_ruler_stays_outside_content_with_or_without_map() {
        let bounds = Rect::from_min_size(pos2(40., 20.), vec2(700., 600.));
        for width in [0., 48., 113., 320.] {
            let layout = Layout::new(bounds, width);
            assert_eq!(layout.editor.right(), layout.map.left());
            assert_eq!(layout.map.width(), width);
            assert_eq!(layout.map.right(), layout.ruler.left());
            assert_eq!(layout.ruler.width(), VERTICAL);
            assert_eq!(layout.ruler.right_bottom(), bounds.right_bottom());
        }
    }

    #[test]
    fn thumb_grab_round_trips_at_both_ends_even_with_minimum_size() {
        for max in [10., 200., 100_000.] {
            let axis = Axis::new(67., 520., 32., max, 20.);
            assert!(axis.thumb >= 20.);
            for first in [0., max * 0.6, max] {
                let grab = axis.thumb * 0.2;
                let dragged = axis.value(axis.pos(first) + grab, grab);
                assert!((dragged - first).abs() < 0.02);
            }
            assert_eq!(axis.value(-100., 1.), 0.);
            assert_eq!(axis.value(900., 1.), max);
        }
    }

    #[test]
    fn sample_includes_last_line_and_keeps_single_line_at_top() {
        assert_eq!(sample_line(0, 1, 1), 0);
        assert_eq!(sample_line(0, 201, 100_000), 0);
        assert_eq!(sample_line(200, 201, 100_000), 99_999);
        for row in 0..32 {
            assert_eq!(sample_line(row, 32, 32), row);
        }
    }

    #[test]
    fn minimap_click_and_ruler_drag_reuse_the_same_texture() {
        let ctx = egui::Context::default();
        let mut doc = EditorDocument::from_text(
            DocumentId(7),
            None,
            LanguageId::Rust,
            &"fn main() {}\n".repeat(1000),
        );
        let palette = ThemePalette::from_theme(&vsr_config::ColorTheme::dark_modern());
        let layout = Layout::new(Rect::from_min_size(pos2(20., 20.), vec2(700., 500.)), 108.);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput { events, ..Default::default() };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_rect(
                        Rect::from_min_max(layout.editor.min, layout.ruler.max),
                        Sense::click_and_drag(),
                    );
                    paint(
                        ui,
                        Id::new("editor"),
                        &mut doc,
                        &palette,
                        &layout,
                        &crate::folder_settings::Options::resolve(
                            &vsr_config::Settings::default(),
                            None,
                        ),
                        0.8,
                        20.,
                        80.,
                        300.,
                        &FindIndex::default(),
                        None,
                        &Highlights::default(),
                    );
                });
            });
            let uploaded =
                output.textures_delta.set.iter().any(|(id, _)| *id != egui::TextureId::default());
            (doc.scroll.first_visible_line, uploaded)
        };
        assert_eq!(frame(vec![]), (0, true));
        let map = layout.map.center();
        frame(vec![egui::Event::PointerMoved(map), button(map, true)]);
        let (first, uploaded) = frame(vec![button(map, false)]);
        assert!((499..=501).contains(&first));
        assert!(!uploaded);
        let thumb = layout.ruler.center();
        frame(vec![egui::Event::PointerMoved(thumb), button(thumb, true)]);
        let (last, uploaded) = frame(vec![egui::Event::PointerMoved(layout.ruler.center_bottom())]);
        assert_eq!(last, 1000);
        assert!(!uploaded);
    }

    #[test]
    fn miniature_keeps_syntax_colours_whitespace_and_character_columns() {
        let _ = egui::Context::default().run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let doc = EditorDocument::from_text(
                    DocumentId(3),
                    None,
                    LanguageId::Rust,
                    "\tfn α()\n// hello",
                );
                let palette = ThemePalette::from_theme(&vsr_config::ColorTheme::dark_modern());
                let masks = glyph_masks(ui, 1);
                let text = doc.buffer.text();
                let syntax = vsr_syntax::SyntaxHighlighter::new().highlight_range(
                    doc.language,
                    &text,
                    0,
                    text.len(),
                );
                let image = Raster { cols: 12, rows: 2, tab_size: 4, scale: 1 }.draw(
                    &doc,
                    &palette,
                    &masks,
                    Some(&syntax),
                    &Highlights::default(),
                );
                assert_eq!(image.size, [12, 4]);
                let ink = |x, y| {
                    [image[(x, y)], image[(x, y + 1)]]
                        .into_iter()
                        .max_by_key(Color32::a)
                        .expect("two pixels")
                };
                assert_eq!(ink(3, 0).a(), 0);
                let keyword = ink(4, 0);
                assert!(keyword.b() > keyword.r());
                assert_eq!(ink(6, 0).a(), 0);
                assert!(ink(7, 0).a() > 0);
                assert!(ink(8, 0).a() > 0);
                assert!(ink(9, 0).a() > 0);
                assert_eq!(ink(10, 0).a(), 0);
                let comment = ink(3, 2);
                assert!(comment.g() > comment.b());
            });
        });
    }
}
