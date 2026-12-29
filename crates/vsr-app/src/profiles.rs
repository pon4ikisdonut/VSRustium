//! Separate windows keep their own settings, extension registry and recovery locks.

mod rename;
mod template;
pub(crate) use template::shortcuts::collect as portable_shortcuts;

use crate::{state::Overlay, VsrAppState};
use anyhow::{ensure, Result};
use egui::{Context, Ui};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use template::{Parts, Review};
use tokio::{process::Command, sync::oneshot};
use vsr_core::{paths::ProfileList, AppPaths, NotificationLevel};

fn check_identity(list: Option<&ProfileList>, name: &str, paths: &AppPaths) -> Result<()> {
    if let Some(list) = list {
        ensure!(
            list.identity(name) == Some(paths.profile_storage_name().as_str()),
            "The selected profile changed. Refresh Profiles."
        );
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Workspace<'a> {
    Local(&'a Path),
    Unsaved,
    Mounted,
    Empty,
}

impl<'a> Workspace<'a> {
    fn current(state: &'a VsrAppState) -> Self {
        if state.remote.is_mounted() {
            Self::Mounted
        } else if state.workspace_folders_changed() {
            Self::Unsaved
        } else {
            state.workspace_id().map_or(Self::Empty, |path| Self::Local(path))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Request {
    name: String,
    create: bool,
    workspace: Option<PathBuf>,
    parts: Parts,
    duplicate: Option<String>,
}

impl Request {
    fn command(&self, exe: &Path) -> Command {
        let mut cmd = Command::new(exe);
        cmd.args(["--new-window", "--profile", &self.name]);
        if let Some(path) = &self.workspace {
            cmd.arg("--").arg(path);
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // Keep the new editor independent of the console.
        cmd
    }

    fn prepare(&self, paths: &AppPaths, review: Option<&Review>) -> Result<AppPaths> {
        ensure!(self.duplicate.is_none(), "Duplicating a profile cannot open a window.");
        if let Some(path) = &self.workspace {
            ensure!(path.is_dir() || path.is_file(), "The saved workspace is no longer available");
        }
        if let Some(review) = review {
            return review.create(paths, self, &BTreeSet::new());
        }
        ensure!(!self.parts.any(), "Review the selected preferences before creating a profile.");
        if self.create {
            Ok(paths.create_profile(&self.name)?)
        } else {
            // A stale chooser selection must never implicitly create a profile.
            Ok(paths.profile_source(&self.name)?)
        }
    }

    fn launch(
        mut self,
        paths: &AppPaths,
        review: Option<&Review>,
        list: Option<&ProfileList>,
    ) -> Result<Outcome> {
        let exe = std::env::current_exe()?;
        let target = self.prepare(paths, review)?;
        let name = self.name.clone();
        if !self.create {
            check_identity(list, &name, &target)?;
        }
        // A label can be reassigned before the child gets to parse its CLI.
        self.name = target.profile_storage_name();
        // A spawned window outlives its parent. Reap it if it closes first.
        let mut child = self.command(&exe).spawn().map_err(|err| if self.create {
            anyhow::anyhow!("Profile created, but the window failed to start. Refresh and open it again. {err}")
        } else {
            err.into()
        })?;
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
        Ok(Outcome::Launched(name))
    }
}

enum Outcome {
    Loaded(ProfileList),
    Renamed(String),
    Reviewed(Arc<Review>),
    Created(String),
    Launched(String),
}

#[derive(Debug)]
enum Action {
    None,
    Refresh,
    ChooseRename,
    Rename,
    ChooseDuplicate,
    Review(Request),
    Back,
    Open(Request),
    Duplicate(Request),
    Cancel,
}

#[derive(Default)]
struct Dialog {
    names: Vec<String>,
    list: Option<Arc<ProfileList>>,
    current: String,
    filter: String,
    selected: String,
    draft: String,
    parts: Parts,
    duplicate: Option<String>,
    renaming: bool,
    excluded: BTreeSet<usize>,
    focus_name: bool,
    review: Option<Arc<Review>>,
    reopen: bool,
    error: Option<String>,
    worker: Option<oneshot::Receiver<Result<Outcome>>>,
    opening: bool,
}

impl Dialog {
    fn start(&mut self, state: &VsrAppState, ctx: &Context, action: Action) {
        if self.worker.is_some() {
            return;
        }
        self.error = None;
        if matches!(action, Action::ChooseRename) {
            if self.can_rename() {
                self.renaming = true;
                self.draft.clone_from(&self.selected);
                self.focus_name = true;
            }
            return;
        }
        if matches!(action, Action::ChooseDuplicate) {
            if self.draft.is_empty() && self.selection(Workspace::Empty).is_ok() {
                self.duplicate = Some(self.selected.clone());
                self.parts = Parts { editor: true, appearance: true, shortcuts: false };
                self.focus_name = true;
            }
            return;
        }
        if matches!(action, Action::Back) && self.review.is_none() {
            self.renaming = false;
            self.duplicate = None;
            self.draft.clear();
            self.parts = Parts::default();
        }
        if matches!(action, Action::Back | Action::Refresh) {
            self.review = None;
            self.excluded.clear();
        }
        if matches!(action, Action::None | Action::Cancel | Action::Back) {
            return;
        }
        if let Action::Open(request) | Action::Duplicate(request) = &action {
            if let Some(review) = &self.review {
                if self.selection(Workspace::current(state)).as_ref().ok() != Some(request) {
                    self.error = Some("The workspace or selection changed. Review again.".into());
                } else if let Err(error) = review.check_drafts(state, ctx) {
                    self.error = Some(error.to_string());
                }
                if self.error.is_some() {
                    self.review = None;
                    return;
                }
            }
        }
        self.opening = matches!(action, Action::Open(_) | Action::Duplicate(_) | Action::Rename);
        let list = self.list.clone();
        let old = self.selected.clone();
        let new = self.draft.clone();
        let renaming = self.renaming;
        let review = self.review.clone();
        let excluded = self.excluded.clone();
        let paths = state.paths.clone();
        let ctx = ctx.clone();
        let (tx, rx) = oneshot::channel();
        self.worker = Some(rx);
        state.runtime.spawn_blocking(move || {
            let result = (|| match action {
                Action::Open(request) => request.launch(&paths, review.as_deref(), list.as_deref()),
                Action::Rename => {
                    let Some(list) = list.filter(|_| renaming) else {
                        anyhow::bail!("Select a named profile to rename.");
                    };
                    paths.rename_profile(&list, &old, &new)?;
                    Ok(Outcome::Renamed(new))
                }
                Action::Duplicate(request) => review
                    .filter(|_| request.duplicate.is_some())
                    .ok_or_else(|| anyhow::anyhow!("Review the duplicate profile first."))
                    .and_then(|r| r.create(&paths, &request, &excluded))
                    .map(|_| Outcome::Created(request.name)),
                Action::Review(request) => {
                    let review = Review::load(&paths, request)?;
                    if let Some(name) = &review.request.duplicate {
                        check_identity(list.as_deref(), name, &review.source)?;
                    }
                    Ok(Outcome::Reviewed(Arc::new(review)))
                }
                Action::Refresh => Ok(Outcome::Loaded(paths.profile_list()?)),
                _ => unreachable!("handled before starting the worker"),
            })();
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    fn poll(&mut self) -> Option<String> {
        let result = match self.worker.as_mut()?.try_recv() {
            Ok(r) => r,
            Err(oneshot::error::TryRecvError::Empty) => return None,
            Err(oneshot::error::TryRecvError::Closed) => {
                Err(anyhow::anyhow!("Profile worker stopped"))
            }
        };
        self.worker = None;
        self.opening = false;
        match result {
            Ok(Outcome::Loaded(list)) => {
                self.names = list.names();
                if let Some(previous) = &self.list {
                    // Refresh follows the original storage identity. Another
                    // window may have reassigned its old label in the meantime.
                    self.selected = previous
                        .identity(&self.selected)
                        .and_then(|id| list.label(id))
                        .unwrap_or(AppPaths::DEFAULT_PROFILE)
                        .to_owned();
                } else if !self.names.contains(&self.selected) {
                    self.selected = AppPaths::DEFAULT_PROFILE.into();
                }
                self.list = Some(Arc::new(list));
            }
            Ok(Outcome::Renamed(name)) => return Some(format!("Renamed profile to “{name}”.")),
            Ok(Outcome::Reviewed(review)) => {
                self.excluded.clear();
                self.review = Some(review);
            }
            Ok(Outcome::Launched(name)) => return Some(format!("Started a window for {name}")),
            Ok(Outcome::Created(name)) => {
                return Some(format!("Created “{name}”. Open it from Profiles."))
            }
            Err(err) => {
                self.review = None;
                self.error = Some(err.to_string());
            }
        }
        None
    }

    fn matches_filter(&self, name: &str) -> bool {
        self.filter.trim().is_empty()
            || name.to_lowercase().contains(&self.filter.trim().to_lowercase())
    }

    fn selection(&self, workspace: Workspace<'_>) -> Result<Request> {
        ensure!(!self.renaming, "Finish renaming this profile first.");
        let create = !self.draft.is_empty() || self.duplicate.is_some();
        let name = if create { &self.draft } else { &self.selected };
        AppPaths::validate_profile_name(name)?;
        if create {
            if let Some(list) = &self.list {
                list.check_new_name(name)?;
            }
            if let Some(source) = &self.duplicate {
                ensure!(
                    self.selected == *source
                        && self.names.contains(source)
                        && self.matches_filter(source),
                    "Select an existing profile to duplicate."
                );
                ensure!(self.parts.any(), "Choose at least one category.");
            }
            ensure!(
                !name.eq_ignore_ascii_case(AppPaths::DEFAULT_PROFILE) && !self.names.contains(name),
                "This profile already exists. Select it from the list."
            );
        } else {
            ensure!(
                self.names.contains(name) && self.matches_filter(name),
                "Select a visible profile"
            );
        }
        Ok(Request {
            name: name.clone(),
            create,
            duplicate: self.duplicate.clone(),
            parts: if create { self.parts } else { Parts::default() },
            workspace: match workspace {
                Workspace::Local(path) if self.reopen && self.duplicate.is_none() => {
                    Some(path.to_owned())
                }
                _ => None,
            },
        })
    }

    fn draw(&mut self, ui: &mut Ui, current: &str, workspace: Workspace<'_>) -> Action {
        let screen = ui.ctx().screen_rect();
        ui.set_width((screen.width() - 68.).clamp(180., 480.));
        // A modal starts with egui's default area height. Let the content
        // grow past that initial estimate before resorting to scrolling.
        ui.set_max_height((screen.height() - 52.).max(120.));
        egui::ScrollArea::vertical()
            .id_salt((
                "profiles-body",
                self.review.is_some(),
                self.duplicate.is_some(),
                self.renaming,
            ))
            .auto_shrink([false, true])
            .show(ui, |ui| self.contents(ui, current, workspace))
            .inner
    }

    fn contents(&mut self, ui: &mut Ui, current: &str, workspace: Workspace<'_>) -> Action {
        let compact = ui.ctx().screen_rect().height() < 390.;
        ui.spacing_mut().item_spacing = egui::vec2(8., if compact { 4. } else { 7. });
        ui.spacing_mut().button_padding = egui::vec2(10., 4.);
        let mut action = Action::None;
        let idle = self.worker.is_none();
        if self.renaming {
            return self.rename_form(ui, idle);
        }
        if let Some(review) = &self.review {
            return review.draw(ui, idle, &mut self.excluded);
        }
        if let Some(source) = &self.duplicate {
            ui.label(egui::RichText::new(format!("Duplicate “{source}”")).strong().size(18.));
            ui.label("Choose saved User preferences to review. The new profile stays closed.");
            let field = ui.add_enabled(
                idle,
                egui::TextEdit::singleline(&mut self.draft)
                    .hint_text("New profile name")
                    .desired_width(ui.available_width()),
            );
            if std::mem::take(&mut self.focus_name) {
                field.request_focus();
            }
            if field.changed() {
                self.error = None;
            }
            self.categories(ui, idle);
            ui.label("Only supported settings and non-conflicting navigation and view shortcuts can be copied.");
            let selection = self.selection(Workspace::Empty);
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            } else if let Err(error) = &selection {
                if !self.draft.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                }
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(idle && selection.is_ok(), egui::Button::new("Review Duplicate…"))
                    .clicked()
                    || (idle && field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    if let Ok(request) = selection {
                        action = Action::Review(request);
                    }
                }
                if ui.add_enabled(idle, egui::Button::new("Back")).clicked() {
                    action = Action::Back;
                }
                if ui.button("Cancel").clicked() {
                    action = Action::Cancel;
                }
                if !idle {
                    ui.spinner();
                }
            });
            return action;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Profiles").strong().size(18.));
            if !idle {
                ui.spinner();
            }
            if ui.add_enabled(idle, egui::Button::new("Refresh").frame(false)).clicked() {
                action = Action::Refresh;
            }
            if self.draft.is_empty()
                && ui
                    .add_enabled(
                        idle && self.can_rename(),
                        egui::Button::new("Rename…").frame(false),
                    )
                    .on_hover_text("Change the selected profile’s display name")
                    .clicked()
            {
                action = Action::ChooseRename;
            }
            if self.draft.is_empty()
                && ui
                    .add_enabled(
                        idle && self.selection(Workspace::Empty).is_ok(),
                        egui::Button::new("Duplicate…").frame(false),
                    )
                    .on_hover_text("Create a profile from the selected profile’s saved preferences")
                    .clicked()
            {
                action = Action::ChooseDuplicate;
            }
        });
        if self.draft.is_empty() {
            ui.label("Each profile keeps separate settings, shortcuts, snippets, extensions and history.");
        } else {
            ui.label(format!(
                "Leave all boxes unchecked to start empty, or copy preferences from {current}."
            ));
        }
        if self.names.len() > 4 || !self.filter.is_empty() {
            let field = ui.add_enabled(
                idle,
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Filter profiles")
                    .desired_width(ui.available_width()),
            );
            if field.changed() {
                self.error = None;
            }
        }
        let visible: Vec<_> = self.names.iter().filter(|name| self.matches_filter(name)).collect();
        if visible.is_empty() && !self.filter.is_empty() {
            ui.weak("No matching profiles");
        }
        let height = (ui.ctx().screen_rect().height() - 325.).clamp(56., 168.);
        let row_height = ui.spacing().interact_size.y.max(25.);
        egui::ScrollArea::vertical().id_salt("profile-list").max_height(height).show_rows(
            ui,
            row_height,
            visible.len(),
            |ui, range| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for &name in &visible[range] {
                    let active = self.draft.is_empty() && *name == self.selected;
                    let label =
                        if name == current { format!("{name}  (current)") } else { name.clone() };
                    let mut label = egui::RichText::new(label);
                    if active {
                        label = label.color(ui.visuals().selection.stroke.color);
                    }
                    if ui
                        .add_enabled_ui(idle, |ui| {
                            ui.with_layout(
                                egui::Layout::top_down_justified(egui::Align::Min),
                                |ui| {
                                    ui.spacing_mut().interact_size.y = row_height;
                                    ui.add(egui::SelectableLabel::new(active, label))
                                },
                            )
                            .inner
                        })
                        .inner
                        .on_hover_text(name)
                        .clicked()
                    {
                        self.selected.clone_from(name);
                        self.draft.clear();
                        self.parts = Parts::default();
                        self.error = None;
                    }
                }
            },
        );
        ui.separator();
        ui.strong("Create a profile");
        let field = ui.add_enabled(
            idle,
            egui::TextEdit::singleline(&mut self.draft)
                .hint_text("Enter a new profile name")
                .margin(egui::Margin::symmetric(8, 5))
                .desired_width(ui.available_width()),
        );
        if field.changed() {
            self.error = None;
            if self.draft.is_empty() {
                self.parts = Parts::default();
            }
        }
        if !self.draft.is_empty() {
            self.categories(ui, idle);
        }
        match workspace {
            Workspace::Local(path) => {
                ui.add_enabled(
                    idle,
                    egui::Checkbox::new(&mut self.reopen, "Reopen the saved workspace or folder"),
                )
                .on_hover_text(path.display().to_string());
            }
            Workspace::Mounted => {
                ui.label("This mount belongs to the current window. The new window opens without a folder.");
            }
            Workspace::Unsaved => {
                ui.label("Save the workspace first to reopen all folders together. The new window opens without a folder.");
            }
            Workspace::Empty => {}
        }
        ui.label("Unsaved edits stay in this window.");
        let selection = self.selection(workspace);
        let invalid =
            selection.as_ref().err().filter(|_| !self.draft.is_empty()).map(ToString::to_string);
        if let Some(error) = self.error.as_ref().or(invalid.as_ref()) {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.add_space(2.);
        ui.horizontal_wrapped(|ui| {
            let label = if self.draft.is_empty() {
                "Open in New Window"
            } else if self.parts.any() {
                "Review Profile…"
            } else {
                "Create and Open in New Window"
            };
            let selected = ui.visuals().selection;
            let primary =
                egui::Button::new(egui::RichText::new(label).color(selected.stroke.color))
                    .fill(selected.bg_fill);
            let clicked = ui.add_enabled(idle && selection.is_ok(), primary).clicked();
            if clicked
                || (idle && field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                if let Ok(request) = selection {
                    action = if request.parts.any() {
                        Action::Review(request)
                    } else {
                        Action::Open(request)
                    };
                }
            }
            if ui.add_enabled(!self.opening, egui::Button::new("Cancel")).clicked() {
                action = Action::Cancel;
            }
        });
        action
    }

    fn categories(&mut self, ui: &mut Ui, idle: bool) {
        let previous = self.parts;
        ui.add_enabled_ui(idle, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.parts.editor, "Editor").on_hover_text(
                    "Settings Sync editor preferences, including hints and semantic highlighting",
                );
                ui.checkbox(&mut self.parts.appearance, "Appearance").on_hover_text(
                    "Built-in color and file icon themes, window zoom and Explorer Sticky Scroll",
                );
                ui.checkbox(&mut self.parts.shortcuts, "Keyboard Shortcuts").on_hover_text(
                    "User shortcuts for built-in commands with supported keys and conditions",
                );
            })
        });
        if previous != self.parts {
            self.error = None;
        }
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    let id = egui::Id::new("profile-chooser");
    let stored = ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Dialog>>>(id).clone());
    let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
    let current = state.paths.profile_name();
    if model.selected.is_empty() {
        model.selected.clone_from(&current);
        model.current.clone_from(&current);
        model.reopen = true;
        model.start(state, ctx, Action::Refresh);
    }
    let first_load = model.list.is_none();
    let message = model.poll();
    let current = state.paths.profile_name();
    if model.current != current {
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("VSRustium — {current}")));
        if first_load {
            model.selected.clone_from(&current);
        }
        model.current.clone_from(&current);
    }
    if let Some(message) = message {
        state.toast(NotificationLevel::Info, message);
    } else {
        let modal = egui::Modal::new(id)
            .frame(egui::Frame::popup(&ctx.style()).inner_margin(16))
            .show(ctx, |ui| model.draw(ui, &current, Workspace::current(state)));
        if model.opening || (!modal.should_close() && !matches!(modal.inner, Action::Cancel)) {
            if !matches!(modal.inner, Action::None | Action::Cancel) {
                model.start(state, ctx, modal.inner);
                ctx.request_repaint();
            }
            return;
        }
    }
    ctx.data_mut(|d| d.remove::<Arc<Mutex<Dialog>>>(id));
    state.overlay = Overlay::None;
}

#[cfg(test)]
mod tests;
