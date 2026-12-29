use super::super::panel::{path_label, Outcome};
use super::{Direction, Document, Review, Status, VsrAppState, MAX_RULES, SUFFIX};
use crate::ui::review::text as review_text;
use egui::{Button, Label, Ui};

pub(in crate::ui::settings_view::sync) fn show(
    ui: &mut Ui,
    state: &VsrAppState,
    doc: &Document,
    review: &mut Option<Review>,
    error: &mut Option<String>,
) -> Outcome {
    ui.label("Use your own .vsrustium-shortcuts.json file to add shortcuts for navigation, search and editor views. Existing bindings stay in place.");
    ui.add(
        Label::new(format!(
            "User · {} · {}",
            review_text(&state.paths.profile_name()),
            path_label(&state.paths.keybindings_path())
        ))
        .wrap(),
    );
    ui.horizontal_wrapped(|ui| {
        for (create, title) in [(false, "Open Shortcuts File…"), (true, "New Shortcuts File…")]
        {
            if ui.button(title).clicked() {
                let dialog = rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter("VSRustium shortcuts", &["json"]);
                let path = if create {
                    dialog.set_file_name(format!("keyboard{SUFFIX}")).save_file()
                } else {
                    dialog.pick_file()
                };
                if let Some(path) = path {
                    *review = None;
                    *error = None;
                    match Review::open(state, doc, path, create) {
                        Ok(data) => *review = Some(data),
                        Err(err) => *error = Some(err.to_string()),
                    }
                }
            }
        }
    });
    if let Some(message) = error.as_deref() {
        ui.colored_label(state.palette.error_fg, review_text(message).into_owned());
    }
    let Some(data) = review else {
        ui.weak("Up to 128 shortcuts per file (64 KiB). Commands with arguments, extensions, unbindings, tasks and terminal commands are excluded.");
        return Outcome::Stay;
    };
    ui.separator();
    ui.add(Label::new(format!("Shortcut file · {}", path_label(&data.file.path))).wrap());
    if !data.confirm(ui, state) {
        return Outcome::Stay;
    }
    let count = data.selected.len();
    let noun = if count == 1 { "shortcut" } else { "shortcuts" };
    match data.apply(state, doc) {
        Ok(Some(matcher)) => Outcome::Shortcuts {
            matcher,
            message: format!("Added {count} {noun} to this profile."),
        },
        Ok(None) => Outcome::Applied {
            imported: false,
            message: format!("Saved {count} {noun} to {}.", path_label(&data.file.path)),
        },
        Err(err) => {
            *error = Some(err.to_string());
            *review = None;
            ui.ctx().request_repaint();
            Outcome::Stay
        }
    }
}

impl Review {
    fn confirm(&mut self, ui: &mut Ui, state: &VsrAppState) -> bool {
        if !self.file.new_file() {
            let before = self.direction;
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(&mut self.direction, Direction::Import, "File → User");
                ui.radio_value(&mut self.direction, Direction::Export, "User → File");
            });
            if self.direction != before {
                self.selected.clear();
            }
        }
        if self.skipped > 0 {
            ui.weak(format!(
                "{} unsupported or inactive User rules excluded from export.",
                self.skipped
            ));
        }
        let rows = match self.direction {
            Direction::Import => &self.import,
            Direction::Export => &self.export,
        };
        let available = rows.iter().filter(|row| row.status == Status::Add).count();
        let conflicts = rows.iter().filter(|row| matches!(row.status, Status::Conflict(_))).count();
        ui.label(format!(
            "{available} available · {conflicts} conflicts · {} already listed",
            rows.len() - available - conflicts
        ));
        if conflicts > 0 {
            ui.weak("An assigned shortcut or a matching chord prefix blocks the addition, even with a different condition.");
        }
        if available > 0 {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Select All").clicked() {
                    self.selected = rows
                        .iter()
                        .enumerate()
                        .filter_map(|(i, row)| (row.status == Status::Add).then_some(i))
                        .collect();
                }
                if ui.button("Clear Selection").clicked() {
                    self.selected.clear();
                }
            });
        }
        for (i, row) in rows.iter().enumerate() {
            let rule = &row.rule;
            let mut label =
                format!("{}  →  {}", review_text(&rule.key), review_text(rule.command.as_str()));
            if let Some(condition) = &rule.when {
                label.push_str(&format!("\nWhen {}", review_text(condition)));
            }
            match &row.status {
                Status::Add => {
                    let mut selected = self.selected.contains(&i);
                    if ui.checkbox(&mut selected, label).changed() {
                        if selected {
                            self.selected.insert(i);
                        } else {
                            self.selected.remove(&i);
                        }
                    }
                }
                Status::Present => {
                    ui.weak(format!("Already listed · {label}"));
                }
                Status::Conflict(other) => {
                    ui.label(label);
                    ui.colored_label(
                        state.palette.error_fg,
                        format!("Conflict · {}", review_text(other)),
                    );
                }
            }
        }
        if available == 0 {
            return false;
        }
        ui.separator();
        let count = self.selected.len();
        let title = match self.direction {
            Direction::Import => "Add to User",
            Direction::Export if self.file.new_file() => "Create Shortcuts File",
            Direction::Export => "Add to Shortcuts File",
        };
        if self.direction == Direction::Export && self.import.len() + count > MAX_RULES {
            ui.colored_label(
                state.palette.error_fg,
                "Choose fewer rules. The file can hold 128 shortcuts.",
            );
            return false;
        }
        ui.add_enabled(count > 0, Button::new(format!("{title} ({count})"))).clicked()
    }
}
