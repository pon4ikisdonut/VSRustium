//! Position completion results at the caret in the current editor pane.
//! The rows used for text and pointer hits also account for folding and wrap.
use super::{overview, rows, TabContent, VsrAppState};
use crate::folder_settings::Options;
use crate::theme::hex_to_color32;
use crate::ui::{icons, review};
use egui::{pos2, vec2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui};
use vsr_editor::EditorDocument;
use vsr_lsp::{LspCompletionEdit, LspCompletionItem};

fn anchor(
    doc: &EditorDocument,
    rows: &[rows::Row],
    geo: rows::Geometry,
    tab_size: usize,
) -> Option<Pos2> {
    let pos = doc.cursor_position();
    let (screen, row) =
        rows.iter().enumerate().find(|(_, r)| r.line == pos.line && r.owns(pos.character))?;
    let x = geo.editor.left() + geo.gutter + 6. - doc.scroll.offset_x;
    if x + (pos.character - row.start) as f32 * geo.cell > geo.editor.right() {
        return None;
    }
    let line = doc.buffer.line_slice(pos.line)?;
    let cells = line
        .slice(row.start..pos.character)
        .chars()
        .fold(0, |col, ch| col + rows::cell_width(ch, col, tab_size));
    let x = x + cells as f32 * geo.cell;
    (x >= geo.editor.left() + geo.gutter && x <= geo.editor.right())
        .then_some(pos2(x, geo.editor.top() + screen as f32 * geo.line_height))
}

#[derive(Clone, Copy)]
struct Layout {
    rect: Rect,
    row: f32,
    footer: bool,
}

impl Layout {
    fn new(bounds: Rect, caret: Pos2, line: f32, count: usize, dual: bool) -> Option<Self> {
        const MARGINS: f32 = 4.;
        if !bounds.contains(caret) || bounds.width() < 96. || count == 0 {
            return None;
        }
        let width = bounds.width().min(430.);
        let row = line.clamp(20., 42.);
        let above = caret.y - bounds.top();
        let below = bounds.bottom() - caret.y - line;
        let footer = dual && width >= 158. && above.max(below) >= MARGINS + row * 2.;
        let wanted = MARGINS + (count.min(10) + usize::from(footer)) as f32 * row;
        let up = below < wanted && above > below;
        let available = if up { above } else { below };
        let height = wanted.min(available);
        if height < MARGINS + row {
            return None;
        }
        let x = caret.x.clamp(bounds.left(), (bounds.right() - width).max(bounds.left()));
        let y = if up { caret.y - height } else { caret.y + line };
        Some(Self { rect: Rect::from_min_size(pos2(x, y), vec2(width, height)), row, footer })
    }
}

// CompletionItemKind is numbered differently from DocumentSymbol.kind.
fn glyph(kind: Option<u32>) -> char {
    match kind {
        Some(2..=4) => '\u{ea8c}',
        Some(5) => '\u{eb5f}',
        Some(6) => '\u{ea88}',
        Some(7) => '\u{eb5b}',
        Some(8) => '\u{eb61}',
        Some(10) => '\u{eb65}',
        Some(13 | 20) => '\u{ea95}',
        Some(21) => '\u{eb5d}',
        Some(22) => '\u{ea91}',
        _ => '\u{ea8b}',
    }
}

fn label(ui: &Ui, value: &str, rect: Rect, font: FontId, color: Color32) -> f32 {
    if rect.width() < 5. {
        return rect.left();
    }
    let mut job =
        egui::text::LayoutJob::simple_singleline(review::text(value).into_owned(), font, color);
    job.wrap.max_width = rect.width();
    job.wrap.max_rows = 1;
    let galley = ui.painter().layout_job(job);
    let start = rect.left_center() - vec2(0., galley.size().y * 0.5);
    let end = start.x + galley.size().x;
    ui.painter_at(rect).galley(start, galley, color);
    end
}

struct Colors {
    bg: Color32,
    border: Color32,
    fg: Color32,
    detail: Color32,
    hover: Color32,
    selected: Color32,
    focused: Color32,
}

impl Colors {
    fn new(state: &VsrAppState) -> Self {
        let p = &state.palette;
        let color = |key: &str, fallback| {
            state.theme.raw_colors.get(key).map_or(fallback, |hex| hex_to_color32(hex, fallback))
        };
        Self {
            bg: color("editorSuggestWidget.background", p.side_bar_bg),
            border: color("editorSuggestWidget.border", p.border),
            fg: color("editorSuggestWidget.foreground", p.foreground),
            detail: p.muted_fg,
            hover: p.list_hover_bg,
            selected: color("editorSuggestWidget.selectedBackground", p.list_active_selection_bg),
            focused: color("editorSuggestWidget.selectedForeground", p.list_active_selection_fg),
        }
    }

    fn item(
        &self,
        ui: &mut Ui,
        item: &LspCompletionItem,
        height: f32,
        selected: bool,
        font: &FontId,
    ) -> egui::Response {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
        if ui.is_rect_visible(rect) {
            let fg = if selected { self.focused } else { self.fg };
            if selected || response.hovered() {
                ui.painter().rect_filled(
                    rect,
                    2.,
                    if selected { self.selected } else { self.hover },
                );
            }
            icons::codicon(
                ui.painter(),
                rect.left_center() + vec2(11., 0.),
                glyph(item.kind),
                16.,
                fg,
            );
            let mut text = rect.shrink2(vec2(6., 0.));
            text.min.x += 16.;
            let end = label(ui, &item.label, text, font.clone(), fg);
            text.min.x = end + 14.;
            if let Some(detail) = item
                .detail
                .as_deref()
                .filter(|s| !s.is_empty() && *s != item.label && text.width() >= 40.)
            {
                label(
                    ui,
                    detail,
                    text,
                    FontId::proportional((font.size - 1.).max(11.)),
                    if selected { fg } else { self.detail },
                );
            }
        }
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }
}

pub(super) fn show(
    state: &mut VsrAppState,
    ui: &mut Ui,
    tab: usize,
    geo: rows::Geometry,
    first_line: usize,
    resource: &Options,
) -> bool {
    if !state.completion_current() {
        state.completion_popup = Default::default();
        return false;
    }
    let count = state.completion_popup.items.len();
    let selected = state.completion_popup.selected.min(count.saturating_sub(1));
    state.completion_popup.selected = selected;
    let dual = matches!(&state.completion_popup.items[selected].text_edit,
        Some(LspCompletionEdit::InsertReplace {insert, replace, ..}) if insert != replace);
    let TabContent::Editor(doc) = &mut state.tabs[tab].content else {
        return false;
    };
    let pane = ui.id().with("editor-pane");
    let mut view = rows::View::new(ui, pane, &state.runtime, doc, geo, first_line);
    view.pin(ui, pane, &mut state.highlighter, doc, resource, geo);
    let mut bounds = geo.editor.intersect(ui.clip_rect());
    bounds.min.y =
        bounds.min.y.max(geo.editor.top() + view.headers().len() as f32 * geo.line_height);
    if geo.wrap_cols == usize::MAX {
        bounds.max.y -= overview::HORIZONTAL;
    }
    let Some(layout) = anchor(doc, &view.rows, geo, resource.editor_tab_size.max(1))
        .and_then(|pos| Layout::new(bounds, pos, geo.line_height, count, dual))
    else {
        // Never allow Enter to accept a suggestion after scrolling it out of view.
        state.completion_popup = Default::default();
        return false;
    };

    let request = state.completion_popup.source.as_ref().map(|s| s.request_id);
    let slot = ui.id().with("lsp_completion_selection");
    let previous = ui.data_mut(|data| {
        let last = data.get_temp::<(Option<u64>, usize)>(slot);
        data.insert_temp(slot, (request, selected));
        last
    });
    let colors = Colors::new(state);
    let font = FontId::monospace(resource.editor_font_size.clamp(11., 26.));
    let mut accept = None;
    egui::Area::new(ui.id().with("lsp_completion_popup"))
        .fixed_pos(layout.rect.min)
        .default_size(layout.rect.size())
        .constrain(false)
        .fade_in(false)
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            ui.set_clip_rect(layout.rect);
            ui.set_min_size(layout.rect.size());
            ui.painter().rect_filled(layout.rect, 3., colors.bg);
            ui.painter().rect_stroke(
                layout.rect,
                3.,
                Stroke::new(1.0_f32, colors.border),
                egui::StrokeKind::Inside,
            );
            let mut list = layout.rect.shrink(2.);
            if layout.footer {
                list.max.y -= layout.row;
                let tip = Rect::from_min_size(list.left_bottom(), vec2(list.width(), layout.row))
                    .shrink2(vec2(6., 0.));
                ui.painter().hline(tip.x_range(), tip.top(), Stroke::new(1.0_f32, colors.border));
                let hint = if tip.width() > 240. {
                    "Enter inserts · Shift+Enter replaces"
                } else {
                    "Shift+Enter replaces"
                };
                label(ui, hint, tip, FontId::proportional(12.), colors.fg);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
                ui.set_clip_rect(list);
                ui.spacing_mut().item_spacing.y = 0.;
                let mut scroll = egui::ScrollArea::vertical()
                    .max_height(list.height())
                    .min_scrolled_height(0.)
                    .animated(false);
                if previous.is_none_or(|(id, _)| id != request) {
                    scroll = scroll.vertical_scroll_offset(0.);
                }
                scroll.show(ui, |ui| {
                    for (idx, item) in state.completion_popup.items.iter().enumerate() {
                        let response = colors.item(ui, item, layout.row, idx == selected, &font);
                        if idx == selected && previous != Some((request, selected)) {
                            response.scroll_to_me(None);
                        }
                        if response.clicked() {
                            accept = Some(idx);
                        }
                    }
                });
            });
        });
    accept.is_some_and(|index| state.accept_completion(index, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Modifiers, PointerButton, RawInput};
    use vsr_core::{DocumentId, Position};

    #[test]
    fn completion_anchor_uses_visible_rows_tab_stops_and_scroll() {
        let mut doc = EditorDocument::from_bytes(
            DocumentId(7),
            None,
            "fn f() {\n hidden\n}\nabcdef\t雪b".as_bytes(),
        );
        doc.set_cursor_position(Position::new(3, 8));
        let geo = rows::Geometry {
            editor: Rect::from_min_size(pos2(20., 40.), vec2(460., 310.)),
            gutter: 50.,
            line_height: 20.,
            cell: 8.,
            wrap_cols: 6,
        };
        let visible = [
            rows::Row { line: 0, start: 0, end: 8, last: true },
            rows::Row { line: 3, start: 0, end: 6, last: false },
            rows::Row { line: 3, start: 6, end: 9, last: true },
        ];
        assert_eq!(anchor(&doc, &visible, geo, 4), Some(pos2(116., 80.)));
        doc.scroll.offset_x = 24.;
        assert_eq!(anchor(&doc, &visible, geo, 4), Some(pos2(92., 80.)));
        assert_eq!(anchor(&doc, &visible[..2], geo, 4), None);
        doc.scroll.offset_x = 80.;
        assert_eq!(anchor(&doc, &visible, geo, 4), None);
        doc.scroll.offset_x = 0.;
        doc.set_cursor_position(Position::new(3, 6));
        assert_eq!(anchor(&doc, &visible, geo, 4), Some(pos2(76., 80.)));
    }

    #[test]
    fn completion_bounds_keep_the_caret_clear_and_fit_in_its_own_group() {
        let area = Rect::from_min_size(pos2(580., 70.), vec2(263., 300.));
        for n in [1, 3, 40] {
            for y in [70., 120., 200., 311., 350.] {
                let caret = pos2(830., y);
                let layout = Layout::new(area, caret, 20., n, true).unwrap();
                assert!(area.contains_rect(layout.rect));
                assert!(layout.rect.bottom() <= y || layout.rect.top() >= y + 20.);
                assert!(layout.footer);
            }
        }
        assert!(Layout::new(area, pos2(631., 55.), 20., 4, false).is_none());
        assert!(
            Layout::new(area.shrink2(vec2(0., 135.)), pos2(636., 210.), 20., 1, false).is_none()
        );
    }

    #[test]
    fn completion_clicked_detail_uses_the_same_row_and_preserves_a_single_undo(
    ) -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        state.new_untitled_tab();
        state.editor_focused = true;
        state.active_doc_mut().unwrap().insert_text("    or");
        let frame = |state: &mut VsrAppState, events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(850., 400.))),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| super::super::show(state, ui, 0, true));
            })
        };
        let _ = frame(&mut state, vec![]);
        state.completion_popup.items = LspCompletionItem::list_from_json(&serde_json::json!([
            {"kind":3,"label":"origin","detail":"function"},
            {"kind":6,"label":"orbitRadius","detail":"int\u{202e}"}
        ]));
        state.completion_popup.open = true;
        let _ = frame(&mut state, vec![]);
        let before = frame(&mut state, vec![]);
        let find = |s: &str| {
            before
                .shapes
                .iter()
                .find_map(|painted| {
                    let egui::Shape::Text(t) = &painted.shape else { return None };
                    (t.galley.text() == s)
                        .then(|| t.visual_bounding_rect().intersect(painted.clip_rect))
                })
                .expect("visible row")
        };
        let name = find("orbitRadius");
        let detail = find("int\\u{202e}");
        assert!(name.is_positive() && detail.is_positive() && detail.left() > name.right());
        let pos = detail.center();
        let _ = frame(&mut state, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let _ = frame(
                &mut state,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
        assert!(!state.completion_popup.open);
        let doc = state.active_doc_mut().unwrap();
        assert_eq!(doc.buffer.text(), "    orbitRadius");
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), "    or");
        Ok(())
    }
}
