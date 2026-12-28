//! A terminal binding identifies a candidate, never permission to launch it.
//! F5 only inspects a selected destination. Approval is consumed once, and
//! every successful check returns to the UI thread before starting stdio.
#[cfg(all(test, target_os = "linux"))]
mod live;
mod plan;
#[cfg(test)]
mod tests;
mod ui;

use super::{commands, language::Mount, Config, Route, VsrAppState};
use crate::launch::{Selection, Target};
use plan::Plan;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Input {
    route: Route,
    label: String,
    target: Target,
    file: Option<PathBuf>,
}

impl Input {
    fn capture(state: &VsrAppState) -> Result<Self, String> {
        if !state.debug.container.selected || state.dap_host.has_session() {
            return Err("Choose Dev Container in Run and Debug first.".into());
        }
        let route = state.container_shell.as_ref().ok_or(
            "In Dev Containers, select a trusted running container and choose Use for New Terminals.")?;
        if !cfg!(target_os = "linux")
            || state.remote.is_mounted()
            || state.workspace_file.is_some()
            || state.folders.len() != 1
            || state.folders[0].0 != route.root
            || state.workspace_root.as_ref() != Some(&route.root)
            || !commands::valid_id(&route.id)
        {
            return Err(
                "Open one local Linux project folder with its own running Dev Container.".into()
            );
        }
        let Selection::Named(target) = &state.debug.launch.selection else {
            return Err("Select a named Python launch in .vscode/launch.json. Manual launches are local only.".into());
        };
        Ok(Self {
            route: route.clone(),
            label: state.folders[0].1.clone(),
            target: target.clone(),
            file: state.active_doc().and_then(|doc| doc.path.clone()),
        })
    }

    fn current(&self, state: &VsrAppState) -> bool {
        Self::capture(state).as_ref().ok() == Some(self)
    }
}

type Reply = Result<(Plan, Instant), String>;

#[derive(Debug, Clone)]
struct Pending {
    input: Input,
    approved: bool,
    result: Arc<Mutex<oneshot::Receiver<Reply>>>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Controller {
    // Remain selected even if the terminal disconnects. F5 cannot fall
    // through to a local interpreter when a container is no longer available.
    pub selected: bool,
    review: Option<Plan>,
    pending: Option<Pending>,
    running: Option<(Route, Arc<()>)>,
}

impl Controller {
    pub(crate) fn reviewing(&self) -> bool {
        self.pending.is_some() || self.review.is_some()
    }

    pub(crate) fn cancel(&mut self) {
        self.review = None;
        self.pending = None;
    }

    pub(crate) fn reset(&mut self) {
        self.cancel();
        self.running = None;
    }

    pub(crate) fn label(&self) -> Option<String> {
        self.running.as_ref().map(|(route, _)| format!("Dev Container · {}", &route.id[..12]))
    }

    pub(crate) fn allows_frame(&self, path: &Path) -> bool {
        self.running.as_ref().is_none_or(|(route, _)| {
            path.starts_with(&route.root)
                && path.is_file()
                && path.canonicalize().ok().as_deref() == Some(path)
        })
    }
}

impl VsrAppState {
    pub(crate) fn review_container_debug(&mut self) {
        self.debug.launch.cancel_review();
        if self.debug.container.pending.is_some() || self.debug.container.review.is_some() {
            return;
        }
        match Input::capture(self) {
            Ok(input) => self.inspect_container_debug(input, None),
            Err(error) => self.debug.report_error(error),
        }
    }

    fn approve_container_debug(&mut self) {
        let Some(plan) = self.debug.container.review.take() else { return };
        if let Err(error) = plan.verify(self) {
            self.debug.report_error(error);
            return;
        }
        self.inspect_container_debug(plan.input.clone(), Some(plan));
    }

    fn inspect_container_debug(&mut self, input: Input, approval: Option<Plan>) {
        let (mut tx, rx) = oneshot::channel();
        self.debug.container.pending = Some(Pending {
            input: input.clone(),
            approved: approval.is_some(),
            result: Arc::new(Mutex::new(rx)),
        });
        self.debug.status_message = "Checking Dev Container…".into();
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn(async move {
            let result = tokio::select! {
                _ = tx.closed() => return,
                result = input.inspect(approval.as_ref()) => result.map(|plan| (plan, Instant::now())),
            };
            if tx.send(result).is_ok() {
                if let Some(cb) = repaint { cb(); }
            }
        });
    }

    pub(crate) fn poll_container_debug(&mut self) {
        let controller = &self.debug.container;
        if let Some((route, _)) = &controller.running {
            if self.container_shell.as_ref() != Some(route)
                || self.workspace_root.as_ref() != Some(&route.root)
                || self.workspace_file.is_some()
                || self.folders.len() != 1
                || self.folders[0].0 != route.root
                || self.remote.is_mounted()
            {
                self.stop_container_debug();
            }
            return;
        }
        let input = controller
            .review
            .as_ref()
            .map(|p| &p.input)
            .or_else(|| controller.pending.as_ref().map(|job| &job.input));
        if input.is_some_and(|i| !i.current(self)) {
            self.debug.container.cancel();
            self.debug
                .report_error("The active file, launch or container changed. Review again.".into());
            return;
        }
        let Some(job) = controller.pending.as_ref() else { return };
        let approved = job.approved;
        let result = match job.result.lock().unwrap_or_else(|e| e.into_inner()).try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(oneshot::error::TryRecvError::Closed) => {
                Err("Container inspection was interrupted.".into())
            }
        };
        self.debug.container.pending = None;
        let result = result.and_then(|(plan, checked)| {
            if checked.elapsed() > Duration::from_secs(5) {
                return Err("The Docker inspection expired. Review the container again.".into());
            }
            if approved {
                plan.start(self)
            } else {
                plan.verify(self)?;
                self.debug.container.review = Some(plan);
                self.debug.status_message.clear();
                Ok(())
            }
        });
        if let Err(error) = result {
            if approved {
                self.debug.reset_session();
            }
            self.debug.report_error(error);
        }
    }

    pub(crate) fn stop_container_debug(&mut self) {
        if self.debug.container.running.is_some() {
            self.stop_debug_session();
        } else if self.debug.container.reviewing() {
            self.debug.container.cancel();
            self.debug.status_message = "Dev Container changed. Review the new target.".into();
        }
    }
}
