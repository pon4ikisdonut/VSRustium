use super::{controls, explorer_button, section, ThemePalette, VsrAppState, ROW};
use crate::state::watches::{Status, LIMIT};
use egui::{Align, Button, Key, Label, RichText, TextEdit, Ui, UiBuilder};

#[cfg(test)]
mod tests;

fn editor(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette) {
    let Some(mut draft) = state.debug.watches.draft.take() else { return };
    let mut apply = false;
    let mut cancel = false;
    egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 4.;
        let field = ui.add(
            TextEdit::singleline(&mut draft.text)
                .id_salt(("watch", state.dap_host.generation(), draft.serial))
                .font(egui::TextStyle::Monospace)
                .desired_width(ui.available_width())
                .hint_text("Expression"),
        );
        if std::mem::take(&mut draft.focus) {
            field.request_focus();
            field.scroll_to_me(Some(Align::Center));
        }
        if field.has_focus() {
            controls::take_keyboard(state);
        }
        cancel = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape));
        let valid = state.debug.watches.validate(&draft);
        if let Err(reason) = valid {
            if !draft.text.is_empty() {
                ui.colored_label(p.error_fg, reason);
            }
        }
        ui.label(RichText::new(
            "Watches can change program state. They run when paused, at each stop and on frame changes until this session ends."
        ).size(12.).color(p.warning_fg));
        ui.horizontal_wrapped(|ui| {
            let label = if draft.id.is_some() { "Apply" } else { "Watch" };
            apply = ui
                .add_enabled(valid.is_ok(), Button::new(label))
                .on_disabled_hover_text(valid.err().unwrap_or_default())
                .clicked();
            cancel |= ui.button("Cancel").clicked();
        });
    });
    if cancel || (apply && state.debug.watches.apply(&draft).is_ok()) {
        ui.ctx().request_repaint();
    } else {
        state.debug.watches.draft = Some(draft);
    }
}

pub(super) fn list(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette) {
    let (open, actions) = section(ui, p, "WATCH", 26.);
    let mut bar = ui.new_child(
        UiBuilder::new().max_rect(actions).layout(egui::Layout::left_to_right(Align::Center)),
    );
    bar.spacing_mut().interact_size.y = ROW;
    let watches = &mut state.debug.watches;
    let can_add = watches.rows.len() < LIMIT && watches.draft.is_none();
    let add = bar
        .add_enabled_ui(can_add, |ui| explorer_button(ui, p, '\u{ea60}', "Add Watch Expression"))
        .inner;
    if add
        .on_disabled_hover_text("Finish editing or remove a watch first. The limit is 16.")
        .clicked()
    {
        watches.edit(None);
        let section_id = ui.id().with("WATCH");
        ui.data_mut(|d| d.insert_temp(section_id, true));
    } else if !open {
        return;
    }

    editor(state, ui, p);
    let watches = &state.debug.watches;
    if watches.rows.is_empty() {
        if watches.draft.is_none() {
            super::super::panel_message(ui, "Use + to watch an expression for this session.");
        }
        return;
    }

    let paused = state.debug_paused() && state.debug.selected_frame.is_some();
    let (mut edit, mut remove, mut refresh) = (None, None, None);
    egui::Frame::new().inner_margin(egui::Margin::symmetric(7, 3)).show(ui, |ui| {
        if paused {
            if let Some(frame) = state
                .debug
                .stack_frames
                .iter()
                .find(|frame| Some(frame.id) == state.debug.selected_frame)
            {
                let context = format!("Frame · {} · line {}", frame.name, frame.line);
                ui.add(Label::new(RichText::new(&context).size(12.).color(p.muted_fg)).truncate())
                    .on_hover_text(context);
            }
        }
        for row in &watches.rows {
            ui.push_id(row.id, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    ui.spacing_mut().interact_size.y = ROW;
                    let expression =
                        Label::new(RichText::new(&row.expression).monospace().color(p.side_bar_fg))
                            .truncate();
                    ui.add_sized([(ui.available_width() - 82.).max(4.), ROW], expression)
                        .on_hover_text(&row.expression);
                    let ready =
                        paused && !matches!(row.status, Status::Queued | Status::Evaluating(_));
                    if ui
                        .add_enabled_ui(ready, |ui| {
                            explorer_button(ui, p, '\u{eb37}', "Re-evaluate in the selected frame")
                        })
                        .inner
                        .clicked()
                    {
                        refresh = Some(row.id);
                    }
                    if ui
                        .add_enabled(watches.draft.is_none(), Button::new("Edit").small())
                        .on_hover_text("Edit Watch Expression")
                        .clicked()
                    {
                        edit = Some(row.id);
                    }
                    if ui.small_button("×").on_hover_text("Remove Watch Expression").clicked() {
                        remove = Some(row.id);
                    }
                });
                let (text, color) = match &row.status {
                    Status::Value(value) if value.is_empty() => ("(empty)", p.muted_fg),
                    Status::Value(value) => (value.as_str(), p.side_bar_fg),
                    Status::Error(error) => (error.as_str(), p.error_fg),
                    Status::Evaluating(_) => ("Evaluating…", p.muted_fg),
                    Status::Queued if paused => ("Queued…", p.muted_fg),
                    Status::Idle if paused => ("Refresh to evaluate", p.muted_fg),
                    _ => ("Waiting for a paused frame", p.muted_fg),
                };
                let summary = text.replace(['\r', '\n'], " ");
                let summary = if matches!(row.status, Status::Error(_)) {
                    format!("Error · {summary}")
                } else {
                    summary
                };
                ui.add(Label::new(RichText::new(summary).color(color)).truncate().selectable(true))
                    .on_hover_text(text);
                ui.add_space(3.);
            });
        }
    });
    if let Some(id) = remove {
        state.debug.watches.remove(id);
    } else if let Some(id) = edit {
        state.debug.watches.edit(Some(id));
    } else if let Some(id) = refresh {
        state.debug.watches.refresh(id);
    } else {
        return;
    }
    ui.ctx().request_repaint();
}
