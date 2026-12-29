//! Editor rows are zero-based. Only the DAP boundary uses one-based lines.
use super::{ActivityView, TabContent, VsrAppState};
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use vsr_core::{DocumentId, NotificationLevel};
use vsr_editor::document::{Breakpoint, Breakpoints, EditorDocument};
use vsr_lsp::{DapBreakpoint, DapBreakpointSpec};

mod catalog;
mod storage;
#[cfg(test)]
mod tests;
mod workspace;

#[derive(Debug, Clone, Default)]
pub(crate) struct State {
    pub draft: Option<Draft>,
    pub catalog: catalog::Catalog,
    pub detached: bool,
    /// Window-local preference, independent of stored markers and their approvals.
    pub deactivated: bool,
    serial: u64,
    pending: BTreeMap<PathBuf, u64>,
    pub failed: BTreeMap<PathBuf, String>,
    sent: BTreeMap<PathBuf, Breakpoints>,
    pub issues: BTreeMap<PathBuf, BTreeMap<usize, String>>,
}

impl State {
    pub(super) fn reset_session(&mut self) {
        // The editor can remain open while a short-lived program exits.
        self.sent.clear();
        self.pending.clear();
        self.failed.clear();
        self.issues.clear();
        self.detached = false;
    }

    pub fn syncing(&self) -> bool {
        !self.pending.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Line,
    Expression,
    HitCount,
    Log,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Line => "Line Breakpoint",
            Self::Expression => "Expression",
            Self::HitCount => "Hit Count",
            Self::Log => "Log Message",
        }
    }

    pub fn validate(self, text: &str) -> Result<Breakpoint, &'static str> {
        if self == Self::Line {
            return Ok(Breakpoint::Line);
        }
        if text.trim().is_empty() {
            return Err("Enter a value or choose Line Breakpoint.");
        }
        if text.len() > 2048
            || text.chars().any(|c| {
                c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return Err("Use one line of up to 2048 UTF-8 bytes without control characters.");
        }
        match self {
            Self::Line => Ok(Breakpoint::Line),
            Self::Expression => Ok(Breakpoint::Condition(text.trim().into())),
            Self::Log => Ok(Breakpoint::Log(text.into())),
            Self::HitCount => text
                .trim()
                .parse::<NonZeroU32>()
                .ok()
                .filter(|n| n.get() <= i32::MAX as u32)
                .map(Breakpoint::HitCount)
                .ok_or("Enter a hit count from 1 to 2147483647."),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Draft {
    pub id: DocumentId,
    version: u64,
    pub path: Option<PathBuf>,
    pub name: String,
    pub line: usize,
    pub mode: Mode,
    pub text: String,
    pub focus: bool,
    previous: Option<Breakpoint>,
}

impl Draft {
    fn new(doc: &EditorDocument, line: usize) -> Self {
        let previous = doc.breakpoints.get(line).cloned();
        let (mode, text) = match &previous {
            Some(Breakpoint::Condition(expr) | Breakpoint::PendingCondition(expr)) => {
                (Mode::Expression, expr.clone())
            }
            Some(Breakpoint::HitCount(n)) => (Mode::HitCount, n.to_string()),
            Some(Breakpoint::Log(msg) | Breakpoint::PendingLog(msg)) => (Mode::Log, msg.clone()),
            _ => (Mode::Expression, String::new()),
        };
        Self {
            id: doc.id,
            version: doc.version,
            path: doc.path.clone(),
            name: doc.display_name(),
            line,
            mode,
            text,
            focus: true,
            previous,
        }
    }

    pub fn needs_review(&self) -> bool {
        self.previous.as_ref().is_some_and(Breakpoint::needs_review)
    }

    fn matches(&self, doc: &EditorDocument) -> bool {
        self.id == doc.id
            && self.version == doc.version
            && self.path == doc.path
            && self.line < doc.buffer.len_lines()
            && self.previous.as_ref() == doc.breakpoints.get(self.line)
    }

    pub fn apply(&self, state: &mut VsrAppState) -> Result<(), &'static str> {
        let point = self.mode.validate(&self.text)?;
        if self.needs_review()
            && self.path.as_ref().is_some_and(|path| {
                path.canonicalize().ok().as_ref() != Some(path) || state.check_file_conflict(path)
            })
        {
            return Err(
                "The saved source changed. Review the file before enabling this breakpoint.",
            );
        }
        let doc = state
            .tabs
            .iter_mut()
            .find_map(|tab| match &mut tab.content {
                TabContent::Editor(doc) if self.matches(doc) => Some(doc),
                _ => None,
            })
            .ok_or("The source or breakpoint changed. Edit the breakpoint again.")?;
        doc.breakpoints.set(self.line, point);
        if let Some(path) = &self.path {
            state.sync_breakpoints_for_file(path);
        }
        Ok(())
    }
}

pub(crate) fn description(point: &Breakpoint) -> String {
    match point {
        Breakpoint::Line => "Line breakpoint".into(),
        Breakpoint::Condition(expr) => format!("Break if {expr}"),
        Breakpoint::HitCount(n) => format!("Hit count {n}"),
        Breakpoint::Log(message) => format!("Log {message}"),
        Breakpoint::PendingCondition(_) => {
            "Saved condition disabled. Edit to review and enable.".into()
        }
        Breakpoint::PendingLog(_) => "Saved logpoint disabled. Edit to review and enable.".into(),
    }
}

fn specs(points: &Breakpoints) -> Vec<DapBreakpointSpec> {
    points
        .entries()
        .filter_map(|(line, point)| {
            let spec = DapBreakpointSpec::new(line + 1);
            Some(match point {
                Breakpoint::Line => spec,
                Breakpoint::Condition(expr) => spec.with_condition(expr),
                Breakpoint::HitCount(n) => spec.with_hit_condition(n.to_string()),
                Breakpoint::Log(message) => spec.with_log_message(message),
                Breakpoint::PendingCondition(_) | Breakpoint::PendingLog(_) => return None,
            })
        })
        .collect()
}

impl VsrAppState {
    pub(crate) fn edit_breakpoint(&mut self, index: usize, line: usize) {
        let Some(TabContent::Editor(doc)) = self.tabs.get(index).map(|tab| &tab.content) else {
            return;
        };
        if line >= doc.buffer.len_lines() {
            return;
        }
        self.debug.breakpoints.draft = Some(Draft::new(doc, line));
        self.active_view = ActivityView::Debug;
        self.sidebar_visible = true;
        self.editor_focused = false;
        self.terminal_focused = false;
        self.debug_console_focused = false;
    }

    fn active_breakpoints(&self) -> impl Iterator<Item = (&PathBuf, &Breakpoints)> {
        let catalog = &self.debug.breakpoints.catalog;
        let open = self.tabs.iter().filter_map(move |tab| {
            let TabContent::Editor(doc) = &tab.content else { return None };
            let path = doc.path.as_ref()?;
            if self.conflict_states.contains_key(path)
                || catalog.files.get(path).is_some_and(|e| e.changed())
            {
                return None;
            }
            Some((path, &doc.breakpoints))
        });
        let closed = catalog.files.iter().filter_map(move |(path, entry)| {
            (entry.verified() && !self.has_breakpoint_editor(path)).then_some((path, &entry.points))
        });
        open.chain(closed)
            .filter(|(_, points)| points.entries().any(|(_, point)| !point.needs_review()))
    }

    pub(super) fn debug_breakpoints(&mut self) -> BTreeMap<PathBuf, Vec<DapBreakpointSpec>> {
        self.checkpoint_breakpoints(self.hot_exit_enabled);
        if self.debug.breakpoints.deactivated {
            self.debug.breakpoints.sent.clear();
            self.debug.breakpoints.pending.clear();
            return BTreeMap::new();
        }
        self.verify_breakpoint_sources(&[]);
        let sent = self
            .active_breakpoints()
            .map(|(path, points)| (path.clone(), points.clone()))
            .collect();
        self.debug.breakpoints.sent = sent;
        // Revision zero is reserved for the adapter's initial configuration.
        self.debug.breakpoints.pending =
            self.debug.breakpoints.sent.keys().cloned().map(|p| (p, 0)).collect();
        self.debug
            .breakpoints
            .sent
            .iter()
            .map(|(path, points)| (path.clone(), specs(points)))
            .collect()
    }

    /// User changes persist independently of Hot Exit and a running debugger.
    pub fn sync_breakpoints_for_file(&mut self, path: &Path) {
        if let Some(snapshot) = self.file_snapshots.get(path) {
            for tab in &self.tabs {
                if let TabContent::Editor(doc) = &tab.content {
                    if doc.path.as_deref() == Some(path) {
                        self.debug.breakpoints.catalog.observe(
                            doc,
                            *snapshot,
                            self.hot_exit_enabled,
                        );
                        break;
                    }
                }
            }
        }
        self.debug.breakpoints.catalog.flush();
        self.sync_all_breakpoints();
    }

    /// This also runs during repaints. Compare shared marker snapshots only.
    /// Clearing the last marker sends an empty replacement to a live adapter.
    pub fn sync_all_breakpoints(&mut self) {
        if !self.dap_host.has_session() || self.debug.breakpoints.detached {
            return;
        }
        if self.debug.breakpoints.deactivated {
            if !self.debug.breakpoints.sent.is_empty() {
                for path in std::mem::take(&mut self.debug.breakpoints.sent).into_keys() {
                    self.replace_breakpoints(path, Breakpoints::default());
                }
            }
            return;
        }
        let sent = &self.debug.breakpoints.sent;
        let mut changed = Vec::new();
        let mut seen = 0;
        for (path, points) in self.active_breakpoints() {
            let previous = sent.get(path);
            seen += usize::from(previous.is_some());
            if previous != Some(points) {
                changed.push((path.clone(), points.clone()));
            }
        }
        if seen != sent.len() {
            for path in sent.keys() {
                if !self.active_breakpoints().any(|(current, _)| current == path) {
                    changed.push((path.clone(), Breakpoints::default()));
                }
            }
        }
        for (path, points) in changed {
            self.replace_breakpoints(path, points);
        }
    }

    fn replace_breakpoints(&mut self, path: PathBuf, points: Breakpoints) {
        let state = &mut self.debug.breakpoints;
        state.issues.remove(&path);
        state.failed.remove(&path);
        state.serial = state.serial.wrapping_add(1).max(1);
        let revision = state.serial;
        state.pending.insert(path.clone(), revision);
        let queued = self.dap_host.replace_breakpoints(&path, specs(&points), revision);
        if points.is_empty() {
            state.sent.remove(&path);
        } else {
            state.sent.insert(path.clone(), points);
        }
        if !queued {
            self.breakpoint_failure(path, revision, "Breakpoint queue closed.".into());
        }
    }

    pub(crate) fn toggle_breakpoints_active(&mut self) {
        let off = !self.debug.breakpoints.deactivated;
        self.debug.breakpoints.deactivated = off;
        if !off && self.dap_host.has_session() && !self.debug.breakpoints.detached {
            self.verify_breakpoint_sources(&[]);
        }
        self.sync_all_breakpoints();
        let message = if off {
            "Breakpoints and logpoints deactivated for this workspace."
        } else {
            "Breakpoints activated. Saved expressions still require review."
        };
        if self.debug.breakpoints.failed.is_empty() {
            self.toast(
                NotificationLevel::Info,
                if self.dap_host.has_session() && self.debug.breakpoints.syncing() {
                    "Updating breakpoints in the debugger…"
                } else {
                    message
                },
            );
        }
    }

    pub(crate) fn retry_breakpoints(&mut self) {
        if !self.dap_host.has_session() || self.debug.breakpoints.detached {
            return;
        }
        if !self.debug.breakpoints.deactivated {
            self.verify_breakpoint_sources(&[]);
        }
        self.sync_all_breakpoints();
        // Use the current desired set. An earlier failed request may contain
        // expressions that have since been removed or returned to review.
        for path in std::mem::take(&mut self.debug.breakpoints.failed).into_keys() {
            let points = self.debug.breakpoints.sent.get(&path).cloned().unwrap_or_default();
            self.replace_breakpoints(path, points);
        }
    }

    pub(super) fn breakpoint_failure(&mut self, path: PathBuf, revision: u64, message: String) {
        let state = &mut self.debug.breakpoints;
        if state.detached && revision == 0 {
            self.toast(
                NotificationLevel::Warning,
                "The debugger could not clear previous workspace breakpoints. Restart debugging.",
            );
            return;
        }
        if state.pending.get(&path) != Some(&revision) {
            return;
        }
        state.pending.remove(&path);
        self.debug.console_lines.push(format!("[error] {message}"));
        state.failed.insert(path, message);
        self.toast(NotificationLevel::Warning, "The debugger rejected a breakpoint update. Previous stops may still be active. See Run and Debug.");
    }

    pub(super) fn record_breakpoints(
        &mut self,
        path: PathBuf,
        revision: u64,
        requested: Vec<DapBreakpointSpec>,
        reply: Vec<DapBreakpoint>,
    ) {
        if self.debug.breakpoints.pending.get(&path) != Some(&revision)
            || self.debug.breakpoints.sent.get(&path).map(specs).unwrap_or_default() != requested
        {
            return;
        }
        self.debug.breakpoints.pending.remove(&path);
        self.debug.breakpoints.failed.remove(&path);
        let mut issues = BTreeMap::new();
        self.debug.console_lines.push(format!(
            "Breakpoints set in {}: {} verified",
            path.display(),
            reply.iter().filter(|p| p.verified).count()
        ));
        for (spec, response) in requested.iter().zip(reply) {
            if !response.verified {
                let message = response.message.unwrap_or_else(|| "Breakpoint not verified.".into());
                self.debug.console_lines.push(format!(
                    "[warning] {}:{} · {message}",
                    path.display(),
                    spec.line
                ));
                issues.insert(spec.line.saturating_sub(1), message);
            }
        }
        if !issues.is_empty() {
            self.debug.breakpoints.issues.insert(path, issues);
        } else {
            self.debug.breakpoints.issues.remove(&path);
        }
    }
}
