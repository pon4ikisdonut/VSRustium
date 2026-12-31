//! Only visible explorers can schedule a static scan. Python declarations
//! stay separate from the runnable cases returned by an approved collector.
mod python;
#[cfg(test)]
mod tests;

use super::runner::node::discovery;
use super::{publish_diagnostics, Action, Explorer, Provider, VsrAppState};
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
        Provider::Extension => false,
        Provider::Python | Provider::Pytest => {
            extension == Some("py")
                || matches!(name, "pytest.ini" | "pyproject.toml" | "setup.cfg" | "tox.ini")
        }
    }
}

struct Scan<T = discovery::Inventory> {
    cancel: Arc<AtomicBool>,
    result: oneshot::Receiver<io::Result<T>>,
}

impl<T> Drop for Scan<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn scan(root: &Path, cancel: &Arc<AtomicBool>) -> io::Result<discovery::Inventory> {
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
    Ok(index)
}

pub(super) struct Auto {
    pub enabled: bool,
    python: python::Preview,
    due: Option<Instant>,
    scan: Option<Scan>,
    notice: Option<String>,
    stale: bool,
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
            python: python::Preview::default(),
            due: Some(Instant::now()),
            scan: None,
            notice: None,
            stale: false,
        }
    }

    pub fn pause(&mut self) {
        self.python.pause();
        if self.scan.take().is_some() {
            self.due = Some(Instant::now());
        }
    }

    pub fn fresh(&mut self) {
        self.stale = false;
        self.due = None;
        self.notice = None;
    }

    pub(super) fn stale(&self) -> bool {
        self.stale
    }

    pub(super) fn invalidate(&mut self) {
        self.stale = true;
    }
}

impl Explorer {
    fn files_changed(&mut self, paths: &[PathBuf], now: Instant) {
        if self.root.as_os_str().is_empty() {
            return;
        }
        let ordinary = command_path(&self.root).ok();
        if self.provider.uses_python() {
            let ordinary = ordinary.as_deref().map(Path::new);
            if paths.iter().any(|path| {
                path.strip_prefix(&self.root)
                    .ok()
                    .or_else(|| path.strip_prefix(ordinary?).ok())
                    .is_some_and(|path| python::relevant(self.provider, path))
            }) {
                self.auto.python.changed(now);
            }
        }
        if self.provider != Provider::Node && self.tests.is_empty() && self.pending.is_none() {
            return;
        }
        let measuring =
            matches!(self.pending.as_ref().map(|p| &p.action), Some(Action::Coverage(_)));
        let mut echo = None;
        let matched = paths.iter().any(|path| {
            path.strip_prefix(&self.root)
                .ok()
                .or_else(|| path.strip_prefix(Path::new(ordinary.as_deref()?)).ok())
                .is_some_and(|relative| {
                    if self
                        .continuous
                        .as_ref()
                        .is_some_and(|session| session.saved_echo(relative, &mut echo))
                    {
                        return false;
                    }
                    relevant(self.provider, relative)
                        || (self.provider == Provider::Node
                            && self.continuous.is_some()
                            && !vsr_workspace::should_ignore_watch_path(relative)
                            && (matches!(
                                relative.extension().and_then(|ext| ext.to_str()),
                                Some("js" | "mjs" | "cjs" | "ts" | "mts" | "cts")
                            ) || matches!(
                                relative.file_name().and_then(|f| f.to_str()),
                                Some("package.json" | "package-lock.json" | "tsconfig.json")
                            )))
                        || (self.provider == Provider::Extension
                            && (self.adapter.tracks(relative)
                                // The old index is retired during a reviewed refresh.
                                || self.continuous.as_ref().is_some_and(|s| s.adapter_source(relative))
                                || self.coverage.measured_file(relative)
                                || (measuring
                                    && !vsr_workspace::should_ignore_watch_path(relative))))
                        || (self.provider == Provider::Node
                            && (self.coverage.measured_file(relative)
                                || (measuring
                                    && !vsr_workspace::should_ignore_watch_path(relative)
                                    && matches!(
                                        relative.extension().and_then(|ext| ext.to_str()),
                                        Some("js" | "mjs" | "cjs" | "ts" | "mts" | "cts")
                                    ))))
                })
        });
        if !matched {
            return;
        }
        self.auto.stale = true;
        let on_save = self.continuous.take().is_some();
        self.debug_review = None;
        self.coverage.clear_generated();
        if let Some(pending) = &mut self.pending {
            pending.changed = true;
            if on_save
                || (self.provider != Provider::Extension
                    && matches!(pending.action, Action::Coverage(_) | Action::File(_)))
            {
                if let Some(cancel) = pending.cancel.take() {
                    let _ = cancel.send(());
                }
            }
        }
        // Dropping the old receiver also rejects results queued before this edit.
        self.auto.scan = None;
        self.auto.due = Some(now + DEBOUNCE);
        self.auto.notice = None;
    }

    fn accept_scan(&mut self, state: &mut VsrAppState, mut index: discovery::Inventory) {
        let omitted = index.carry_results(&self.root, std::mem::take(&mut self.tests));
        let discovery::Inventory { tests, skipped, .. } = index;
        self.auto.fresh();
        if skipped > 0 {
            self.auto.notice = Some(format!("Skipped {skipped} oversized or unsupported files."));
        }
        if omitted > 0 {
            let notice = self.auto.notice.get_or_insert_default();
            if !notice.is_empty() {
                notice.push(' ');
            }
            notice.push_str(&format!("Omitted {omitted} cached results due to index limits."));
        }
        self.status = if tests.is_empty() { "No static tests found" } else { "Discovered" };
        self.tests = tests;
        if matches!(self.last, Some(Action::File(_)))
            || matches!(&self.last, Some(Action::Selected(ids)) if ids.iter().any(|id| !self.tests.contains_key(id)))
        {
            self.last = None;
        }
        self.tree.rebuild(self.provider, &self.tests);
        publish_diagnostics(state, &self.tests);
    }

    fn local_view_active(&self, state: &VsrAppState) -> bool {
        self.provider == Provider::Node
            && visible(state)
            && self.pending.is_none()
            && state.active_root() == Some(&self.root)
    }

    pub(super) fn can_discover_local(&self, state: &VsrAppState) -> bool {
        self.local_view_active(state) && self.auto.scan.is_none()
    }

    fn tick_auto(&mut self, state: &mut VsrAppState, ctx: &Context, now: Instant) {
        if !self.local_view_active(state) || self.continuous.is_some() {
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
                Ok(index) => self.accept_scan(state, index),
                Err(error) => self.auto.notice = Some(format!("Static discovery failed. {error}")),
            }
            return;
        }
        // Manual Discover shares this worker even when automatic refresh is off.
        if !self.auto.enabled {
            return;
        }
        let Some(due) = self.auto.due else { return };
        if due > now {
            ctx.request_repaint_after(due - now);
            return;
        }
        self.discover_local(state, ctx);
    }

    pub(super) fn discover_local(&mut self, state: &VsrAppState, ctx: &Context) {
        if !self.can_discover_local(state) {
            return;
        }
        self.continuous = None;
        self.auto.due = None;
        self.auto.notice = None;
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
        if self.provider.uses_python() {
            if visible(state)
                && state.active_root() == Some(&self.root)
                && !state.remote.is_mounted()
                && self.pending.is_none()
            {
                self.auto.python.show(
                    state,
                    ui,
                    self.provider,
                    &mut self.auto.enabled,
                    self.tests.is_empty(),
                );
            } else {
                self.auto.python.pause();
            }
        }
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
                ui.horizontal_wrapped(|ui| {
                    ui.weak("Scanning local test files…");
                    if ui.button("Cancel").clicked() {
                        self.auto.scan = None;
                        self.auto.notice = Some("Static discovery cancelled.".into());
                    }
                });
            } else if let Some(notice) = &self.auto.notice {
                ui.colored_label(state.palette.warning_fg, notice);
            }
        }
        if self.auto.stale()
            && self.auto.scan.is_none()
            && (self.provider != Provider::Node || !self.auto.enabled)
        {
            ui.weak("Files changed. Use Discover to refresh the test list.");
        }
    }
}
