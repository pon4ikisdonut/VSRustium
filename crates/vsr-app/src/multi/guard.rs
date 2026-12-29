//! Protect the changes that editor hot exit cannot restore. A native close
//! and the Quit command must reach the same decision after pending input.
use super::{Folders, VsrAppState};
use crate::ui::review::text as review_text;
use crate::{state::Overlay, ui::settings_view::drafts};
use anyhow::{ensure, Result};
use egui::{Context, Id, ViewportCommand};
use std::{path::PathBuf, sync::Arc};
use vsr_core::NotificationLevel;

#[cfg(test)]
mod tests;

#[derive(Clone, Default, PartialEq, Eq)]
struct Changes {
    workspace: Option<PathBuf>,
    folders: Folders,
    changed_folders: bool,
    settings: drafts::Drafts,
}

impl Changes {
    fn capture(state: &VsrAppState, ctx: &Context) -> Option<Self> {
        let changed_folders = state.workspace_folders_changed();
        let settings = drafts::pending(state, ctx);
        (changed_folders || !settings.is_empty()).then(|| Self {
            workspace: state.workspace_file.clone(),
            folders: state.folders.clone(),
            changed_folders,
            settings,
        })
    }
}

struct Pending {
    changes: Changes,
    destination: Option<PathBuf>,
    discard_editors: bool,
}

#[derive(PartialEq, Eq)]
enum Decision {
    Save,
    Discard,
    Cancel,
}

fn dialog() -> Id {
    Id::new("workspace-transition")
}

fn approved() -> Id {
    dialog().with("approved-close")
}

fn confirm(state: &mut VsrAppState, ctx: &Context, pending: Pending) {
    ctx.data_mut(|data| data.insert_temp(dialog(), Arc::new(pending)));
    state.overlay = Overlay::ConfirmWorkspace;
    ctx.request_repaint();
}

fn switch(state: &mut VsrAppState, path: &std::path::Path) -> bool {
    if path.is_file() {
        state.open_workspace(path)
    } else {
        state.try_open_folder(path)
    }
}

pub(crate) fn open(state: &mut VsrAppState, ctx: &Context, path: PathBuf) {
    if matches!(state.overlay, Overlay::ConfirmWorkspace | Overlay::MergeEditor) {
        return;
    }
    if let Some(changes) = Changes::capture(state, ctx) {
        confirm(state, ctx, Pending { changes, destination: Some(path), discard_editors: false });
    } else {
        switch(state, &path);
    }
}

fn editors_ready(state: &mut VsrAppState, discard: bool) -> bool {
    if discard
        || !state.has_dirty_tabs()
        || (state.hot_exit_enabled && crate::session::save(state).is_ok())
    {
        return true;
    }
    state.overlay = Overlay::ConfirmQuit;
    false
}

/// Return true to keep the window open. Only the ordinary editor prompt can
/// grant permission to discard editor contents, independent of this dialog.
pub(crate) fn intercept_quit(
    state: &mut VsrAppState,
    ctx: &Context,
    discard_editors: bool,
) -> bool {
    if state.overlay == Overlay::ConfirmWorkspace
        || (state.overlay == Overlay::MergeEditor && crate::merge::intercept_close(ctx))
        || (state.overlay == Overlay::Notebook && crate::notebook::intercept_close(ctx))
    {
        return true;
    }
    let approval = ctx.data_mut(|data| data.remove_temp::<Changes>(approved()));
    if !editors_ready(state, discard_editors) {
        return true;
    }
    if let Some(changes) = Changes::capture(state, ctx) {
        if approval.as_ref() != Some(&changes) {
            confirm(state, ctx, Pending { changes, destination: None, discard_editors });
            return true;
        }
    }
    state.should_quit = discard_editors;
    false
}

impl Pending {
    fn finish(
        &self,
        state: &mut VsrAppState,
        ctx: &Context,
        decision: Decision,
        choose: impl FnOnce() -> Result<Option<PathBuf>>,
    ) -> Result<()> {
        state.overlay = Overlay::None;
        ctx.data_mut(|data| data.remove::<Arc<Pending>>(dialog()));
        ctx.request_repaint();
        if decision == Decision::Cancel {
            return Ok(());
        }
        ensure!(
            Changes::capture(state, ctx).as_ref() == Some(&self.changes),
            "Workspace or settings changed. Review the changes and try again."
        );
        if decision == Decision::Save {
            // Ask first so cancelling Save As never writes any settings.
            let path = if self.changes.changed_folders {
                match &self.changes.workspace {
                    Some(file) => Some(file.clone()),
                    None => {
                        let Some(file) = choose()? else { return Ok(()) };
                        let file = super::file::destination_path(&file)?;
                        ensure!(
                            !self.changes.settings.iter().any(|(path, _)| path == &file
                                || path.canonicalize().as_ref().ok() == Some(&file)),
                            "Choose a workspace file separate from the settings drafts."
                        );
                        Some(file)
                    }
                }
            } else {
                None
            };
            // Settings checks the entire original JSONC. Save it first, then
            // let the folder editor re-read the latest outer document.
            drafts::save(state, ctx, &self.changes.settings)?;
            if let Some(path) = path {
                state.save_workspace(&path)?;
            }
        }
        if let Some(path) = &self.destination {
            if switch(state, path) && !self.changes.settings.is_empty() {
                drafts::discard(state, ctx);
            }
        } else {
            // Saving settings can turn off hot exit, and Save As can change
            // recovery ownership. Close need not trigger another native event.
            if !editors_ready(state, self.discard_editors) {
                return Ok(());
            }
            // If the platform does ask again, accept only this exact snapshot.
            if decision == Decision::Discard && !self.discard_editors {
                ctx.data_mut(|data| data.insert_temp(approved(), self.changes.clone()));
            }
            state.should_quit = self.discard_editors;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        Ok(())
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    let Some(pending) = ctx.data(|data| data.get_temp::<Arc<Pending>>(dialog())) else {
        state.overlay = Overlay::None;
        return;
    };
    let modal = egui::Modal::new(dialog()).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 64.).clamp(220., 460.));
        if pending.destination.is_some() {
            ui.heading("Save changes before switching?");
        } else {
            ui.heading("Save changes before quitting?");
        }
        ui.separator();
        let changes = &pending.changes;
        egui::ScrollArea::vertical().max_height(ctx.screen_rect().height() * 0.45).show(ui, |ui| {
            if let Some(path) = &pending.destination {
                ui.label(format!("Opening {}", review_text(&path.to_string_lossy())));
            }
            if changes.changed_folders {
                ui.strong("Workspace folders and names");
                if let Some(path) = &changes.workspace {
                    ui.label(review_text(&path.to_string_lossy()).into_owned());
                } else {
                    ui.label("Choose a workspace file when saving.");
                }
                ui.collapsing(format!("Current folders ({})", changes.folders.len()), |ui| {
                    for (root, label) in &changes.folders {
                        ui.label(format!(
                            "{} — {}",
                            review_text(label),
                            review_text(&root.to_string_lossy())
                        ));
                    }
                });
            }
            if !changes.settings.is_empty() {
                ui.strong("Settings (JSON)");
                for (path, _) in &changes.settings {
                    ui.label(review_text(&path.to_string_lossy()).into_owned());
                }
            }
        });
        if pending.discard_editors {
            ui.label("Your earlier choice to discard unsaved editor files still applies.");
        } else if pending.destination.is_none() && state.has_dirty_tabs() {
            ui.label("Hot Exit will keep your unsaved editor files.");
        }
        ui.separator();
        let mut decision = None;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Save Changes").clicked() {
                decision = Some(Decision::Save);
            }
            if ui.button("Discard Changes").clicked() {
                decision = Some(Decision::Discard);
            }
            if ui.button("Cancel").clicked() {
                decision = Some(Decision::Cancel);
            }
        });
        decision
    });
    let decision = if modal.should_close() { Some(Decision::Cancel) } else { modal.inner };
    if let Some(decision) = decision {
        if let Err(error) = pending.finish(state, ctx, decision, super::save_destination) {
            state.toast(NotificationLevel::Error, format!("{error:#}"));
        }
    }
}
