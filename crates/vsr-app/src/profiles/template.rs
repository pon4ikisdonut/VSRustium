//! A new local profile starts from reviewed User values, never from a directory copy.
pub(super) mod shortcuts;

use super::{Action, Request, VsrAppState};
use crate::ui::settings_view::{
    sync::{duplicate_shortcuts, editor_preferences, Snapshot, PROFILE_LIMIT},
    user_draft_pending,
};
use anyhow::{ensure, Context, Result};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::Path;
use vsr_config::{Keybinding, Settings, SettingsPatch};
use vsr_core::{AppPaths, VsrError};
use vsr_workspace::{snapshot::regular_metadata, EditorWrite};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Parts {
    pub editor: bool,
    pub appearance: bool,
    pub shortcuts: bool,
}

impl Parts {
    pub fn any(self) -> bool {
        self.editor || self.appearance || self.shortcuts
    }
}

#[derive(Default)]
struct Contents {
    settings: Map<String, Value>,
    bindings: Vec<Keybinding>,
    skipped: usize,
    custom_theme: bool,
}

impl Contents {
    fn preferences(&mut self, source: &str, parts: Parts, explicit_only: bool) -> Result<()> {
        let raw = vsr_config::parse_jsonc_value(source)?;
        ensure!(raw.is_object(), "Expected an object");
        let json = vsr_config::strip_jsonc(source);
        let mut settings = Settings::default();
        if !json.trim().is_empty() {
            // Direct deserialization catches duplicate fields including escaped names.
            settings.apply_patch(serde_json::from_str::<SettingsPatch>(&json)?)?;
        }
        if parts.editor {
            self.settings = editor_preferences(&serde_json::to_value(&settings)?, source)?;
        }
        if parts.appearance {
            let name = settings.workbench_color_theme.trim();
            if let Some(theme) = vsr_config::builtin_themes().into_iter().find(|theme| {
                theme.name.eq_ignore_ascii_case(name) || theme.id.eq_ignore_ascii_case(name)
            }) {
                self.settings.insert("workbench.colorTheme".into(), theme.name.into());
            } else {
                self.custom_theme = true;
            }
            self.settings.insert("window.zoomLevel".into(), settings.window_zoom_level.into());
            const STICKY: &str = "workbench.tree.enableStickyScroll";
            let sticky = if raw.get(STICKY).is_some() {
                crate::jsonc::member_range(source, STICKY)?;
                raw[STICKY].as_bool().context("Expected a boolean")?
            } else {
                true
            };
            self.settings.insert(STICKY.into(), sticky.into());
        }
        ensure!(
            self.settings.keys().all(|key| !raw.get(key).is_some_and(Value::is_null)),
            "Unexpected null preference"
        );
        // Unlike the other appearance keys, null is a deliberate choice here.
        const ICON_THEME: &str = "workbench.iconTheme";
        if parts.appearance && raw.get(ICON_THEME).is_some() {
            if let Some(theme) =
                crate::theme::FileIconTheme::from_id(settings.workbench_icon_theme.as_deref())
            {
                self.settings.insert(ICON_THEME.into(), theme.id().into());
            }
        }
        if explicit_only {
            self.settings.retain(|key, _| raw.get(key).is_some());
        }
        Ok(())
    }

    fn stage(&self, dir: &Path, excluded: &BTreeSet<usize>) -> vsr_core::Result<()> {
        let user = dir.join("User");
        fs::create_dir(&user)?;
        fs::create_dir(user.join("snippets"))?;
        let settings: Map<String, Value> = self
            .settings
            .iter()
            .enumerate()
            .filter(|(index, _)| !excluded.contains(index))
            .map(|(_, (key, value))| (key.clone(), value.clone()))
            .collect();
        if !settings.is_empty() {
            write_json(&user.join("settings.json"), &settings)?;
        }
        let bindings: Vec<_> = self
            .bindings
            .iter()
            .enumerate()
            .filter(|(index, _)| !excluded.contains(&(self.settings.len() + index)))
            .map(|(_, rule)| rule)
            .collect();
        if !bindings.is_empty() {
            write_json(&user.join("keybindings.json"), &bindings)?;
        }
        Ok(())
    }
}

fn write_json(path: &Path, values: &impl serde::Serialize) -> vsr_core::Result<()> {
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.create_new(true).write(true).open(path)?;
    serde_json::to_writer_pretty(&mut file, values).map_err(|e| VsrError::Json(e.to_string()))?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}

pub(super) struct Review {
    pub request: Request,
    owner: AppPaths,
    source: AppPaths,
    snapshots: Vec<Snapshot>,
    contents: Contents,
}

fn read(path: &Path) -> Result<(Snapshot, Option<Vec<u8>>)> {
    let user = path.parent().context("Missing User directory")?;
    let config = user.parent().context("Missing profile")?;
    for dir in [config, user] {
        ensure!(regular_metadata(&dir.symlink_metadata()?, true), "Linked profile directory");
    }
    Snapshot::read(path, PROFILE_LIMIT)
}

fn count_label(count: usize, item: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {item}{plural}")
}

impl Review {
    pub fn draw(&self, ui: &mut egui::Ui, idle: bool, excluded: &mut BTreeSet<usize>) -> Action {
        let contents = &self.contents;
        let duplicate = self.request.duplicate.is_some();
        let settings = contents.settings.len();
        let shortcuts = contents.bindings.len();
        let count = settings + shortcuts;
        ui.label(egui::RichText::new(format!("Create “{}”", self.request.name)).strong().size(18.));
        ui.label(format!(
            "From {}  ·  {}  ·  {}",
            self.source.profile_name(),
            count_label(settings, "setting"),
            count_label(shortcuts, "shortcut rule")
        ));
        if contents.custom_theme {
            ui.label("The custom theme stays here. The new profile uses Default Dark Modern.");
        }
        if duplicate && contents.skipped > 0 {
            ui.label(format!(
                "Skipped {} unsupported, inactive or conflicting shortcut rules.",
                contents.skipped
            ));
        } else if contents.skipped > 0 {
            ui.label(format!(
                "Skipped {} with extra fields or unsupported commands, keys or conditions.",
                count_label(contents.skipped, "rule")
            ));
        }
        if self.request.parts.shortcuts && shortcuts == 0 {
            ui.label("Keyboard Shortcuts will use the defaults.");
        }
        if duplicate && count == 0 {
            ui.label(
                "No supported saved preferences in these categories. Go back to choose others.",
            );
        }
        if count != 0 {
            if duplicate {
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(idle, egui::Button::new("Select All")).clicked() {
                        excluded.clear();
                    }
                    if ui.add_enabled(idle, egui::Button::new("Clear Selection")).clicked() {
                        excluded.extend(0..count);
                    }
                    ui.label(format!("{} selected", count.saturating_sub(excluded.len())));
                });
            }
            ui.separator();
            let height = (ui.ctx().screen_rect().height() - 268.).clamp(54., 300.);
            let mut row = ui.text_style_height(&egui::TextStyle::Monospace);
            if duplicate {
                row = row.max(ui.spacing().interact_size.y);
            }
            egui::ScrollArea::vertical()
                .id_salt("profile-details")
                .max_height(height)
                .auto_shrink([false, true])
                .show_rows(ui, row, settings + shortcuts, |ui, range| {
                    for index in range {
                        let text = if index < settings {
                            let Some((key, value)) = contents.settings.iter().nth(index) else {
                                continue;
                            };
                            format!("{key} = {value}")
                        } else {
                            let binding = &contents.bindings[index - settings];
                            let when = binding
                                .when
                                .as_deref()
                                .map(|s| format!("  if {s}"))
                                .unwrap_or_default();
                            let id = binding.command.as_str();
                            let command = id
                                .strip_prefix('-')
                                .map_or_else(|| id.to_owned(), |id| format!("remove {id}"));
                            format!("{}  →  {command}{when}", binding.key)
                        };
                        let label = egui::RichText::new(&text).monospace();
                        if duplicate {
                            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                            let mut checked = !excluded.contains(&index);
                            if ui
                                .add_enabled(idle, egui::Checkbox::new(&mut checked, label))
                                .on_hover_text(text)
                                .changed()
                            {
                                if checked {
                                    excluded.remove(&index);
                                } else {
                                    excluded.insert(index);
                                }
                            }
                        } else {
                            ui.add(egui::Label::new(label).truncate()).on_hover_text(text);
                        }
                    }
                });
            ui.separator();
        }
        ui.label("Extensions, trust decisions, history and workspace settings stay separate.");
        if duplicate {
            ui.label("Only checked rows will be saved. No window will open.");
        } else if let Some(path) = &self.request.workspace {
            ui.add(egui::Label::new(format!("Reopen {}", path.display())).truncate())
                .on_hover_text(path.display().to_string());
        } else {
            ui.label("Open without a folder.");
        }
        let mut action = Action::None;
        ui.horizontal_wrapped(|ui| {
            let selected = ui.visuals().selection;
            let label =
                if duplicate { "Create Duplicate" } else { "Create and Open in New Window" };
            let primary =
                egui::Button::new(egui::RichText::new(label).color(selected.stroke.color))
                    .fill(selected.bg_fill);
            if ui.add_enabled(idle && (!duplicate || excluded.len() < count), primary).clicked() {
                action = if duplicate {
                    Action::Duplicate(self.request.clone())
                } else {
                    Action::Open(self.request.clone())
                };
            }
            if ui.add_enabled(idle, egui::Button::new("Back")).clicked() {
                action = Action::Back;
            }
            if ui.add_enabled(idle, egui::Button::new("Cancel")).clicked() {
                action = Action::Cancel;
            }
            if !idle {
                ui.spinner();
            }
        });
        action
    }

    pub fn load(paths: &AppPaths, request: Request) -> Result<Self> {
        let parts = request.parts;
        ensure!(request.create && parts.any(), "Choose a new profile and what to copy.");
        AppPaths::validate_profile_name(&request.name)?;
        let names = paths.profile_names()?;
        ensure!(
            !request.name.eq_ignore_ascii_case(AppPaths::DEFAULT_PROFILE)
                && !names.contains(&request.name),
            "This profile already exists."
        );
        let duplicate = request.duplicate.is_some();
        let source = if let Some(name) = &request.duplicate {
            ensure!(
                request.workspace.is_none() && names.contains(name),
                "Select an existing profile to duplicate."
            );
            paths.profile_source(name)?
        } else {
            paths.clone()
        };
        let mut snapshots = Vec::new();
        let mut contents = Contents::default();
        if parts.editor || parts.appearance {
            let (snapshot, bytes) = read(&source.settings_path())
                .context("Cannot read User settings. Use a regular file up to 1 MiB.")?;
            contents
                .preferences(
                    std::str::from_utf8(bytes.as_deref().unwrap_or_default())
                        .context("User settings must use UTF-8.")?,
                    parts,
                    duplicate,
                )
                .context("Check User settings for invalid or duplicate values.")?;
            snapshots.push(snapshot);
        }
        if parts.shortcuts {
            let (snapshot, bytes) = read(&source.keybindings_path())
                .context("Cannot read keyboard shortcuts. Use a regular file up to 1 MiB.")?;
            if let Some(bytes) = bytes {
                (contents.bindings, contents.skipped) = if duplicate {
                    duplicate_shortcuts(&bytes).context(
                        "Check keybindings.json for invalid shortcuts or more than 1,024 entries.",
                    )?
                } else {
                    shortcuts::collect(&bytes)
                        .context("Check keybindings.json for invalid or duplicate fields.")?
                };
            }
            snapshots.push(snapshot);
        }
        Ok(Self { request, owner: paths.clone(), source, snapshots, contents })
    }

    pub fn check_drafts(&self, state: &VsrAppState, ctx: &egui::Context) -> Result<()> {
        let selected =
            |path: &Path| self.snapshots.iter().any(|s| s.path == path || s.requested == path);
        ensure!(
            !state.tabs.iter().any(|tab| tab.is_dirty() && tab.file_path().is_some_and(selected))
                && !(selected(&state.paths.settings_path()) && user_draft_pending(state, ctx)),
            "Save or revert the selected User files, then review again."
        );
        Ok(())
    }

    pub fn create(
        &self,
        paths: &AppPaths,
        request: &Request,
        excluded: &BTreeSet<usize>,
    ) -> Result<AppPaths> {
        ensure!(
            *paths == self.owner && *request == self.request,
            "Profile selection changed. Review again."
        );
        if let Some(name) = &request.duplicate {
            let count = self.contents.settings.len() + self.contents.bindings.len();
            ensure!(
                excluded.len() < count && excluded.iter().all(|index| *index < count),
                "Choose saved preferences to duplicate."
            );
            ensure!(
                paths.profile_source(name)? == self.source,
                "Source profile changed. Review again."
            );
        } else {
            ensure!(excluded.is_empty(), "Profile selection changed. Review again.");
        }
        let _locks = self
            .snapshots
            .iter()
            .map(|s| EditorWrite::try_begin(&s.path))
            .collect::<Result<Vec<_>, _>>()
            .context("User files are busy. Review again.")?;
        // Stage under a non-profile name. No valid profile ID is visible until
        // both files have been flushed and all selected sources checked again.
        Ok(paths.create_profile_with(&request.name, |target| {
            let parent = target
                .parent()
                .ok_or_else(|| VsrError::Config("Missing profiles folder".into()))?;
            let mut builder = tempfile::Builder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(fs::Permissions::from_mode(0o700));
            }
            let stage = builder.prefix(".new-").tempdir_in(parent)?;
            self.contents.stage(stage.path(), excluded)?;
            if let Some(name) = &request.duplicate {
                if paths.profile_source(name)? != self.source {
                    return Err(VsrError::Config("Source profile changed. Review again.".into()));
                }
            }
            for snapshot in &self.snapshots {
                if !read(&snapshot.requested).is_ok_and(|(current, _)| current == *snapshot) {
                    return Err(VsrError::Config("User files changed. Review again.".into()));
                }
            }
            vsr_workspace::lock::publish_directory(stage.path(), target)?;
            let _ = stage.keep();
            Ok(())
        })?)
    }
}
