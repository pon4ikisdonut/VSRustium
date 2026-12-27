//! Editor rows are zero-based. Only the DAP boundary uses one-based lines.
use super::{ActivityView, TabContent, VsrAppState};
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use vsr_core::DocumentId;
use vsr_editor::document::{Breakpoint, Breakpoints, EditorDocument};
use vsr_lsp::{DapBreakpoint, DapBreakpointSpec};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Default)]
pub(crate) struct State {
    pub draft: Option<Draft>,
    sent: BTreeMap<PathBuf, Breakpoints>,
    pub issues: BTreeMap<PathBuf, BTreeMap<usize, String>>,
}

impl State {
    pub(super) fn reset_session(&mut self) {
        // The editor can remain open while a short-lived program exits.
        self.sent.clear();
        self.issues.clear();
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
        if text.len() > 2048 || text.chars().any(char::is_control) {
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
            Some(Breakpoint::Condition(expr)) => (Mode::Expression, expr.clone()),
            Some(Breakpoint::HitCount(n)) => (Mode::HitCount, n.to_string()),
            Some(Breakpoint::Log(msg)) => (Mode::Log, msg.clone()),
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

    fn matches(&self, doc: &EditorDocument) -> bool {
        self.id == doc.id
            && self.version == doc.version
            && self.path == doc.path
            && self.line < doc.buffer.len_lines()
            && self.previous.as_ref() == doc.breakpoints.get(self.line)
    }

    pub fn apply(&self, state: &mut VsrAppState) -> Result<(), &'static str> {
        let point = self.mode.validate(&self.text)?;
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
    }
}

fn specs(points: &Breakpoints) -> Vec<DapBreakpointSpec> {
    points
        .entries()
        .map(|(line, point)| {
            let spec = DapBreakpointSpec::new(line + 1);
            match point {
                Breakpoint::Line => spec,
                Breakpoint::Condition(expr) => spec.with_condition(expr),
                Breakpoint::HitCount(n) => spec.with_hit_condition(n.to_string()),
                Breakpoint::Log(message) => spec.with_log_message(message),
            }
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

    pub(super) fn debug_breakpoints(&mut self) -> BTreeMap<PathBuf, Vec<DapBreakpointSpec>> {
        let sent = &mut self.debug.breakpoints.sent;
        sent.clear();
        for tab in &self.tabs {
            if let TabContent::Editor(doc) = &tab.content {
                if let Some(path) = doc.path.as_ref().filter(|_| !doc.breakpoints.is_empty()) {
                    sent.insert(path.clone(), doc.breakpoints.clone());
                }
            }
        }
        sent.iter().map(|(path, points)| (path.clone(), specs(points))).collect()
    }

    /// Send an empty replacement for the last removed marker, including on tab close.
    pub fn sync_breakpoints_for_file(&mut self, path: &Path) {
        if !self.dap_host.has_session() {
            return;
        }
        let points = self
            .tabs
            .iter()
            .find_map(|tab| match &tab.content {
                TabContent::Editor(doc) if doc.path.as_deref() == Some(path) => {
                    Some(&doc.breakpoints)
                }
                _ => None,
            })
            .filter(|points| !points.is_empty());
        self.debug.breakpoints.issues.remove(path);
        match points {
            Some(points) => {
                self.debug.breakpoints.sent.insert(path.to_owned(), points.clone());
                self.dap_host.set_breakpoints_spec(path, &specs(points));
            }
            None => {
                self.debug.breakpoints.sent.remove(path);
                self.dap_host.set_breakpoints_spec(path, &[]);
            }
        }
    }

    /// Compare shared marker snapshots so ordinary repaints and typing do not
    /// issue DAP requests. This also covers undo, hidden tabs and Save As.
    pub fn sync_all_breakpoints(&mut self) {
        if !self.dap_host.has_session() {
            return;
        }
        let sent = &self.debug.breakpoints.sent;
        let mut changed = Vec::new();
        let mut seen = 0;
        for tab in &self.tabs {
            let TabContent::Editor(doc) = &tab.content else { continue };
            let Some(path) = &doc.path else { continue };
            let current = (!doc.breakpoints.is_empty()).then_some(&doc.breakpoints);
            let previous = sent.get(path);
            seen += usize::from(previous.is_some());
            if previous != current {
                changed.push(path.clone());
            }
        }
        if seen != sent.len() {
            for path in sent.keys() {
                if !self.tabs.iter().any(|tab| matches!(&tab.content, TabContent::Editor(doc) if doc.path.as_ref() == Some(path))) {
                    changed.push(path.clone());
                }
            }
        }
        for path in changed {
            self.sync_breakpoints_for_file(&path);
        }
    }

    pub(super) fn record_breakpoints(
        &mut self,
        path: PathBuf,
        requested: Vec<DapBreakpointSpec>,
        reply: Vec<DapBreakpoint>,
    ) {
        if self.debug.breakpoints.sent.get(&path).map(specs).unwrap_or_default() != requested {
            return;
        }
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
