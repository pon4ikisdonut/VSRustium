//! A single explicit answer. Never stream keystrokes or call extension validators.
use super::{show_glyphs, text, Action, Dialog, Input, Request};
use anyhow::{ensure, Result};
use egui::{
    text::{CCursor, CCursorRange},
    Event, ImeEvent, Key, Modifiers, Ui,
};

const LIMIT: usize = 256;

pub(super) fn plain(value: &str) -> bool {
    value.len() <= LIMIT * 4
        && value.chars().count() <= LIMIT
        && text(value) == value
        && !value.contains(['\u{ad}', '\u{200b}', '\u{2060}', '\u{feff}'])
}

impl Input {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.title.len() <= 256
                && self.placeholder.len() <= 256
                && self.prompt.len() <= 512
                && plain(&self.value),
            "Invalid Input Box fields or limits"
        );
        Ok(())
    }
}

impl Dialog {
    pub(super) fn draw_input(&mut self, ui: &mut Ui) -> Option<Action> {
        let Request::Input(request) = &self.request else { return None };
        let visible =
            |ui: &Ui, value: &str| show_glyphs(ui, text(value).into_owned(), egui::TextStyle::Body);
        for value in [&request.title, &request.prompt] {
            if !value.is_empty() {
                let label = visible(ui, value);
                ui.add(egui::Label::new(&label).truncate()).on_hover_text(label);
            }
        }
        ui.strong("Sent to extension. Never enter secrets.");
        let field = self.id.with("filter");
        if self.first
            && !ui.input(|i| i.pointer.any_pressed())
            && !ui.memory(|m| m.has_focus(field))
        {
            let mut input = egui::text_edit::TextEditState::default();
            input.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0),
                CCursor::new(self.query.chars().count()),
            )));
            input.store(ui.ctx(), field);
            ui.memory_mut(|m| m.request_focus(field));
        }
        let mut rejected = false;
        let enter = ui.memory(|m| m.has_focus(field))
            && ui.input_mut(|input| {
                // A single-line TextEdit may flatten a pasted newline. Reject
                // the entire paste instead of changing the user's answer.
                let mut enter = false;
                let mut ime = false;
                input.events.retain(|event| {
                    ime |= matches!(event, Event::Ime(_));
                    match event {
                        Event::Paste(value)
                        | Event::Text(value)
                        | Event::Ime(ImeEvent::Commit(value))
                            if !plain(value) =>
                        {
                            rejected = true;
                            false
                        }
                        Event::Key {
                            key: Key::Enter, pressed: true, repeat, modifiers, ..
                        } => {
                            enter |= !repeat && *modifiers == Modifiers::NONE;
                            false
                        }
                        _ => true,
                    }
                });
                enter && !ime
            });
        let hint = visible(ui, &request.placeholder);
        let response = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(field)
                .desired_width(f32::INFINITY)
                .hint_text(hint)
                .char_limit(LIMIT + 1),
        );
        self.input_rejected = rejected || (self.input_rejected && !response.changed());
        let valid = !self.input_rejected && plain(&self.query);
        if !valid {
            ui.label("Use one plain line of up to 256 characters.");
        }
        let ready = valid && !self.first;
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(ready, egui::Button::new("Send")).clicked()
                || (ready && enter && response.has_focus())
            {
                action = Some(Action::Submit);
            }
            if ui.button("Cancel").clicked() {
                action = Some(Action::Cancel);
            }
            if ui.button("Stop").on_hover_text("Stop Extension").clicked() {
                action = Some(Action::Stop);
            }
        });
        self.first &= ui.is_sizing_pass() || !response.has_focus();
        action
    }
}
