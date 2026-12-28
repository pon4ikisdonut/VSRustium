//! One approved plan per window. Each step owns a new PTY, and only a
//! successful exit from that exact child allows the next check to begin.

use super::{
    picker::{checked, receive, request, Pending},
    prelaunch::Build,
    problems::{self, Capture, Registry, Report},
    Destination, Picker, Plan, Route, Workspace,
};
use crate::state::{Overlay, PanelTab, VsrAppState};
use egui::Context;
use std::{path::PathBuf, sync::Arc, time::Duration};
use vsr_core::NotificationLevel;
use vsr_terminal::TerminalId;

#[derive(Default)]
pub(crate) struct Runner {
    active: Option<Run>,
    pub(super) last: Option<LastTask>,
    pub(super) problems: Registry,
}

impl Runner {
    pub(crate) fn busy(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn prelaunch(&self) -> bool {
        self.active.as_ref().is_some_and(|run| run.build.is_some())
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
    capture: Option<Capture>,
    report: Report,
    // Not stored in LastTask. A manual rerun never inherits debug approval.
    build: Option<Arc<Build>>,
}

fn launch(
    state: &mut VsrAppState,
    plan: &Plan,
    index: usize,
    previous: Option<TerminalId>,
    prelaunch: bool,
) -> Result<(TerminalId, Option<Capture>), String> {
    let task = &plan.steps[index];
    let mut options = task.terminal_options(state.container_shell.as_ref())?;
    let capture = Capture::attach(state, plan, index, &mut options);
    let mut title = match &task.container {
        Some(folder) => format!("Dev Container {:.12} · {}", folder.route.id, task.label),
        None => task.label.clone(),
    };
    if plan.steps.len() > 1 {
        title = format!("{}/{} · {title}", index + 1, plan.steps.len());
    }
    let reveal = previous.is_none()
        || (state.overlay == Overlay::None
            && (state.terminal_focused
                || (prelaunch
                    && state.panel_visible
                    && state.active_panel_tab == PanelTab::Terminal))
            && state.terminal_manager.active_id() == previous);
    // Show build output without capturing Shift+F5 as terminal input.
    let keep_focus = prelaunch && reveal && (previous.is_none() || !state.terminal_focused);
    let id = state.try_start_terminal(options, Some(title), reveal)?;
    if keep_focus {
        state.terminal_focused = false;
    }
    state.request_repaint();
    Ok((id, capture))
}

pub(super) fn start(
    state: &mut VsrAppState,
    workspace: Arc<Workspace>,
    plan: Arc<Plan>,
) -> Result<(), String> {
    start_plan(state, workspace, plan, None)
}

pub(super) fn start_plan(
    state: &mut VsrAppState,
    workspace: Arc<Workspace>,
    plan: Arc<Plan>,
    build: Option<Arc<Build>>,
) -> Result<(), String> {
    if state.task_runner.busy() || !workspace.is_current(state) {
        return Err("Task selection changed. Reopen Run Task.".into());
    }
    let (terminal, capture) = launch(state, &plan, 0, None, build.is_some())?;
    if plan.steps.iter().any(|step| matches!(step.matcher, Ok(Some(_)))) {
        problems::clear(state, Some(&plan.source.canonical_root));
    }
    state.task_runner.last = Some(LastTask::capture(&workspace, &plan));
    state.task_runner.active = Some(Run {
        workspace,
        plan,
        step: 0,
        terminal,
        checking: None,
        capture,
        report: Report::default(),
        build,
    });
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
        // A cancelled command must not send an incomplete transcript for
        // matching or publish earlier steps from the interrupted plan.
        if status.signal.is_some() || matches!(status.exit_code, 130 | 0xc000013a) {
            let reason = status.signal.unwrap_or_else(|| format!("exit {}", status.exit_code));
            return Err(format!(
                "Task {:?} interrupted ({reason}). Plan stopped.",
                self.plan.steps[self.step].label
            ));
        }
        if let Some(capture) = &mut self.capture {
            match capture.finish(state, &self.plan, self.step, &mut self.report) {
                Ok(false) => return Ok(false),
                Ok(true) => {}
                Err(error) => self.report.warn(error),
            }
            self.capture = None;
        }
        if !status.success() {
            // A failed compiler is the most useful source of diagnostics.
            let summary = std::mem::take(&mut self.report).publish(state);
            return Err(format!(
                "Task {:?} failed (exit {}). Plan stopped.{summary}",
                self.plan.steps[self.step].label, status.exit_code
            ));
        }
        let next = self.step + 1;
        if next == self.plan.steps.len() {
            return Ok(true);
        }
        if let Some(request) = &mut self.checking {
            if receive(request)?.is_some() {
                if let Some(build) = &self.build {
                    build.verify(next)?;
                }
                (self.terminal, self.capture) =
                    launch(state, &self.plan, next, Some(self.terminal), self.build.is_some())?;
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
    if run.build.is_some() && !state.dap_host.has_session() {
        state.debug.status_message = "Pre-launch task cancelled.".into();
    }
    state.toast(NotificationLevel::Info, "Task cancelled.");
}

pub(crate) fn poll(state: &mut VsrAppState, ctx: &Context) {
    problems::edited(state);
    let Some(mut run) = state.task_runner.active.take() else { return };
    let closing =
        state.overlay == Overlay::ConfirmQuit || ctx.input(|i| i.viewport().close_requested());
    if run.build.as_ref().is_some_and(|build| closing || !build.current(state)) {
        run.stop(state);
        let message =
            "Launch cancelled. The workspace, active file, configuration or debugger changed.";
        if !state.dap_host.has_session() {
            state.debug.status_message = message.into();
        }
        state.toast(NotificationLevel::Warning, message);
        return;
    }
    // The approved file substitutions are fixed. Users can keep editing or
    // switch tabs, but a different workspace or container voids the plan.
    if !run.workspace.same_project(state) || state.should_quit {
        run.stop(state);
        state.toast(NotificationLevel::Warning, "Workspace or container closed. Task cancelled.");
        return;
    }
    if closing {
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
            let summary = run.report.publish(state);
            if let Some(build) = run.build {
                if let Err(error) = build.finish(state) {
                    state.debug.report_error(error.clone());
                    state.toast(NotificationLevel::Error, error);
                    return;
                }
            }
            state.toast(
                NotificationLevel::Info,
                format!("Task {:?} completed.{summary}", run.plan.label),
            )
        }
        Err(error) => {
            if run.build.is_some() {
                state.debug.report_error(error.clone());
            }
            state.toast(NotificationLevel::Error, error);
        }
    }
}

pub(crate) fn reset(state: &mut VsrAppState) {
    if state.task_runner.active.is_some() {
        terminate(state);
    }
    problems::clear(state, None);
}
