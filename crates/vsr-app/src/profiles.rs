//! Separate windows keep their own settings, extension registry and recovery locks.

use crate::{state::Overlay, VsrAppState};
use anyhow::{ensure, Result};
use egui::{Context, Ui};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::{process::Command, sync::oneshot};
use vsr_core::{AppPaths, NotificationLevel};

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
        } else if state.workspace_file.is_none() && state.folders.len() > 1 {
            Self::Unsaved
        } else {
            state.workspace_id().map_or(Self::Empty, |path| Self::Local(path))
        }
    }
}

#[derive(Debug)]
struct Request {
    name: String,
    create: bool,
    workspace: Option<PathBuf>,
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

    fn launch(self, paths: &AppPaths) -> Result<Outcome> {
        if let Some(path) = &self.workspace {
            ensure!(path.is_dir() || path.is_file(), "The saved workspace is no longer available");
        }
        let exe = std::env::current_exe()?;
        if self.create {
            paths.create_profile(&self.name)?;
        } else {
            paths.open_profile(&self.name)?;
        }
        // A spawned window outlives its parent. Reap it if it closes first.
        let mut child = self.command(&exe).spawn()?;
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
        Ok(Outcome::Launched(self.name))
    }
}

enum Outcome {
    Loaded(Vec<String>),
    Launched(String),
}

#[derive(Debug)]
enum Action {
    None,
    Refresh,
    Open(Request),
    Cancel,
}

#[derive(Default)]
struct Dialog {
    names: Vec<String>,
    selected: String,
    draft: String,
    reopen: bool,
    error: Option<String>,
    worker: Option<oneshot::Receiver<Result<Outcome>>>,
    opening: bool,
}

impl Dialog {
    fn start(&mut self, state: &VsrAppState, ctx: &Context, request: Option<Request>) {
        self.error = None;
        self.opening = request.is_some();
        let paths = state.paths.clone();
        let ctx = ctx.clone();
        let (tx, rx) = oneshot::channel();
        self.worker = Some(rx);
        state.runtime.spawn_blocking(move || {
            let result = match request {
                Some(request) => request.launch(&paths),
                None => paths.profile_names().map(Outcome::Loaded).map_err(Into::into),
            };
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
            Ok(Outcome::Loaded(names)) => {
                self.names = names;
                if !self.names.contains(&self.selected) {
                    self.selected = AppPaths::DEFAULT_PROFILE.into();
                }
            }
            Ok(Outcome::Launched(name)) => return Some(name),
            Err(err) => self.error = Some(err.to_string()),
        }
        None
    }

    fn selection(&self, workspace: Workspace<'_>) -> Result<Request> {
        let create = !self.draft.is_empty();
        let name = if create { &self.draft } else { &self.selected };
        AppPaths::validate_profile_name(name)?;
        if create {
            ensure!(
                !name.eq_ignore_ascii_case(AppPaths::DEFAULT_PROFILE) && !self.names.contains(name),
                "This profile already exists. Select it from the list."
            );
        } else {
            ensure!(self.names.contains(name), "Select an existing profile");
        }
        Ok(Request {
            name: name.clone(),
            create,
            workspace: match workspace {
                Workspace::Local(path) if self.reopen => Some(path.to_owned()),
                _ => None,
            },
        })
    }

    fn draw(&mut self, ui: &mut Ui, current: &str, workspace: Workspace<'_>) -> Action {
        ui.set_width((ui.ctx().screen_rect().width() - 72.).clamp(240., 460.));
        let mut action = Action::None;
        let idle = self.worker.is_none();
        ui.horizontal(|ui| {
            ui.heading("Profiles");
            if ui.add_enabled(idle, egui::Button::new("Refresh")).clicked() {
                action = Action::Refresh;
            }
            if !idle {
                ui.spinner();
            }
        });
        ui.label("Each profile has its own settings, shortcuts, snippets, extensions and history.");
        ui.add_space(5.);
        let height = (ui.ctx().screen_rect().height() - 295.).clamp(48., 180.);
        let row_height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().max_height(height).show_rows(
            ui,
            row_height,
            self.names.len(),
            |ui, range| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for name in &self.names[range] {
                    let active = self.draft.is_empty() && *name == self.selected;
                    let label =
                        if name == current { format!("{name}  (current)") } else { name.clone() };
                    if ui
                        .add_enabled(idle, egui::SelectableLabel::new(active, label))
                        .on_hover_text(name)
                        .clicked()
                    {
                        self.selected.clone_from(name);
                        self.draft.clear();
                        self.error = None;
                    }
                }
            },
        );
        ui.separator();
        let field = ui.add_enabled(
            idle,
            egui::TextEdit::singleline(&mut self.draft)
                .hint_text("New empty profile name")
                .desired_width(ui.available_width()),
        );
        if field.changed() {
            self.error = None;
        }
        match workspace {
            Workspace::Local(path) => {
                ui.checkbox(&mut self.reopen, "Reopen the saved workspace or folder")
                    .on_hover_text(path.display().to_string());
            }
            Workspace::Mounted => {
                ui.weak("This mount belongs to the current window. The new window opens without a folder.");
            }
            Workspace::Unsaved => {
                ui.weak("Save the workspace first to reopen all folders together. The new window opens without a folder.");
            }
            Workspace::Empty => {}
        }
        ui.weak("Unsaved edits stay in this window.");
        let selection = self.selection(workspace);
        let invalid =
            selection.as_ref().err().filter(|_| !self.draft.is_empty()).map(ToString::to_string);
        if let Some(error) = self.error.as_ref().or(invalid.as_ref()) {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.horizontal_wrapped(|ui| {
            let label = if self.draft.is_empty() {
                "Open in New Window"
            } else {
                "Create and Open in New Window"
            };
            let clicked =
                ui.add_enabled(idle && selection.is_ok(), egui::Button::new(label)).clicked();
            if clicked
                || (idle && field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                if let Ok(request) = selection {
                    action = Action::Open(request);
                }
            }
            if ui.add_enabled(!self.opening, egui::Button::new("Cancel")).clicked() {
                action = Action::Cancel;
            }
        });
        action
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    let id = egui::Id::new("profile-chooser");
    let stored = ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Dialog>>>(id).clone());
    let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
    let current = state.paths.profile_name();
    if model.selected.is_empty() {
        model.selected.clone_from(&current);
        model.reopen = true;
        model.start(state, ctx, None);
    }
    if let Some(name) = model.poll() {
        state.toast(NotificationLevel::Info, format!("Started a window for {name}"));
    } else {
        let modal = egui::Modal::new(id)
            .show(ctx, |ui| model.draw(ui, &current, Workspace::current(state)));
        if model.opening || (!modal.should_close() && !matches!(modal.inner, Action::Cancel)) {
            match modal.inner {
                Action::Open(request) => model.start(state, ctx, Some(request)),
                Action::Refresh => model.start(state, ctx, None),
                Action::None | Action::Cancel => {}
            }
            return;
        }
    }
    ctx.data_mut(|d| d.remove::<Arc<Mutex<Dialog>>>(id));
    state.overlay = Overlay::None;
}

#[cfg(test)]
mod tests;
