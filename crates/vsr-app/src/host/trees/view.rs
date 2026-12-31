//! Native controls only. Expanding a row never invokes its command.
use super::*;
use crate::state::ActivityView;
use egui::{pos2, vec2, Label, Layout, Rect, RichText, ScrollArea, Sense, Ui, UiBuilder};

pub(crate) fn show(state: &mut VsrAppState, ui: &mut Ui) {
    ui.visuals_mut().override_text_color = Some(state.palette.side_bar_fg);
    egui::Frame::new().inner_margin(egui::Margin::symmetric(7, 6)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("EXTENSION VIEWS").size(11.0));
            if state.host.process.is_some() {
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Stop").on_hover_text("Stop Extension Host").clicked() {
                        crate::actions::execute_command(state, ui.ctx(), "extensions.stopLocal");
                    }
                    if adapters::busy(state) || state.host.trees.due.is_some() {
                        ui.add(egui::Spinner::new().size(12.))
                            .on_hover_text("Updating extension views");
                    }
                });
            }
        });
        if state.host.trees.count() == 0 {
            ui.label("No active extension views.");
            if ui.button("Show Extensions").clicked() {
                state.active_view = ActivityView::Extensions;
            }
            return;
        }
        if let Some(path) = &state.host.source {
            let name = state.host.owner.as_deref().or_else(|| path.file_name()?.to_str());
            ui.add(Label::new(RichText::new(name.unwrap_or("Local extension")).weak()).truncate())
                .on_hover_text(path.display().to_string());
        }
        if state.host.trees.review.is_some() {
            review(state, ui);
            return;
        }
        let busy = adapters::busy(state) || !visible(state);
        ui.add_enabled_ui(!busy, |ui| controls(state, ui));
        if let Some(message) = &state.host.trees.error {
            ScrollArea::vertical().id_salt("view-error").show(ui, |ui| {
                ui.colored_label(state.palette.error_fg, message);
            });
        } else if state.host.trees.page.is_some() {
            let enabled = !adapters::busy(state) && visible(state);
            ui.add_enabled_ui(enabled, |ui| rows(state, ui));
        }
    });
}

fn controls(state: &mut VsrAppState, ui: &mut Ui) {
    let views = &state.host.trees;
    let mut chosen = views.selected;
    let mut refresh = false;
    ui.horizontal(|ui| {
        let title = views.current().map_or("Choose a view", |p| p.title.as_str());
        egui::ComboBox::from_id_salt("extension-view")
            .selected_text(title)
            .truncate()
            .width((ui.available_width() - 68.).max(40.))
            .show_ui(ui, |ui| {
                for p in &views.catalog.items {
                    ui.selectable_value(&mut chosen, Some(p.serial), &p.title).on_hover_text(&p.id);
                }
            })
            .response
            .on_hover_text(title);
        refresh = ui.add_enabled(chosen.is_some(), egui::Button::new("Refresh")).clicked();
    });
    if chosen != views.selected {
        state.host.trees.select(chosen);
    }
    if !ui.is_enabled() {
        return;
    }
    if refresh {
        state.host.trees.interrupted = 0;
    }
    if let Some(due) = state.host.trees.due {
        let delay = due.saturating_duration_since(Instant::now());
        if delay.is_zero() {
            refresh = true;
        } else {
            ui.ctx().request_repaint_after(delay);
        }
    }
    if refresh {
        if let Err(err) = read(state, None) {
            state.host.trees.due = None;
            state.host.trees.error = Some(err.to_string());
        }
    }
}

fn review(state: &mut VsrAppState, ui: &mut Ui) {
    let views = &state.host.trees;
    let review = views.review.as_ref().unwrap();
    let command = &review.command;
    let mut run = false;
    let mut cancel = ui.input(|input| input.key_pressed(egui::Key::Escape));
    ScrollArea::vertical().id_salt("review-tree-command").show(ui, |ui| {
        ui.separator();
        ui.strong("Run extension command?");
        if let Some(row) = views.page.as_ref().and_then(|page| page.rows.get(review.index)) {
            ui.add(Label::new(&row.label).truncate()).on_hover_text(&row.label);
        }
        ui.label(&command.title);
        ui.add(Label::new(RichText::new(&command.id).monospace()).wrap());
        ui.label(format!("Arguments from extension: {}", command.count));
        if state.host.marker_folder.is_some() {
            ui.label("The extension runs with your permissions. This command receives only the approved folder, without editor text.");
        } else {
            ui.label("The approved extension can run code, read the active editor including unsaved text and edit this document.");
        }
        ui.horizontal_wrapped(|ui| {
            cancel |= ui.button("Cancel").clicked();
            run = ui.button("Run Command").clicked();
        });
    });
    if cancel {
        state.host.trees.cancel_review();
    } else if run {
        if let Err(error) = actions::confirm(state) {
            state.toast(NotificationLevel::Warning, error.to_string());
        }
    }
}

fn rows(state: &mut VsrAppState, ui: &mut Ui) {
    let page = state.host.trees.page.as_ref().unwrap();
    if page.rows.is_empty() {
        ui.weak("No items");
        return;
    }
    let p = &state.palette;
    let height = if page.rows.iter().any(|row| !row.description.is_empty()) { 38. } else { 24. };
    let mut interaction = None;
    let mut action = None;
    ui.spacing_mut().item_spacing.y = 0.;
    ScrollArea::vertical().id_salt(("tree", page.serial)).show_rows(
        ui,
        height,
        page.rows.len(),
        |ui, range| {
            for index in range {
                let row = &page.rows[index];
                let (mut area, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
                let id = ui.id().with((page.serial, page.generation, index));
                if row.command.is_some() || row.unavailable {
                    let rect = Rect::from_center_size(
                        pos2(area.right() - 23., area.center().y),
                        vec2(46., 21.),
                    );
                    area.max.x = rect.left() - 3.;
                    let command = row
                        .command
                        .as_ref()
                        .filter(|cmd| state.host.commands.iter().any(|(id, _)| id == &cmd.id));
                    let mut button =
                        ui.new_child(UiBuilder::new().id_salt(id.with("run")).max_rect(rect));
                    let response = button.add_enabled(command.is_some(), egui::Button::new("Run…"));
                    if let Some(command) = command {
                        if response.on_hover_text(format!("Review {}", command.id)).clicked() {
                            action = Some(index);
                        }
                    } else {
                        response.on_disabled_hover_text(
                            "This command is unavailable in the approved extension.",
                        );
                    }
                }
                let selected = page.selection == Some(index);
                let fg = if selected { p.list_active_selection_fg } else { p.side_bar_fg };
                let indent = (row.depth as f32 * 10.).min((area.width() - 68.).max(0.));
                let mut body = area;
                let mut hovered = false;
                if page.selectable && row.state != 0 {
                    let mut arrow = area;
                    arrow.max.x = area.left() + indent + 16.;
                    body.min.x = arrow.right();
                    let toggle = ui.interact(arrow, id.with("toggle"), Sense::click());
                    hovered = toggle.hovered();
                    if toggle.clicked() {
                        interaction = Some(RowAction::Toggle(index));
                    }
                    toggle.on_hover_text(if row.state == 2 { "Collapse" } else { "Expand" });
                }
                let clickable = page.selectable || row.state != 0;
                let sense = if clickable { Sense::click() } else { Sense::hover() };
                let response = ui.interact(body, id, sense);
                if selected {
                    ui.painter().rect_filled(area, 2, p.list_active_selection_bg);
                } else if hovered || (response.hovered() && clickable) {
                    ui.painter().rect_filled(area, 2, p.list_hover_bg);
                }
                if response.clicked() && !selected {
                    interaction = Some(if page.selectable {
                        RowAction::Select(index)
                    } else {
                        RowAction::Toggle(index)
                    });
                }
                response.on_hover_ui(|ui| {
                    ui.label(&row.label);
                    if !row.description.is_empty() {
                        ui.weak(&row.description);
                    }
                    if !row.tooltip.is_empty() {
                        ui.label(&row.tooltip);
                    }
                });
                area.min.x += indent;
                if row.state != 0 {
                    crate::ui::icons::draw_chevron(
                        ui.painter(),
                        pos2(area.left() + 7., area.center().y),
                        14.,
                        row.state == 2,
                        fg,
                    );
                }
                area.min.x += 16.;
                let mut labels = ui.new_child(
                    UiBuilder::new()
                        .id_salt(id.with("label"))
                        .max_rect(area)
                        .layout(Layout::top_down(egui::Align::Min)),
                );
                labels.set_clip_rect(ui.clip_rect().intersect(area));
                labels.add_space(if row.description.is_empty() { (height - 17.) / 2. } else { 2. });
                labels.add(
                    Label::new(RichText::new(&row.label).color(fg)).truncate().selectable(false),
                );
                if !row.description.is_empty() {
                    let description = RichText::new(&row.description).size(11.);
                    let description =
                        if selected { description.color(fg) } else { description.weak() };
                    labels.add(Label::new(description).truncate().selectable(false));
                }
            }
        },
    );
    let result = if let Some(interaction) = interaction {
        read(state, Some(interaction))
    } else if let Some(index) = action {
        actions::prepare(state, index)
    } else {
        return;
    };
    if let Err(err) = result {
        state.toast(NotificationLevel::Warning, err.to_string());
    }
}
