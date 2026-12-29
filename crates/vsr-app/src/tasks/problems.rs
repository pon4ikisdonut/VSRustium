//! Diagnostics belong to the last matched local plan in each folder. Collect
//! the approved command's output only. A cancelled plan publishes nothing.
mod output;
mod report;
mod source;
#[cfg(test)]
mod tests;

use super::picker::{receive, request, Pending};
use super::Plan;
use crate::state::{TabContent, VsrAppState};
use output::Output;
pub(super) use report::Report;
use source::{Scope, Stamp};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vsr_core::{Diagnostic, NotificationLevel};
use vsr_terminal::TerminalSpawnOptions;
use vsr_workspace::FileSnapshot;

const PREFIX: &str = "VSRustium Task · ";

pub(crate) fn owns(diagnostic: &Diagnostic) -> bool {
    diagnostic.source.as_deref().is_some_and(|name| name.starts_with(PREFIX))
}

pub(super) struct Capture {
    output: Arc<Mutex<Output>>,
    scope: Option<Scope>,
    exited: Option<Instant>,
    parsing: Option<Pending<Report>>,
}

impl Capture {
    pub fn attach(
        state: &VsrAppState,
        plan: &Plan,
        step: usize,
        options: &mut TerminalSpawnOptions,
    ) -> Option<Self> {
        if !matches!(plan.steps[step].matcher, Ok(Some(_))) {
            return None;
        }
        let scope =
            if state.remote.contains_path(&plan.root) { None } else { Scope::new(plan, step) };
        // Do not collect even a prefix of a remote or out-of-folder process.
        let output = if scope.is_some() { Output::observe(options) } else { Arc::default() };
        Some(Self { output, scope, exited: None, parsing: None })
    }

    // Called only after the original child's actual exit. Never infer success
    // from the end of the reader stream. The Windows console may outlive it.
    pub fn finish(
        &mut self,
        state: &VsrAppState,
        plan: &Arc<Plan>,
        step: usize,
        report: &mut Report,
    ) -> Result<bool, String> {
        if let Some(rx) = &mut self.parsing {
            let Some(parsed) = receive(rx)? else { return Ok(false) };
            *report = parsed;
            return Ok(true);
        }
        let Some(scope) = self.scope.take() else {
            report.warn("Problems require a working directory inside the local task folder.");
            return Ok(true);
        };
        let mut output = self.output.lock().map_err(|_| "Task output is unavailable.")?;
        let elapsed = self.exited.get_or_insert_with(Instant::now).elapsed();
        if !output.complete && !output.overflow && elapsed < Duration::from_millis(500) {
            self.scope = Some(scope);
            return Ok(false);
        }
        let bytes = std::mem::take(&mut *output);
        drop(output);
        // Detach the weak PTY observer before doing any matching.
        self.output = Arc::default();
        let pending = std::mem::take(report);
        let plan = plan.clone();
        self.parsing = Some(request(state, async move {
            let worker =
                tokio::task::spawn_blocking(move || pending.scan(&plan, step, scope, bytes));
            tokio::time::timeout(Duration::from_secs(4), worker)
                .await
                .map_err(|_| "Problem matching timed out.")?
                .map_err(|_| "Problem matching stopped.")?
        }));
        Ok(false)
    }
}

#[derive(Default)]
pub(super) struct Registry {
    files: HashMap<PathBuf, (Stamp, usize)>,
}

fn remove(state: &mut VsrAppState, path: &Path) {
    state.task_runner.problems.files.remove(path);
    if let Some(diagnostics) = state.workspace_diagnostics.get_mut(path) {
        diagnostics.retain(|d| !owns(d));
        if diagnostics.is_empty() {
            state.workspace_diagnostics.remove(path);
        }
    }
    for tab in &mut state.tabs {
        let TabContent::Editor(doc) = &mut tab.content else { continue };
        if doc.path.as_deref() == Some(path) && doc.diagnostics.iter().any(owns) {
            let mut next = doc.diagnostics.clone();
            next.retain(|d| !owns(d));
            doc.set_diagnostics(next);
        }
    }
}

pub(super) fn clear(state: &mut VsrAppState, root: Option<&Path>) {
    let paths = state
        .task_runner
        .problems
        .files
        .iter()
        .filter(|(_, (stamp, _))| root.is_none_or(|root| root == stamp.root()))
        .map(|(path, _)| path.clone())
        .collect::<Vec<_>>();
    for path in paths {
        remove(state, &path);
    }
}

fn open_files_current(state: &VsrAppState, path: &Path, stamp: &Stamp) -> bool {
    state.tabs.iter().all(|tab| {
        let TabContent::Editor(doc) = &tab.content else { return true };
        doc.path.as_deref() != Some(path)
            || (!doc.is_dirty() && state.file_snapshots.get(path) == Some(&stamp.snapshot))
    })
}

impl Report {
    pub(super) fn publish(mut self, state: &mut VsrAppState) -> String {
        if !self.enabled {
            return String::new();
        }
        let mut total: usize = state.task_runner.problems.files.values().map(|(_, n)| n).sum();
        let mut added = 0;
        for (path, group) in std::mem::take(&mut self.groups) {
            let count = group.diagnostics.len();
            if count + total > 2048 || state.task_runner.problems.files.len() >= 512 {
                self.warn("Workspace problem limit reached.");
                break;
            }
            if !group.stamp.current(&path)
                || !open_files_current(state, &path, &group.stamp)
                || state.remote.contains_path(&path)
            {
                self.warn("Skipped unsaved or changed problem locations.");
                continue;
            }
            for tab in &mut state.tabs {
                let TabContent::Editor(doc) = &mut tab.content else { continue };
                if doc.path.as_ref() == Some(&path) {
                    let mut next = doc.diagnostics.clone();
                    next.extend_from_slice(&group.diagnostics);
                    doc.set_diagnostics(next);
                }
            }
            state.workspace_diagnostics.entry(path.clone()).or_default().extend(group.diagnostics);
            state.task_runner.problems.files.insert(path, (group.stamp, count));
            added += count;
            total += count;
        }
        let mut message = format!(" Problems: {added} (Ctrl+Shift+M).");
        if let Some(reason) = self.warning {
            message.push(' ');
            message.push_str(&reason);
        }
        message
    }
}

/// The hot path is an in-memory lookup per open tab, with no filesystem work.
pub(super) fn edited(state: &mut VsrAppState) {
    let registry = &state.task_runner.problems.files;
    if registry.is_empty() {
        return;
    }
    let stale = state
        .tabs
        .iter()
        .filter_map(|tab| {
            let TabContent::Editor(doc) = &tab.content else { return None };
            let path = doc.path.as_ref()?;
            let (stamp, _) = registry.get(path)?;
            (doc.is_dirty() || state.file_snapshots.get(path) != Some(&stamp.snapshot))
                .then(|| path.clone())
        })
        .collect::<Vec<_>>();
    for path in stale {
        remove(state, &path);
    }
}

pub(crate) fn changed(state: &mut VsrAppState, paths: &[PathBuf]) {
    let registry = &state.task_runner.problems.files;
    if registry.is_empty() {
        return;
    }
    let changed = paths.iter().map(PathBuf::as_path).collect::<std::collections::HashSet<_>>();
    let stale = registry
        .iter()
        .filter(|(path, (stamp, _))| {
            (changed.contains(path.as_path()) || changed.contains(stamp.source()))
                && !stamp.current(path)
        })
        .map(|(path, _)| path.clone())
        .collect::<Vec<_>>();
    for path in stale {
        remove(state, &path);
    }
}

pub(crate) fn opened(state: &mut VsrAppState, path: &Path, snapshot: &FileSnapshot) {
    if state
        .task_runner
        .problems
        .files
        .get(path)
        .is_some_and(|(stamp, _)| stamp.snapshot != *snapshot)
    {
        remove(state, path);
    }
}

/// A Jump carries the exact capture to the file worker. No filesystem I/O
/// is needed to invalidate a pending jump on a new report or folder.
#[derive(Clone)]
pub(crate) struct Jump(Stamp);

impl Jump {
    pub(crate) fn prepare(state: &VsrAppState, path: &Path) -> Option<Self> {
        let (stamp, _) = state.task_runner.problems.files.get(path)?;
        let jump = Self(stamp.clone());
        jump.valid(state, path).then_some(jump)
    }

    pub(crate) fn current(&self, path: &Path, snapshot: &FileSnapshot) -> bool {
        self.0.snapshot == *snapshot && self.0.current(path)
    }

    pub(crate) fn valid(&self, state: &VsrAppState, path: &Path) -> bool {
        let stamp = &self.0;
        (state.workspace_root.as_deref() == Some(stamp.root())
            || state.folders.iter().any(|(root, _)| root == stamp.root()))
            && !state.remote.contains_path(path)
            && open_files_current(state, path, stamp)
            && state
                .task_runner
                .problems
                .files
                .get(path)
                .is_some_and(|(active, _)| active.same_capture(stamp))
    }
}

pub(crate) fn stale(state: &mut VsrAppState, path: &Path) {
    remove(state, path);
    state.toast(NotificationLevel::Warning, "Task location changed. Run the task again.");
}

/// A formerly regular file can become an out-of-folder link after a build.
/// Never feed such a path to the general-purpose editor open routine.
pub(crate) fn can_jump(state: &mut VsrAppState, path: &Path) -> bool {
    let valid = Jump::prepare(state, path).is_some_and(|jump| {
        jump.0.current(path)
            && FileSnapshot::capture(path).is_ok_and(|current| current == jump.0.snapshot)
    });
    if !valid {
        stale(state, path);
    }
    valid
}
