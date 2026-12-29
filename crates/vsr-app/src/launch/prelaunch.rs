//! A named folder launch can own one reviewed host task. Preparing a preview
//! never runs a command. Only the matching runner can consume the launch.

#[cfg(test)]
mod tests;

use super::{Launch, Project, Selection, Target, VsrAppState};
use crate::tasks::prelaunch::{Build, DEFAULT_BUILD};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

type Worker = Arc<Mutex<oneshot::Receiver<Result<Arc<Build>, String>>>>;

#[derive(Clone)]
pub(super) struct Preview {
    label: String,
    folder: usize,
    phase: Phase,
}

#[derive(Clone)]
enum Phase {
    Requested(Arc<str>),
    Loading(Worker),
    Ready(Result<Arc<Build>, String>),
}

// Keep commands and environment overrides out of diagnostic state dumps.
impl std::fmt::Debug for Preview {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreLaunchTask").field("label", &self.label).finish_non_exhaustive()
    }
}

pub(crate) struct Ticket {
    project: Arc<Project>,
    target: Target,
    generation: u64,
    active_tab: Option<u64>,
    paths: vsr_core::AppPaths,
    pub(crate) launch: Launch,
    pub(crate) text: Arc<str>,
}

impl Ticket {
    pub(crate) fn path(&self) -> &Path {
        &self.target.path
    }

    pub(crate) fn current(&self, state: &VsrAppState) -> bool {
        let profiles = &state.debug.launch;
        Arc::ptr_eq(&profiles.project, &self.project)
            && matches!(&profiles.selection, Selection::Named(target) if target == &self.target)
            && self.generation == state.dap_host.generation()
            && self.active_tab == state.active_tab
            && self.paths == state.paths
            && !state.dap_host.has_session()
            && !state.debug.container.selected
            && !state.remote.is_mounted()
            && state.overlay != crate::state::Overlay::ConfirmQuit
            && !state.should_quit
    }
}

impl Preview {
    pub(super) fn new(
        value: serde_json::Value,
        folder: Option<usize>,
        text: String,
    ) -> Result<Self, String> {
        let folder = folder.ok_or("preLaunchTask requires a local .vscode/launch.json.")?;
        let label = value
            .as_str()
            .filter(|label| {
                !label.trim().is_empty()
                    && !label.contains(char::is_control)
                    && (*label == DEFAULT_BUILD || !label.contains("${"))
            })
            .ok_or("Use a literal task label or ${defaultBuildTask} for preLaunchTask.")?;
        Ok(Self { folder, label: label.to_owned(), phase: Phase::Requested(text.into()) })
    }

    pub(super) fn prepare(
        &mut self,
        state: &VsrAppState,
        target: &Target,
        launch: &Launch,
    ) -> Result<(), String> {
        let Phase::Requested(text) = &self.phase else {
            return Err("Review the launch again.".into());
        };
        let ticket = Ticket {
            project: state.debug.launch.project.clone(),
            target: target.clone(),
            generation: state.dap_host.generation(),
            active_tab: state.active_tab,
            paths: state.paths.clone(),
            launch: launch.clone(),
            text: text.clone(),
        };
        let job = Build::prepare(state, ticket, self.folder, self.label.clone())?;
        self.phase = Phase::Loading(Arc::new(Mutex::new(job)));
        Ok(())
    }

    pub(super) fn poll(&mut self) {
        let Phase::Loading(job) = &self.phase else { return };
        let result = job.lock().unwrap_or_else(|e| e.into_inner()).try_recv();
        self.phase = Phase::Ready(match result {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(oneshot::error::TryRecvError::Closed) => {
                Err("Task preview was interrupted.".into())
            }
        });
    }

    pub(super) fn show(&self, ui: &mut egui::Ui) -> bool {
        ui.separator();
        ui.strong(format!("Before debugging · {:?}", self.label));
        match &self.phase {
            Phase::Ready(Ok(build)) => {
                build.show(ui);
                true
            }
            Phase::Ready(Err(message)) => {
                ui.colored_label(ui.visuals().error_fg_color, message);
                false
            }
            _ => {
                ui.spinner();
                ui.label("Checking task and dependencies…");
                false
            }
        }
    }

    pub(super) fn start(self, state: &mut VsrAppState) -> Result<(), String> {
        let Phase::Ready(build) = self.phase else {
            return Err("Wait for the task preview and review every step.".into());
        };
        build?.start(state)
    }
}
