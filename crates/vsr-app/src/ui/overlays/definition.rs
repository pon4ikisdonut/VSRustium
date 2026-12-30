use egui::{text::LayoutJob, Context, FontId, Id, Key, RichText, ScrollArea, TextFormat, Ui};
use vsr_lsp::client::Navigation;

use super::{quick_input, VsrAppState};
use crate::state::definition::Preview;
use crate::theme::ThemePalette;
use crate::ui::review;

const ROW: f32 = 26.;
const CODE_LINE: f32 = 21.;
const FONT: f32 = 14.;

pub(super) fn show(state: &mut VsrAppState, ctx: &Context) {
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        state.definition_picker = None;
        return;
    }
    state.poll_definition();
    let Some(picker) = &state.definition_picker else { return };
    let p = &state.palette;
    let screen = ctx.screen_rect();
    let width = (screen.width() - 48.).clamp(80., 860.);
    let height = (screen.height() - 128.).clamp(64., 360.);
    let count = picker.targets.len();
    let list_height = if count > 1 { (height * 0.4).min(count as f32 * ROW) } else { 0. };
    let index =
        quick_input::navigation(ctx, (list_height / ROW).max(1.) as usize)(picker.selected, count);
    let mut selected = index;
    let mut close = false;
    let can_open = picker.error.is_none()
        && (picker.rust_root.is_none() || (index == picker.selected && picker.preview.is_some()));
    let mut open =
        count != 0 && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
    let frame = egui::Frame::window(&ctx.style())
        .fill(p.editor_bg)
        .stroke(egui::Stroke::new(1.0_f32, p.focus_border))
        .inner_margin(10);
    let dialog = egui::Modal::new(Id::new("peek-definition")).frame(frame).show(ctx, |ui| {
        ui.set_width(width);
        ui.horizontal(|ui| {
            ui.strong(if picker.rust_root.is_some() {
                "Rust references"
            } else {
                match picker.kind {
                    Navigation::Definition => "Peek Definition",
                    Navigation::Implementation => "Peek Implementations",
                    Navigation::TypeDefinition => "Peek Type Definition",
                }
            });
            if count > 1 || picker.truncated {
                let more = if picker.truncated { "+" } else { "" };
                ui.weak(format!("{} / {count}{more}", index + 1));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.button("Close").on_hover_text("Escape").clicked();
                if count > 0 {
                    open |= ui
                        .add_enabled(can_open, egui::Button::new("Open"))
                        .on_hover_text("Enter")
                        .clicked();
                }
                if width > 540. {
                    ui.weak(if count > 1 {
                        "↑ ↓ Select     Enter Open     Esc Close"
                    } else {
                        "Enter Open     Esc Close"
                    });
                }
            });
        });
        ui.separator();
        if let Some(root) = &picker.rust_root {
            let root = review::text(&root.to_string_lossy()).into_owned();
            ui.add(egui::Label::new(format!("Folder  {root}")).truncate()).on_hover_text(root);
        }
        if count == 0 {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(match picker.kind {
                    Navigation::Definition => "Finding definitions…",
                    Navigation::Implementation => "Finding implementations…",
                    Navigation::TypeDefinition => "Finding type definitions…",
                });
            });
            return;
        }
        if count > 1 {
            ScrollArea::vertical()
                .id_salt(("definition-targets", picker.request))
                .min_scrolled_height(ROW)
                .max_height(list_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (i, target) in picker.targets.iter().enumerate() {
                        let label = review::text(&target.label);
                        let text = format!(
                            "{}   ·   Ln {}",
                            label,
                            target.range.start.line.saturating_add(1)
                        );
                        let row = ui
                            .add(
                                egui::Button::new(RichText::new(text).monospace().size(12.))
                                    .min_size(egui::vec2(ui.available_width(), 22.))
                                    .frame(false)
                                    .selected(i == index)
                                    .truncate(),
                            )
                            .on_hover_text(label.as_ref());
                        if index != picker.selected && i == index {
                            row.scroll_to_me(None);
                        }
                        if row.clicked() {
                            selected = i;
                        }
                        if row.double_clicked() {
                            selected = i;
                            open = true;
                        }
                    }
                });
            ui.separator();
        }
        let target = &picker.targets[index];
        let preview = picker.preview.as_ref().filter(|_| selected == picker.selected);
        ui.horizontal(|ui| {
            if p.file_icons.visible() {
                let (icon, _) = ui.allocate_exact_size(egui::vec2(18., 20.), egui::Sense::hover());
                p.file_icons.paint(ui.painter(), icon.center(), &target.path, 16., p.editor_fg);
            }
            if let Some(view) = preview {
                if view.dirty {
                    ui.colored_label(p.tab_modified_dot, "● Unsaved");
                }
                ui.weak(format!(
                    "Ln {}, Col {}",
                    view.position.line + 1,
                    view.position.character + 1
                ));
            }
            let label = review::text(&target.label);
            ui.add(egui::Label::new(RichText::new(label.as_ref()).color(p.editor_fg)).truncate())
                .on_hover_text(label.as_ref());
        });
        ui.add_space(3.);
        let available = (height - list_height).max(CODE_LINE);
        if let Some(preview) = preview {
            let anchor = Id::new("peek-definition-anchor");
            let first_view = ui.data_mut(|data| {
                let old = data.get_temp::<(u64, usize)>(anchor);
                data.insert_temp(anchor, (picker.request, index));
                old != Some((picker.request, index))
            });
            ScrollArea::both()
                .id_salt(("definition-code", picker.request, index))
                .min_scrolled_height(CODE_LINE)
                .max_height(available)
                .auto_shrink([false, true])
                .show(ui, |ui| code(ui, p, preview, first_view));
        } else if let Some(error) = &picker.error {
            ui.colored_label(p.error_fg, review::text(error).as_ref());
        } else {
            ui.allocate_ui(egui::vec2(width, available.min(CODE_LINE * 8.)), |ui| {
                ui.centered_and_justified(|ui| {
                    ui.spinner();
                });
            });
        }
    });
    if close || dialog.should_close() {
        state.definition_picker = None;
    } else if selected != picker.selected || (open && can_open) {
        state.select_definition(selected, open);
    }
}

fn code(ui: &mut Ui, p: &ThemePalette, preview: &Preview, first_view: bool) {
    let font = FontId::monospace(FONT);
    ui.spacing_mut().item_spacing.y = 0.;
    let mut offset = 0;
    for (line, text) in &preview.lines {
        let active = *line == preview.position.line;
        let marker = if active { "›" } else { " " };
        let gutter = format!("{marker} {:>4}   ", line + 1);
        let mut job = LayoutJob::default();
        let number = if active { p.editor_line_number_active_fg } else { p.editor_line_number_fg };
        job.append(&gutter, 0., TextFormat::simple(font.clone(), number));
        let end = offset + text.len();
        let mut cursor = offset;
        let start = preview.spans.partition_point(|s| s.byte_end <= offset);
        for span in preview.spans[start..].iter().take_while(|s| s.byte_start < end) {
            let left = span.byte_start.max(offset);
            let right = span.byte_end.min(end);
            if cursor < left {
                job.append(
                    &text[cursor - offset..left - offset],
                    0.,
                    TextFormat::simple(font.clone(), p.editor_fg),
                );
            }
            let mut style = TextFormat::simple(font.clone(), p.highlight_color(span.kind));
            if active && (left..right).contains(&(offset + preview.prefix.len())) {
                style.background = p.editor_selection_bg;
                style.underline = egui::Stroke::new(1.0_f32, p.focus_border);
            }
            job.append(&text[left - offset..right - offset], 0., style);
            cursor = right;
        }
        if cursor < end {
            job.append(&text[cursor - offset..], 0., TextFormat::simple(font.clone(), p.editor_fg));
        }
        offset = end + 1;
        let galley = ui.fonts(|f| f.layout_job(job));
        let size = egui::vec2(galley.size().x, CODE_LINE.max(galley.size().y));
        let (row, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        if active {
            let strip = egui::Rect::from_x_y_ranges(ui.clip_rect().x_range(), row.y_range());
            ui.painter().rect_filled(strip, 0., p.editor_line_highlight_bg);
            if first_view {
                // Both the gutter and the code use this very galley. Include
                // clipped tabs and wide glyphs in the one-shot scroll target.
                let anchor = gutter.chars().count() + preview.prefix.chars().count();
                let x = galley.pos_from_ccursor(egui::text::CCursor::new(anchor)).left();
                let point = egui::pos2(row.left() + x, row.center().y);
                ui.scroll_to_rect(
                    egui::Rect::from_center_size(point, egui::vec2(16., CODE_LINE)),
                    Some(egui::Align::Center),
                );
            }
        }
        let origin = egui::pos2(row.left(), row.center().y - galley.size().y / 2.);
        ui.painter().galley(origin, galley, p.editor_fg);
    }
}
