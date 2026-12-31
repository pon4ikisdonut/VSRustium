//! An in-window decision for every Node entry point. File pickers do not grant trust.
use super::{review_path, EditTarget, Launch, Trigger, VsrAppState, Workspace};
use crate::state::Overlay;
use anyhow::{ensure, Result};
use egui::{Context, Id, Modal, ScrollArea};
use vsr_core::{LanguageId, NotificationLevel};

mod source;
pub(super) use source::Source;

pub(super) struct Target {
    workspace: Workspace,
    editor: Option<EditTarget>,
    language: Option<LanguageId>,
    host: Option<u32>,
}

impl Target {
    pub(super) fn capture(state: &VsrAppState) -> Self {
        Self {
            workspace: Workspace::capture(state),
            editor: EditTarget::capture(state),
            language: state.active_doc().map(|doc| doc.language),
            host: state.host.process.as_ref().map(|process| process.child.id()),
        }
    }

    pub(super) fn matches(&self, state: &VsrAppState) -> bool {
        self.workspace.matches(state)
            && self.editor == EditTarget::capture(state)
            && self.language == state.active_doc().map(|doc| doc.language)
            && self.host == state.host.process.as_ref().map(|process| process.child.id())
    }
}

pub(super) struct Dialog {
    target: Target,
    launch: Launch,
    description: String,
    return_to: Overlay,
    first_frame: bool,
}

pub(super) fn open(state: &mut VsrAppState, launch: Launch) -> Result<()> {
    ensure!(
        matches!(state.overlay, Overlay::None | Overlay::Testing)
            && !state.lsp_picker_open()
            && !state.host.busy(),
        "Another dialog or request is active. Review the extension again."
    );
    let mut description = launch.description(state);
    if let Some(selection) = &launch.selection {
        selection.check_current(state)?;
    }
    if launch.test_folder.is_none()
        && launch.selection.as_ref().is_none_or(|s| matches!(s.trigger, Trigger::SharedTests))
    {
        let editor = match state.active_doc() {
            None => "No active text editor".to_owned(),
            Some(doc) => doc.path.as_deref().map_or_else(|| "Untitled".to_owned(), review_path),
        };
        description.insert_str(0, &format!("Editor: {editor}\n"));
    }
    ensure!(description.len() <= 65536, "Extension details are too long to review.");
    let return_to = std::mem::replace(&mut state.overlay, Overlay::ExtensionTrust);
    state.host.review = Some(Box::new(Dialog {
        target: Target::capture(state),
        launch,
        description,
        return_to,
        first_frame: true,
    }));
    Ok(())
}

pub(super) fn dismiss(state: &mut VsrAppState) -> bool {
    let Some(dialog) = state.host.review.take() else { return false };
    if state.overlay == Overlay::ExtensionTrust {
        state.overlay = dialog.return_to;
    }
    true
}

pub(super) fn cancel_if_stale(state: &mut VsrAppState) {
    if state.host.review.as_ref().is_some_and(|dialog| {
        state.overlay != Overlay::ExtensionTrust
            || state.lsp_picker_open()
            || !dialog.target.matches(state)
    }) {
        dismiss(state);
        state.toast(
            NotificationLevel::Warning,
            "Extension review cancelled. Check the current editor and try again.",
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Cancel,
    Approve,
}

impl Dialog {
    fn draw(&mut self, ctx: &Context) -> Option<Action> {
        let (heading, accept) = match self.launch.selection.as_ref().map(|s| &s.trigger) {
            Some(Trigger::Language(_)) => {
                ("Activate extension for this file?", "Trust and Activate")
            }
            Some(Trigger::Command(_)) => ("Run extension command?", "Trust and Run Command"),
            Some(Trigger::Workspace(_)) => {
                ("Activate for this workspace file?", "Trust and Activate")
            }
            Some(Trigger::View(_)) => ("Open extension tree view?", "Trust and Open View"),
            None if self.launch.test_folder.is_some() => {
                ("Load folder test adapter?", "Trust and Load")
            }
            Some(Trigger::FolderTests) => ("Load extension for folder tests?", "Trust and Load"),
            None | Some(Trigger::SharedTests) => ("Run local extension?", "Trust and Run"),
        };
        let response = Modal::new(Id::new("extension-host-review")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 54.).clamp(170., 500.));
            ui.heading(heading);
            ui.separator();
            let area = ScrollArea::vertical().id_salt("extension-permissions");
            let area = if self.first_frame { area.vertical_scroll_offset(0.) } else { area };
            area.max_height((ctx.screen_rect().height() - 172.).clamp(60., 390.))
                .min_scrolled_height(40.)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add(egui::Label::new(self.description.as_str()).wrap());
                });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                let cancel = ui.button("Cancel");
                if self.first_frame {
                    cancel.request_focus();
                }
                if cancel.clicked() {
                    return Some(Action::Cancel);
                }
                let run = ui.button(accept);
                (run.clicked() && !self.first_frame).then_some(Action::Approve)
            })
            .inner
        });
        self.first_frame = false;
        if response.should_close() {
            Some(Action::Cancel)
        } else {
            response.inner
        }
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    cancel_if_stale(state);
    let Some(dialog) = &mut state.host.review else {
        if state.overlay == Overlay::ExtensionTrust {
            state.overlay = Overlay::None;
        }
        return;
    };
    let Some(action) = dialog.draw(ctx) else { return };
    let Some(dialog) = state.host.review.take() else { return };
    state.overlay = dialog.return_to;
    if action == Action::Approve {
        if let Err(error) = dialog.launch.approve(state) {
            state
                .toast(NotificationLevel::Error, format!("Cannot start Node extension: {error:#}"));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
