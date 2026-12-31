//! One approved plan per window. Foreground steps own PTYs. A reviewed
//! background prerequisite owns its process group until the final exit.

use super::{
    background::Watch,
    picker::{checked, receive, request, Pending},
    plan::MAX_PARALLEL,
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
    /// Closing a terminal in a live plan would implicitly cancel its peers.
    pub(crate) fn owns_terminal(&self, id: TerminalId) -> bool {
        self.active.as_ref().is_some_and(|run| run.terminals().any(|target| target == id))
    }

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
    terminal: Option<TerminalId>,
    background: Option<Watch>,
    session: std::sync::Weak<()>,
    // Keep ownership even after exit until all graph steps succeed.
    // Launch order can differ from review order when a child is slow.
    peers: Vec<(usize, TerminalId)>,
    checking: Option<(usize, Pending<Arc<Plan>>)>,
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
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        options.managed_task_group = index == 1 && plan.background().is_some();
    }
    let capture = Capture::attach(state, plan, index, &mut options);
    let mut title = match &task.container {
        Some(folder) => format!("Dev Container {:.12} · {}", folder.route.id, task.label),
        None => task.label.clone(),
    };
    if index < plan.parallel && !plan.nested() {
        title = format!("Parallel {}/{} · {title}", index + 1, plan.parallel);
    } else if plan.steps.len() > 1 {
        title = format!("{}/{} · {title}", index + 1, plan.steps.len());
    }
    let reveal = (previous.is_none()
        && (plan.background().is_none() || state.overlay == Overlay::None))
        || (index >= plan.parallel
            && state.overlay == Overlay::None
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
    if plan.parallel != 0 && build.is_some() {
        return Err("preLaunchTask requires a sequential plan.".into());
    }
    if let Some(message) = plan.launch_blocker(state) {
        return Err(message.into());
    }
    let (terminal, capture, background) = if let Some(matcher) = plan.background() {
        if build.is_some() {
            return Err("preLaunchTask requires foreground commands.".into());
        }
        let watch = Watch::start(&state.runtime, &plan.steps[0], matcher)?;
        state.toast(
            NotificationLevel::Info,
            "Waiting for background readiness (30 s). Terminal → Terminate Task to cancel.",
        );
        (None, None, Some(watch))
    } else {
        let (terminal, capture) = launch(state, &plan, 0, None, build.is_some())?;
        (Some(terminal), capture, None)
    };
    if background.is_none() && plan.steps.iter().any(|step| matches!(step.matcher, Ok(Some(_)))) {
        problems::clear(state, Some(&plan.source.canonical_root));
    }
    state.task_runner.last = Some(LastTask::capture(&workspace, &plan));
    state.task_runner.active = Some(Run {
        workspace,
        plan,
        step: 0,
        terminal,
        background,
        session: state.git.session(),
        peers: Vec::new(),
        checking: None,
        capture,
        report: Report::default(),
        build,
    });
    Ok(())
}

impl Run {
    fn stop(&mut self, state: &mut VsrAppState) {
        self.background = None;
        for id in self.terminals() {
            Self::stop_terminal(state, id);
        }
    }

    fn terminals(&self) -> impl Iterator<Item = TerminalId> + '_ {
        self.terminal.into_iter().chain(self.peers.iter().map(|&(_, id)| id))
    }

    fn stop_terminal(state: &mut VsrAppState, id: TerminalId) {
        if state.terminal_manager.get(id).is_some_and(|tab| tab.session.exit_status().is_none()) {
            let active = state.terminal_manager.active_id() == Some(id);
            state.terminal_manager.close(id);
            if active {
                state.terminal_focused = false;
                state.terminal_selection = None;
                state.terminal_selecting = false;
            }
        }
    }

    // Return true once the last process has exited successfully. Merely
    // receiving EOF on a PTY is not evidence of a successful child exit.
    fn advance(&mut self, state: &mut VsrAppState, closing: bool) -> Result<bool, String> {
        if closing {
            // Discard any ready approval. If the user cancels closing, check
            // the source again before starting another dependency or parent.
            self.checking = None;
        }
        if let Some(background) = &self.background {
            if !state.git.valid(&self.session) {
                return Err("Background task stopped. The workspace session changed.".into());
            }
            let ready = background.ready()?;
            if self.step == 0 {
                return if ready && !closing { self.next(state, 1) } else { Ok(false) };
            }
        }
        if self.step < self.plan.parallel {
            let next = self.inspect_parallel(state)?;
            return match next {
                Some(i) if !closing => self.next(state, i),
                _ => Ok(false),
            };
        }
        if closing && self.background.is_none() {
            return Ok(false);
        }
        let tab = state
            .terminal_manager
            .get(self.terminal.ok_or("Missing task terminal.")?)
            .ok_or("Task terminal closed. Remaining steps cancelled.")?;
        let Some(status) = tab.session.exit_status() else { return Ok(false) };
        // Stop the prerequisite as soon as the foreground process finishes,
        // before any further work (including diagnostics) can delay cleanup.
        self.background = None;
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
        self.next(state, self.step + 1)
    }

    fn inspect_parallel(&self, state: &VsrAppState) -> Result<Option<usize>, String> {
        // Inspect every child even when the first is still running. Continue
        // doing so during source checks and while the quit dialog is open.
        let mut launched = 0u64;
        let mut finished = 0u64;
        let mut running = 0;
        let first = self.terminal.ok_or("Missing parallel task terminal.")?;
        for (index, id) in std::iter::once((0, first)).chain(self.peers.iter().copied()) {
            launched |= 1 << index;
            let tab = state
                .terminal_manager
                .get(id)
                .ok_or("Parallel task terminal closed. Remaining steps cancelled.")?;
            let Some(status) = tab.session.exit_status() else {
                running += 1;
                continue;
            };
            if !status.success() {
                let reason = status.signal.unwrap_or_else(|| format!("exit {}", status.exit_code));
                return Err(format!(
                    "Parallel task {:?} failed or was interrupted ({reason}). Plan stopped.",
                    self.plan.steps[index].label
                ));
            }
            finished |= 1 << index;
        }
        if running >= MAX_PARALLEL {
            return Ok(None);
        }
        // A lower-numbered step may have become runnable while verifying
        // a different one. Never apply the earlier directory check to it.
        if let Some((index, _)) = &self.checking {
            return Ok(Some(*index));
        }
        if self.peers.len() + 1 == self.plan.parallel {
            return Ok((running == 0).then_some(self.plan.parallel));
        }
        Ok(self.plan.after.iter().enumerate().find_map(|(i, deps)| {
            (launched & (1 << i) == 0 && deps.iter().all(|&d| finished & (1 << d) != 0))
                .then_some(i)
        }))
    }

    fn next(&mut self, state: &mut VsrAppState, next: usize) -> Result<bool, String> {
        if next == self.plan.steps.len() {
            return Ok(true);
        }
        if let Some((index, request)) = &mut self.checking {
            if *index != next {
                return Err("Task order changed. Review the plan again.".into());
            }
            if receive(request)?.is_some() {
                if let Some(build) = &self.build {
                    build.verify(next)?;
                }
                let previous = state
                    .terminal_manager
                    .active_id()
                    .filter(|active| self.terminals().any(|id| id == *active))
                    .or(self.terminal);
                if let Some(watch) = &self.background {
                    if !watch.ready()? {
                        return Err("Background task is no longer ready.".into());
                    }
                }
                let (id, capture) = launch(state, &self.plan, next, previous, self.build.is_some())
                    .map_err(|error| format!("{:?}: {error}", self.plan.steps[next].label))?;
                if self.background.is_some() {
                    if matches!(self.plan.steps[next].matcher, Ok(Some(_))) {
                        problems::clear(state, Some(&self.plan.source.canonical_root));
                    }
                    state.toast(
                        NotificationLevel::Info,
                        "Background task ready. Step 2 is running in the terminal.",
                    );
                }
                if next < self.plan.parallel {
                    debug_assert!(capture.is_none());
                    self.peers.push((next, id));
                } else {
                    self.peers.clear();
                    self.terminal = Some(id);
                    self.capture = capture;
                    self.step = next;
                }
                self.checking = None;
            }
        } else {
            self.checking = Some((next, request(state, checked(self.plan.clone(), next))));
        }
        Ok(false)
    }
}

pub(crate) fn terminate(state: &mut VsrAppState) {
    let Some(mut run) = state.task_runner.active.take() else {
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
    if let Some(message) = run.plan.launch_blocker(state) {
        run.stop(state);
        state.toast(NotificationLevel::Warning, message);
        return;
    }
    match run.advance(state, closing) {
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
            if run.plan.parallel != 0 || run.background.is_some() {
                run.stop(state);
            }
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
