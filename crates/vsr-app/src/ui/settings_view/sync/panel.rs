use super::{shortcuts, Direction, Document, Review, VsrAppState, KEYS};
use crate::tasks::variables::command_path;
use crate::ui::review::text as review_text;
use crate::ui::settings_view::catalog::SETTINGS;
use egui::{Button, Label, RichText, ScrollArea, Ui};
use serde_json::Value;
use std::path::Path;

pub(in crate::ui::settings_view) enum Outcome {
    Stay,
    Close,
    Applied { imported: bool, message: String },
    Shortcuts { matcher: vsr_config::KeybindingMatcher, message: String },
}

#[derive(Clone, Default)]
pub(in crate::ui::settings_view) struct Panel {
    pub(super) review: Option<Review>,
    pub(super) shortcut_review: Option<shortcuts::Review>,
    shortcuts: bool,
    error: Option<String>,
}

impl Panel {
    pub(in crate::ui::settings_view) fn show(
        &mut self,
        ui: &mut Ui,
        state: &VsrAppState,
        doc: &mut Document,
    ) -> Outcome {
        ui.spacing_mut().item_spacing.y = 6.;
        let close = ui
            .horizontal_wrapped(|ui| {
                let back = ui.button("Back to Settings");
                ui.label(RichText::new("Settings Sync").size(18.).strong());
                back.clicked()
            })
            .inner;
        if close {
            return Outcome::Close;
        }
        let before = self.shortcuts;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.shortcuts, false, "Editor Preferences");
            ui.selectable_value(&mut self.shortcuts, true, "Keyboard Shortcuts");
        });
        if before != self.shortcuts {
            self.review = None;
            self.shortcut_review = None;
            self.error = None;
        }
        ui.separator();
        ScrollArea::vertical()
            .id_salt(("editor-settings-sync", self.shortcuts))
            .auto_shrink([false, false])
            .show(ui, |ui| self.contents(ui, state, doc))
            .inner
    }

    fn contents(&mut self, ui: &mut Ui, state: &VsrAppState, doc: &mut Document) -> Outcome {
        if self.shortcuts {
            return shortcuts::show(ui, state, doc, &mut self.shortcut_review, &mut self.error);
        }
        ui.label(
            "Choose a file in a folder you sync yourself. VSRustium copies the selected \
             editor preferences only when you confirm. It does not connect to a cloud service.",
        );
        let profile = review_text(&state.paths.profile_name()).into_owned();
        ui.add(Label::new(format!("User · {profile} · {}", path_label(&doc.path))).wrap());
        ui.weak("Workspace and folder overrides stay in effect.");
        ui.horizontal_wrapped(|ui| {
            for (create, title) in [(false, "Open Sync File…"), (true, "New Sync File…")] {
                if ui.button(title).clicked() {
                    self.pick_file(state, doc, title, create);
                }
            }
        });
        if let Some(error) = &self.error {
            ui.colored_label(state.palette.error_fg, review_text(error).into_owned());
        }
        let Some(review) = &mut self.review else {
            ui.weak(
                "Use a .vsrustium-settings.json file. Open it on another profile or device \
                 to compare preferences.",
            );
            return Outcome::Stay;
        };
        ui.separator();
        ui.add(Label::new(format!("Sync file · {}", path_label(&review.file.path))).wrap());
        if !review.compare(ui) {
            return Outcome::Stay;
        }
        let imported = review.direction == Direction::Import;
        let count = review.selected.len();
        if let Err(err) = review.apply(state, doc) {
            self.error = Some(err.to_string());
            self.review = None;
            ui.ctx().request_repaint();
            return Outcome::Stay;
        }
        let noun = if count == 1 { "preference" } else { "preferences" };
        let message = if imported {
            format!("Applied {count} editor {noun} to User settings.")
        } else {
            format!("Saved {count} editor {noun} to {}.", path_label(&review.file.path))
        };
        Outcome::Applied { imported, message }
    }

    fn pick_file(&mut self, state: &VsrAppState, doc: &Document, title: &str, create: bool) {
        let dialog =
            rfd::FileDialog::new().set_title(title).add_filter("VSRustium settings", &["json"]);
        let selected = if create {
            dialog.set_file_name("editor.vsrustium-settings.json").save_file()
        } else {
            dialog.pick_file()
        };
        if let Some(path) = selected {
            self.review = None;
            self.error = None;
            match Review::open(state, doc, path, create) {
                Ok(review) => self.review = Some(review),
                Err(err) => self.error = Some(err.to_string()),
            }
        }
    }
}

impl Review {
    /// Return true only for an explicit confirmation after showing each change.
    fn compare(&mut self, ui: &mut Ui) -> bool {
        if !self.file.new_file() {
            let before = self.direction;
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(&mut self.direction, Direction::Import, "File → User");
                ui.radio_value(&mut self.direction, Direction::Export, "User → File");
            });
            if before != self.direction {
                self.selected.clear();
            }
        }
        let differences = KEYS.iter().copied().filter(|&key| self.differs(key)).collect::<Vec<_>>();
        if differences.is_empty() {
            ui.label("No differences to copy in this direction.");
            return false;
        }
        if self.direction == Direction::Import {
            let unchanged = self.shared.len() - differences.len();
            let missing = KEYS.len() - self.shared.len();
            ui.label(format!(
                "{} to review · {unchanged} unchanged · {missing} absent from file",
                differences.len()
            ));
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Select All").clicked() {
                self.selected = differences.iter().copied().collect();
            }
            if ui.button("Clear Selection").clicked() {
                self.selected.clear();
            }
            ui.weak("Current value → new value");
        });
        let narrow = ui.available_width() < 480.;
        for key in differences {
            let name = SETTINGS.iter().find(|s| s.key == key).map_or(key, |s| s.name);
            let name = name.trim_start_matches("Editor › ").trim_start_matches("Editor: ");
            let name = name.trim_end_matches(": Enabled");
            let mut checked = self.selected.contains(key);
            let local = display(self.local.get(key));
            let shared = display(self.shared.get(key));
            let (old, new) = match self.direction {
                Direction::Import => (local, shared),
                Direction::Export => (shared, local),
            };
            let separator = if narrow { "\n" } else { "     " };
            let label = format!("{name}{separator}{old} → {new}");
            if ui.checkbox(&mut checked, label).on_hover_text(key).changed() {
                if checked {
                    self.selected.insert(key);
                } else {
                    self.selected.remove(key);
                }
            }
        }
        ui.separator();
        let count = self.selected.len();
        if self.direction == Direction::Export
            && [super::INLAY_HINTS, super::PARAMETER_HINTS, super::SEMANTIC]
                .into_iter()
                .any(|key| self.selected.contains(key) || self.shared.contains_key(key))
        {
            ui.weak("This file requires a version that supports syncing hints and semantic highlighting.");
        }
        let action = match self.direction {
            Direction::Import => "Apply to User",
            Direction::Export if self.file.new_file() => "Create Sync File",
            Direction::Export => "Update Sync File",
        };
        ui.add_enabled(count > 0, Button::new(format!("{action} ({count})"))).clicked()
    }
}

fn display(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => review_text(text).into_owned(),
        Some(value) => review_text(&value.to_string()).into_owned(),
        None => "not set".into(),
    }
}

pub(super) fn path_label(path: &Path) -> String {
    let path = command_path(path).unwrap_or_else(|_| path.to_string_lossy());
    review_text(&path).into_owned()
}

#[test]
fn sync_review_escapes_parent_folders_and_values_for_display_only() {
    let path = Path::new("Мои\u{202e} файлы/demo.json");
    let value = Value::String("雪\u{2069}\r\nλ".into());
    assert_eq!(path_label(path), r"Мои\u{202e} файлы/demo.json");
    assert_eq!(display(Some(&value)), r"雪\u{2069}\u{d}\u{a}λ");
    assert_eq!(command_path(path).unwrap(), "Мои\u{202e} файлы/demo.json");
    assert_eq!(value.as_str(), Some("雪\u{2069}\r\nλ"));
}
