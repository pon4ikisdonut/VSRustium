//! Resolve a label or default build in the launch file's own folder. This is a host
//! plan even when the window also has a Dev Container terminal binding.

mod bindings;

use super::{load_source, picker, runner, Destination, Group, Plan, Workspace, MAX_CATALOG_BYTES};
use crate::launch::prelaunch::Ticket;
use crate::VsrAppState;
use bindings::Bindings;
use std::sync::Arc;

pub(crate) const DEFAULT_BUILD: &str = "${defaultBuildTask}";

pub(crate) struct Build {
    workspace: Arc<Workspace>,
    plan: Arc<Plan>,
    ticket: Ticket,
    bindings: Bindings,
}

impl Build {
    pub(crate) fn prepare(
        state: &VsrAppState,
        ticket: Ticket,
        folder: usize,
        label: String,
    ) -> Result<picker::Pending<Arc<Self>>, String> {
        if !ticket.current(state) {
            return Err("preLaunchTask requires a local workspace and an idle debugger.".into());
        }
        let workspace = Arc::new(Workspace::snapshot(state).ok_or("Open a folder first.")?);
        let (root, _) = workspace.folders.get(folder).ok_or("The launch folder is missing.")?;
        if !workspace.is_current(state) || ticket.path() != root.join(".vscode/launch.json") {
            return Err("The launch folder changed. Review it again.".into());
        }
        let path = root.join(".vscode/tasks.json");
        Ok(picker::background(state, move |tx| {
            let mut entries = Vec::new();
            let mut budget = MAX_CATALOG_BYTES;
            load_source(&path, Some(folder), &workspace, Group::All, &mut budget, &mut entries)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let entry = if label == DEFAULT_BUILD {
                let mut defaults = entries.iter().filter(|entry| {
                    let group = super::group(&entry.task, super::PLATFORM);
                    group["kind"] == "build" && group["isDefault"] == true
                });
                let entry = defaults.next().ok_or_else(|| {
                    format!("Set a default build task in {} before debugging.", path.display())
                })?;
                if defaults.next().is_some() {
                    return Err(format!(
                        "Multiple default build tasks in {}. Choose one.",
                        path.display()
                    ));
                }
                entry
            } else {
                entries
                    .iter()
                    .find(|entry| entry.label() == label)
                    .ok_or_else(|| format!("Task {label:?} was not found in {}.", path.display()))?
            };
            if tx.is_closed() {
                return Err("Launch cancelled.".into());
            }
            let plan = entry.resolve(&workspace, &Destination::Host)?;
            if plan.parallel != 0 {
                return Err(
                    "preLaunchTask requires a sequential plan. Use Run Task for parallel commands."
                        .into(),
                );
            }
            for step in &plan.steps {
                if let Err(reason) = &step.matcher {
                    return Err(format!(
                        "Unsupported problemMatcher for {:?}. {reason}",
                        step.label
                    ));
                }
            }
            let bindings = Bindings::capture(&ticket, &plan)?;
            Ok(Arc::new(Self { workspace, plan, ticket, bindings }))
        }))
    }

    pub(crate) fn show(&self, ui: &mut egui::Ui) {
        ui.monospace(format!("{:?}", self.plan.source.path));
        ui.label("Local debug adapter");
        ui.monospace(format!("{:?} {:?}", self.bindings.executable(), self.ticket.launch.0.args));
        picker::review(ui, &self.plan);
        ui.separator();
        ui.label("Every command runs on this computer with your permissions. Debugging starts only after all steps succeed.");
    }

    pub(super) fn current(&self, state: &VsrAppState) -> bool {
        self.workspace.is_current(state)
            && self.ticket.current(state)
            && !state.tabs.iter().any(|tab| {
                tab.is_dirty()
                    && tab.file_path().is_some_and(|path| {
                        path == self.ticket.path() || path == self.plan.source.path
                    })
            })
    }

    pub(super) fn verify(&self, step: usize) -> Result<(), String> {
        self.bindings.verify(&self.ticket, &self.plan, Some(step))
    }

    pub(crate) fn start(self: Arc<Self>, state: &mut VsrAppState) -> Result<(), String> {
        if !self.current(state) {
            return Err(
                "Launch inputs changed. Save any configuration edits and review again.".into()
            );
        }
        if state.task_runner.busy() {
            return Err(
                "Another task is running. Stop it or wait, then review the launch again.".into()
            );
        }
        self.verify(0)?;
        runner::start_plan(state, self.workspace.clone(), self.plan.clone(), Some(self.clone()))?;
        state.debug.status_message = format!("Running {:?} before debugging…", self.plan.label);
        Ok(())
    }

    pub(super) fn finish(&self, state: &mut VsrAppState) -> Result<(), String> {
        if !self.current(state) {
            return Err("Launch inputs changed. Review the configuration again.".into());
        }
        self.bindings.verify(&self.ticket, &self.plan, None)?;
        let (adapter, config) = &self.ticket.launch;
        let breakpoints = state.prepare_debug_target(config, adapter.command, false);
        state.dap_host.start_local(
            adapter,
            config.clone(),
            breakpoints,
            Some(self.bindings.executable().to_owned()),
            None,
        );
        Ok(())
    }
}
