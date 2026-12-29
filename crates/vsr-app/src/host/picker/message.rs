//! A command can offer plain choices. Only the original index goes back to Node.
use super::{input, show_glyphs, text, Action, Dialog, Request};
use anyhow::{ensure, Result};
use egui::{Button, Color32, Event, Key, Modifiers, ScrollArea, TextStyle, Ui};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Severity {
    Information,
    Warning,
    Error,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Message {
    pub(super) id: u8,
    severity: Severity,
    message: String,
    pub(super) buttons: Vec<String>,
}

impl Message {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            !self.message.trim().is_empty()
                && self.message.len() <= 4096
                && (1..=8).contains(&self.buttons.len()),
            "Invalid extension message or action count"
        );
        for (i, title) in self.buttons.iter().enumerate() {
            ensure!(
                !title.trim().is_empty()
                    && title.len() <= 128
                    && input::plain(title)
                    && !title.contains(['\u{200c}', '\u{200d}'])
                    && !self.buttons[..i].iter().any(|other| other.trim() == title.trim()),
                "Invalid or duplicate message action"
            );
        }
        Ok(())
    }

    pub(super) fn title(&self) -> &'static str {
        match self.severity {
            Severity::Information => "Information",
            Severity::Warning => "Warning",
            Severity::Error => "Error",
        }
    }

    pub(super) fn color(&self, ui: &Ui) -> Color32 {
        match self.severity {
            Severity::Information => ui.visuals().strong_text_color(),
            Severity::Warning => ui.visuals().warn_fg_color,
            Severity::Error => ui.visuals().error_fg_color,
        }
    }
}

impl Dialog {
    pub(super) fn draw_message(&mut self, ui: &mut Ui) -> Option<Action> {
        let Request::Message(request) = &self.request else { return None };
        let mut action = None;
        // Do not let a held key accept a follow-up question automatically.
        let (up, down) = ui.input_mut(|input| {
            input.events.retain(|e| {
                !matches!(e, Event::Key { key: Key::Enter | Key::Space, repeat: true, .. })
            });
            (
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
            )
        });
        self.selected = (self.selected.saturating_sub(usize::from(up)) + usize::from(down))
            .min(request.buttons.len() - 1);
        // egui also schedules directional focus changes at the end of the
        // pass. An arrow must move exactly once, even from a tabbed button.
        if up || down {
            ui.memory_mut(|m| m.stop_text_input());
        }
        let tabbed = ui.memory(|m| m.focused().is_some());
        let enter = !tabbed && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
        let height = (ui.ctx().screen_rect().height() - 204.).clamp(72., 380.);
        let body = show_glyphs(ui, text(&request.message).into_owned(), TextStyle::Body);
        ScrollArea::vertical()
            .id_salt(self.id.with("message"))
            .min_scrolled_height(30.)
            .max_height(height * 0.42)
            .show(ui, |ui| {
                ui.add(egui::Label::new(body).wrap());
            });
        ui.separator();
        ScrollArea::vertical()
            .id_salt(self.id.with("actions"))
            .min_scrolled_height(36.)
            .max_height(height * 0.58)
            .show(ui, |ui| {
                for (i, title) in request.buttons.iter().enumerate() {
                    let line = show_glyphs(ui, format!("{}  {title}", i + 1), TextStyle::Button);
                    let row = ui.add(
                        Button::new(line)
                            .wrap()
                            .selected(self.selected == i && !tabbed)
                            .min_size(egui::vec2(ui.available_width(), 22.)),
                    );
                    if row.has_focus() {
                        self.selected = i;
                    }
                    let accept = enter && self.selected == i;
                    let visible = ui.clip_rect().contains(row.rect.center());
                    if (self.selected == i && (up || down))
                        || (accept && !visible)
                        || row.gained_focus()
                    {
                        row.scroll_to_me(Some(egui::Align::Center));
                    }
                    if !self.first && (row.clicked() || (accept && visible)) {
                        action = Some(Action::Choose(i));
                    }
                }
            });
        let stop = if ui.available_width() < 185. { "Stop" } else { "Stop Extension" };
        ui.horizontal_wrapped(|ui| {
            if ui.button("Dismiss").on_hover_text("Cancel this choice (Esc)").clicked() {
                action = Some(Action::Cancel);
            }
            if ui.button(stop).on_hover_text("Stop Extension").clicked() {
                action = Some(Action::Stop);
            }
        });
        self.first &= ui.is_sizing_pass();
        action
    }
}
