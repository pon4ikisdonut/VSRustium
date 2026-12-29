use egui::{Context, Id, Key, RichText, ScrollArea};

use super::{quick_input, VsrAppState};

pub(super) fn show(state: &mut VsrAppState, ctx: &Context) {
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
        state.definition_picker = None;
        return;
    }
    state.poll_definition();
    let Some(picker) = &state.definition_picker else { return };
    let p = &state.palette;
    let screen = ctx.screen_rect();
    let width = (screen.width() - 48.).clamp(80., 740.);
    let height = (screen.height() - 122.).clamp(64., 360.);
    let count = picker.targets.len();
    let list_height = (height * 0.4).min(count as f32 * 26.).max(24.);
    let index =
        quick_input::navigation(ctx, (list_height / 26.).max(1.) as usize)(picker.selected, count);
    let mut selected = index;
    let mut close = false;
    let mut open =
        count != 0 && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
    let dialog = egui::Modal::new(Id::new("peek-definition")).show(ctx, |ui| {
        ui.set_width(width);
        ui.horizontal(|ui| {
            ui.strong("Peek Definition");
            if count > 0 {
                let more = if picker.truncated { "+" } else { "" };
                ui.weak(format!("{} / {count}{more}", index + 1));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.button("Close").clicked();
                if width > 380. {
                    ui.weak("↑ ↓ Select    Enter Open    Esc Close");
                }
            });
        });
        ui.separator();
        if count == 0 {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Finding definitions…");
            });
            return;
        }
        ScrollArea::vertical()
            .id_salt(("definition-targets", picker.request))
            .max_height(list_height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (i, target) in picker.targets.iter().enumerate() {
                    let name = target.path.file_name().unwrap_or_default().to_string_lossy();
                    let mut text =
                        format!("{} · {}", name, target.range.start.line.saturating_add(1));
                    if name != target.label {
                        text.push_str("    ");
                        text.push_str(&target.label);
                    }
                    let row = ui
                        .add_sized(
                            [ui.available_width(), 22.],
                            egui::Button::new(RichText::new(text).monospace().size(12.))
                                .frame(false)
                                .selected(i == index)
                                .truncate(),
                        )
                        .on_hover_text(&target.label);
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
        let remaining = (height - list_height).max(38.);
        ui.allocate_ui(egui::vec2(width, remaining), |ui| {
            ui.set_min_height(remaining);
            if selected != picker.selected {
                ui.spinner();
            } else if let Some(error) = &picker.error {
                ui.colored_label(p.error_fg, error);
            } else if let Some(preview) = &picker.preview {
                let anchor = Id::new("peek-definition-anchor");
                let first_view = ui.data_mut(|data| {
                    let old = data.get_temp::<(u64, usize)>(anchor);
                    data.insert_temp(anchor, (picker.request, index));
                    old != Some((picker.request, index))
                });
                let suffix = if preview.dirty { "   • Unsaved" } else { "" };
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "Ln {}, Col {}{suffix}    {}",
                            preview.position.line + 1,
                            preview.position.character + 1,
                            picker.targets[index].label,
                        ))
                        .size(12.)
                        .color(p.muted_fg),
                    )
                    .truncate(),
                );
                ScrollArea::both()
                    .id_salt(("definition-code", picker.request, index))
                    .max_height((remaining - 22.).max(18.))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.;
                        for (line, text) in &preview.lines {
                            let selected = *line == preview.position.line;
                            let marker = if selected { "›" } else { " " };
                            let gutter = format!("{marker} {:>4}   ", line + 1);
                            let mut code = RichText::new(format!("{gutter}{text}"))
                                .monospace()
                                .size(13.)
                                .color(p.foreground);
                            if selected {
                                code = code
                                    .color(p.list_active_selection_fg)
                                    .background_color(p.list_active_selection_bg)
                                    .strong();
                            }
                            let response =
                                ui.add(egui::Label::new(code).extend().selectable(false));
                            if selected && first_view {
                                // Anchor near the definition, even on a narrow
                                // screen. Do not recenter on subsequent frames.
                                let before = ui.painter().layout_no_wrap(
                                    format!("{gutter}{}", preview.prefix),
                                    egui::FontId::monospace(13.),
                                    p.list_active_selection_fg,
                                );
                                let x = (response.rect.left() + before.size().x)
                                    .min(response.rect.right());
                                let spot = egui::pos2(x, response.rect.center().y);
                                ui.scroll_to_rect(
                                    egui::Rect::from_center_size(spot, egui::vec2(12., 18.)),
                                    Some(egui::Align::Center),
                                );
                            }
                        }
                    });
            } else {
                ui.spinner();
            }
        });
    });
    if close || dialog.should_close() {
        state.definition_picker = None;
    } else if selected != picker.selected || (open && picker.error.is_none()) {
        state.select_definition(selected, open);
    }
}
