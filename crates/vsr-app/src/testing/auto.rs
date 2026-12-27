//! File events invalidate the explorer, but only a visible JS/TS view can
//! schedule work. This path calls the static parser directly, never a runner.
#[cfg(test)]
mod tests;

use super::runner::node::discovery;
use super::{publish_diagnostics, Action, Cases, Explorer, Provider, Target, VsrAppState};
use crate::state::{ActivityView, Overlay};
use crate::tasks::variables::command_path;
use egui::{Context, Ui};
use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const DEBOUNCE: Duration = Duration::from_millis(300);

pub(super) fn visible(state: &VsrAppState) -> bool {
    state.overlay == Overlay::Testing
        || (state.sidebar_visible && state.active_view == ActivityView::Testing)
}

/// Reuse the existing workspace watcher without keeping a closed explorer alive.
#[derive(Default)]
pub(crate) struct Watch(Weak<Mutex<Explorer>>);

impl Watch {
    pub(super) fn observe(&mut self, model: &Arc<Mutex<Explorer>>) {
        self.0 = Arc::downgrade(model);
    }

    pub(crate) fn changed(&self, paths: &[PathBuf]) {
        if let Some(stored) = self.0.upgrade() {
            stored.lock().unwrap_or_else(|e| e.into_inner()).files_changed(paths, Instant::now());
        }
    }
}

fn relevant(provider: Provider, path: &Path) -> bool {
    if vsr_workspace::should_ignore_watch_path(path)
        || path.iter().any(|part| matches!(part.to_str(), Some(".git" | ".venv" | "__pycache__")))
    {
        return false;
    }
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    let extension = path.extension().and_then(|ext| ext.to_str());
    match provider {
        Provider::Node => {
            discovery::language(path).is_some()
                || matches!(name, ".gitignore" | ".ignore" | "test" | "tests" | "__tests__")
        }
        // Cargo can create its own lockfile while listing tests.
        Provider::Rust => extension == Some("rs") || name == "Cargo.toml",
        Provider::Python | Provider::Pytest => {
            extension == Some("py")
                || matches!(name, "pytest.ini" | "pyproject.toml" | "setup.cfg" | "tox.ini")
        }
    }
}

struct Scan {
    cancel: Arc<AtomicBool>,
    result: oneshot::Receiver<io::Result<(Cases, usize)>>,
}

impl Drop for Scan {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn scan(root: &Path, cancel: &Arc<AtomicBool>) -> io::Result<(Cases, usize)> {
    if root.canonicalize()? != root {
        return Err(io::Error::other("Workspace folder changed. Reopen it to discover tests."));
    }
    let mut index = discovery::scan(root, cancel, &BTreeSet::new())?;
    let mut cache = HashMap::new();
    for case in index.tests.values_mut() {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        case.validate_sources(root, &mut cache);
    }
    Ok((index.tests, index.skipped))
}

pub(super) struct Auto {
    pub enabled: bool,
    due: Option<Instant>,
    scan: Option<Scan>,
    notice: Option<String>,
    // None means invalidate all results, including after a large watcher batch.
    changes: Option<BTreeSet<PathBuf>>,
}

impl Default for Auto {
    fn default() -> Self {
        Self::new(true)
    }
}

impl Auto {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            due: Some(Instant::now()),
            scan: None,
            notice: None,
            changes: Some(BTreeSet::new()),
        }
    }

    pub fn pause(&mut self) {
        if self.scan.take().is_some() {
            self.due = Some(Instant::now());
        }
    }

    pub fn fresh(&mut self) {
        self.changes = Some(BTreeSet::new());
        self.due = None;
        self.notice = None;
    }

    fn stale(&self) -> bool {
        self.changes.as_ref().is_none_or(|paths| !paths.is_empty())
    }
}

impl Explorer {
    fn files_changed(&mut self, paths: &[PathBuf], now: Instant) {
        if self.root.as_os_str().is_empty()
            || (self.provider != Provider::Node && self.tests.is_empty() && self.pending.is_none())
        {
            return;
        }
        let ordinary = command_path(&self.root).ok();
        let mut matched = false;
        for path in paths {
            let relative = path
                .strip_prefix(&self.root)
                .ok()
                .or_else(|| path.strip_prefix(Path::new(ordinary.as_deref()?)).ok());
            let Some(relative) = relative.filter(|path| relevant(self.provider, path)) else {
                continue;
            };
            matched = true;
            let Some(changes) = &mut self.auto.changes else { break };
            if self.provider != Provider::Node
                || changes.len() >= 128
                || discovery::language(relative).is_none()
            {
                self.auto.changes = None;
                break;
            }
            changes.insert(relative.to_owned());
        }
        if !matched {
            return;
        }
        self.debug_review = None;
        if let Some(pending) = &mut self.pending {
            pending.changed = true;
        }
        // Dropping the old receiver also rejects results queued before this edit.
        self.auto.scan = None;
        self.auto.due = Some(now + DEBOUNCE);
        self.auto.notice = None;
    }

    fn accept_scan(&mut self, state: &mut VsrAppState, mut tests: Cases, skipped: usize) {
        if let Some(changed) = &self.auto.changes {
            for (id, case) in &mut tests {
                let Target::Node { file, .. } = &id.target else { continue };
                if !changed.contains(Path::new(file.as_ref())) {
                    if let Some(previous) = self.tests.get_mut(id) {
                        case.status = previous.status;
                        case.failure = previous.failure.take();
                    }
                }
            }
        }
        self.auto.fresh();
        if skipped > 0 {
            self.auto.notice = Some(format!("Skipped {skipped} oversized or unsupported files."));
        }
        self.status = if tests.is_empty() { "No static tests found" } else { "Discovered" };
        self.tests = tests;
        if matches!(&self.last, Some(Action::Selected(ids)) if ids.iter().any(|id| !self.tests.contains_key(id)))
        {
            self.last = None;
        }
        self.tree.rebuild(self.provider, &self.tests);
        publish_diagnostics(state, &self.tests);
    }

    fn tick_auto(&mut self, state: &mut VsrAppState, ctx: &Context, now: Instant) {
        if self.provider != Provider::Node
            || !self.auto.enabled
            || !visible(state)
            || self.pending.is_some()
            || state.active_root() != Some(&self.root)
        {
            self.auto.pause();
            return;
        }
        if let Some(scan) = &mut self.auto.scan {
            let result = match scan.result.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => return,
                Err(_) => Err(io::Error::other("Static discovery stopped.")),
                Ok(result) => result,
            };
            self.auto.scan = None;
            match result {
                Ok((tests, skipped)) => self.accept_scan(state, tests, skipped),
                Err(error) => self.auto.notice = Some(format!("Auto Discover failed. {error}")),
            }
            return;
        }
        let Some(due) = self.auto.due else { return };
        if due > now {
            ctx.request_repaint_after(due - now);
            return;
        }
        self.auto.due = None;
        let (tx, result) = oneshot::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.auto.scan = Some(Scan { cancel: cancel.clone(), result });
        let root = self.root.clone();
        let ctx = ctx.clone();
        state.runtime.spawn_blocking(move || {
            if tx.send(scan(&root, &cancel)).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn auto_discovery(&mut self, state: &mut VsrAppState, ui: &mut Ui) {
        if self.provider == Provider::Node {
            if ui
                .checkbox(&mut self.auto.enabled, "Auto Discover")
                .on_hover_text("Refresh saved local JS and TS tests without running project code.")
                .changed()
            {
                self.auto.pause();
                self.auto.due = Some(Instant::now());
                self.auto.notice = None;
            }
            self.tick_auto(state, ui.ctx(), Instant::now());
            if self.auto.scan.is_some() {
                ui.weak("Scanning local test files…");
            } else if let Some(notice) = &self.auto.notice {
                ui.colored_label(state.palette.warning_fg, notice);
            }
        }
        if self.auto.stale() && (self.provider != Provider::Node || !self.auto.enabled) {
            ui.weak("Files changed. Use Discover to refresh the test list.");
        }
    }
}
