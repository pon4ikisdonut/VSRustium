use super::{Action, Dialog};
use egui::{
    text::{CCursor, CCursorRange},
    Button, Key, Modifiers, TextEdit, Ui,
};
use vsr_core::AppPaths;

impl Dialog {
    pub(super) fn can_rename(&self) -> bool {
        self.draft.is_empty()
            && self.selected != AppPaths::DEFAULT_PROFILE
            && self.matches_filter(&self.selected)
            && self.list.as_ref().is_some_and(|list| list.identity(&self.selected).is_some())
    }

    pub(super) fn rename_form(&mut self, ui: &mut Ui, idle: bool) -> Action {
        ui.heading("Rename Profile");
        ui.label(format!("Current name: {}", self.selected));
        ui.label(
            "Only the display name changes. Open windows, settings and history stay in place.",
        );
        let id = ui.make_persistent_id("profile-label");
        if self.focus_name && idle && ui.is_enabled() && !ui.is_sizing_pass() {
            let mut field = egui::text_edit::TextEditState::default();
            field.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0),
                CCursor::new(self.draft.chars().count()),
            )));
            field.store(ui.ctx(), id);
            ui.memory_mut(|m| m.request_focus(id));
            self.focus_name = false;
        }
        let enter = idle
            && ui.memory(|m| m.has_focus(id))
            && ui.input_mut(|input| {
                !input.events.iter().any(|e| matches!(e, egui::Event::Ime(_)))
                    && input.consume_key(Modifiers::NONE, Key::Enter)
            });
        if ui
            .add_enabled(
                idle,
                TextEdit::singleline(&mut self.draft)
                    .id(id)
                    .hint_text("New profile name")
                    .desired_width(ui.available_width()),
            )
            .changed()
        {
            self.error = None;
        }
        let validation =
            self.list.as_ref().map(|list| list.check_rename(&self.selected, &self.draft));
        let valid = matches!(&validation, Some(Ok(())));
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        } else if let Some(Err(error)) = validation {
            if self.draft != self.selected {
                ui.colored_label(ui.visuals().error_fg_color, error.to_string());
            }
        }
        let mut action = Action::None;
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(idle && valid, Button::new("Rename")).clicked() || (enter && valid) {
                action = Action::Rename;
            }
            if ui.add_enabled(idle, Button::new("Back")).clicked() {
                action = Action::Back;
            }
            if ui.add_enabled(idle, Button::new("Cancel")).clicked() {
                action = Action::Cancel;
            }
            if !idle {
                ui.spinner();
            }
        });
        action
    }
}
