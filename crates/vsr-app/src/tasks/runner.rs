//! One approved plan per window. Each step owns a new PTY, and only a
//! successful exit from that exact child allows the next check to begin.

use super::{
    picker::{checked, receive, request, Pending},
    Destination, Picker, Plan, Route, Workspace,
};
use crate::state::{Overlay, VsrAppState};
use egui::Context;
use std::{path::PathBuf, sync::Arc, time::Duration};
use vsr_core::NotificationLevel;
use vsr_terminal::TerminalId;

#[derive(Default)]
pub(crate) struct Runner {
    active: Option<Run>,
    pub(super) last: Option<LastTask>,
}

impl Runner {
    pub(super) fn busy(&self) -> bool {
        self.active.is_some()
    }
}

// Remember the selection, never the commands, environment or prior approval.
#[derive(Clone)]
pub(super) struct LastTask {
    workspace: Option<PathBuf>,
    source: PathBuf,
    root: PathBuf,
    label: String,
    route: Option<Route>,
}

impl LastTask {
    pub(super) fn capture(workspace: &Workspace, plan: &Plan) -> Self {
        Self {
            workspace: workspace.workspace_file.clone(),
            source: plan.source.path.clone(),
            root: plan.root.clone(),
            label: plan.label.clone(),
            route: plan.steps[0].container.as_ref().map(|folder| folder.route.clone()),
        }
    }

    pub(super) fn select(&self, picker: &mut Picker, workspace: &Workspace) -> Result<(), String> {
        if self.workspace != workspace.workspace_file {
            return Err("The previous task belongs to another workspace.".into());
        }
        let index = picker
            .tasks
            .iter()
            .position(|entry| {
                entry.source.path == self.source
                    && entry.root(workspace).0 == self.root
                    && entry.label() == self.label
            })
            .ok_or("The previous task is no longer available in this folder. Use Run Task.")?;
        let target = match &self.route {
            Some(route) if workspace.route.as_ref() != Some(route) => {
                return Err("The previous container changed. Choose a target in Run Task.".into());
            }
            Some(_) => Destination::Probe,
            None => Destination::Host,
        };
        picker.set_target(workspace, target);
        picker.select(workspace, index);
        Ok(())
    }
}

struct Run {
    workspace: Arc<Workspace>,
    plan: Arc<Plan>,
    step: usize,
    terminal: TerminalId,
    checking: Option<Pending<Arc<Plan>>>,
}

fn launch(
    state: &mut VsrAppState,
    plan: &Plan,
    index: usize,
    previous: Option<TerminalId>,
) -> Result<TerminalId, String> {
    let task = &plan.steps[index];
    let options = task.terminal_options(state.container_shell.as_ref())?;
    let mut title = match &task.container {
        Some(folder) => format!("Dev Container {:.12} · {}", folder.route.id, task.label),
        None => task.label.clone(),
    };
    if plan.steps.len() > 1 {
        title = format!("{}/{} · {title}", index + 1, plan.steps.len());
    }
    let reveal = previous.is_none()
        || (state.overlay == Overlay::None
            && state.terminal_focused
            && state.terminal_manager.active_id() == previous);
    let id = state.try_start_terminal(options, Some(title), reveal)?;
    state.request_repaint();
    Ok(id)
}

pub(super) fn start(
    state: &mut VsrAppState,
    workspace: Arc<Workspace>,
    plan: Arc<Plan>,
) -> Result<(), String> {
    if state.task_runner.busy() || !workspace.is_current(state) {
        return Err("Task selection changed. Reopen Run Task.".into());
    }
    let terminal = launch(state, &plan, 0, None)?;
    state.task_runner.last = Some(LastTask::capture(&workspace, &plan));
    state.task_runner.active = Some(Run { workspace, plan, step: 0, terminal, checking: None });
    Ok(())
}

impl Run {
    fn stop(&self, state: &mut VsrAppState) {
        if state
            .terminal_manager
            .get(self.terminal)
            .is_some_and(|tab| tab.session.exit_status().is_none())
        {
            let active = state.terminal_manager.active_id() == Some(self.terminal);
            state.terminal_manager.close(self.terminal);
            if active {
                state.terminal_focused = false;
                state.terminal_selection = None;
                state.terminal_selecting = false;
            }
        }
    }

    // Return true once the last process has exited successfully. Merely
    // receiving EOF on a PTY is not evidence of a successful child exit.
    fn advance(&mut self, state: &mut VsrAppState) -> Result<bool, String> {
        let tab = state
            .terminal_manager
            .get(self.terminal)
            .ok_or("Task terminal closed. Remaining steps cancelled.")?;
        let Some(status) = tab.session.exit_status() else { return Ok(false) };
        if !status.success() {
            let reason = status.signal.unwrap_or_else(|| format!("exit {}", status.exit_code));
            return Err(format!(
                "Task {:?} failed ({reason}). Plan stopped.",
                self.plan.steps[self.step].label
            ));
        }
        let next = self.step + 1;
        if next == self.plan.steps.len() {
            return Ok(true);
        }
        if let Some(request) = &mut self.checking {
            if receive(request)?.is_some() {
                self.terminal = launch(state, &self.plan, next, Some(self.terminal))?;
                self.step = next;
                self.checking = None;
            }
        } else {
            self.checking = Some(request(state, checked(self.plan.clone(), next)));
        }
        Ok(false)
    }
}

pub(crate) fn terminate(state: &mut VsrAppState) {
    let Some(run) = state.task_runner.active.take() else {
        state.toast(NotificationLevel::Info, "No task is running.");
        return;
    };
    run.stop(state);
    state.toast(NotificationLevel::Info, "Task cancelled.");
}

pub(crate) fn poll(state: &mut VsrAppState, ctx: &Context) {
    let Some(mut run) = state.task_runner.active.take() else { return };
    // The approved file substitutions are fixed. Users can keep editing or
    // switch tabs, but a different workspace or container voids the plan.
    if !run.workspace.same_project(state) || state.should_quit {
        run.stop(state);
        state.toast(NotificationLevel::Warning, "Workspace or container closed. Task cancelled.");
        return;
    }
    if state.overlay == Overlay::ConfirmQuit || ctx.input(|i| i.viewport().close_requested()) {
        run.checking = None;
        state.task_runner.active = Some(run);
        return;
    }
    match run.advance(state) {
        Ok(false) => {
            state.task_runner.active = Some(run);
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        Ok(true) => {
            state.toast(NotificationLevel::Info, format!("Task {:?} completed.", run.plan.label))
        }
        Err(error) => state.toast(NotificationLevel::Error, error),
    }
}
