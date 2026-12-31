//! Read-only snapshots for the current workspace session. Keep no runner, command,
//! controller, executable, environment, full output stream or reusable selection.
mod compare;
#[cfg(test)]
mod tests;
mod view;

use super::{coverage, Action, Case, Explorer, Provider, Report, Source, Status, Target, TestId};
use crate::state::VsrAppState;
use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf};
use std::sync::Weak;
use std::time::Duration;

const MAX_RUNS: usize = 8;
const MAX_ROWS: usize = 1024;
const MAX_BYTES: usize = 256 * 1024;
const MAX_PATH: usize = 4096;
const MAX_LABEL: usize = 512;
const MAX_MESSAGE: usize = 2048;

struct Workspace {
    session: Weak<()>,
    identity: Option<PathBuf>,
}

#[derive(Default)]
pub(super) struct History {
    workspace: Option<Workspace>,
    runs: VecDeque<Run>,
    next_number: u64,
    view: Option<view::View>,
}

impl History {
    pub fn len(&self) -> usize {
        self.runs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    pub(super) fn hide(&mut self) {
        self.view = None;
    }

    pub fn visible(&self) -> bool {
        self.view.is_some()
    }

    // The workspace token is renewed by set_folders, including a reopen at
    // the same path. A different active editor alone must not erase history.
    pub fn bind(&mut self, state: &VsrAppState) -> bool {
        if self.workspace.as_ref().is_some_and(|workspace| {
            state.git.valid(&workspace.session)
                && workspace.identity.as_ref() == state.workspace_id()
        }) {
            return false;
        }
        let changed = self.workspace.is_some();
        if changed {
            *self = Self::default();
        }
        self.workspace = Some(Workspace {
            session: state.git.session(),
            identity: state.workspace_id().cloned(),
        });
        changed
    }

    pub fn revoke_adapter(&mut self) {
        self.runs.retain(|run| run.provider != Provider::Extension);
        self.view = None;
    }

    pub fn push(&mut self, mut run: Run) -> u64 {
        self.next_number += 1;
        run.number = self.next_number;
        self.runs.push_front(run);
        self.runs.truncate(MAX_RUNS);
        self.next_number
    }
}

impl Explorer {
    pub(super) fn record_run(&mut self, action: &Action, report: &mut Report) -> Option<u64> {
        let run = Run::capture(self, action, report)?;
        let number = self.history.push(run);
        let run = &self.history.runs[0];
        if matches!(action, Action::File(_))
            && !run.incomplete
            && run.counts.failed > 0
            && run.counts.missing == 0
            && run.rows.len() == run.counts.total()
            && run.rows.len() == report.tests.len()
        {
            // Match before merging with the old tree. An unrelated later
            // selection must never steal a failure's link to its own run.
            let rows: std::collections::BTreeMap<_, _> =
                run.rows.iter().enumerate().filter_map(|(i, row)| Some((row.key?, i))).collect();
            if rows.len() == run.rows.len() {
                let mut budget = compare::KEY_BUDGET;
                for (id, case) in &mut report.tests {
                    if let Some(index) = compare::key(id, case, None, &mut budget)
                        .and_then(|key| rows.get(&key).copied())
                    {
                        case.result = Some(ResultLink { number, index });
                    }
                }
            }
        }
        Some(number)
    }

    fn current_output_run(&self) -> Option<&Run> {
        let run = self.history.runs.front()?;
        (self.output_run == Some(run.number)
            && self.pending.is_none()
            && !self.auto.stale()
            && self.status == run.status
            && self.root == run.root
            && self.provider == run.provider
            && self.in_container == run.in_container)
            .then_some(run)
    }
}

#[derive(Debug, Clone, Copy)]
pub(in crate::testing) struct ResultLink {
    pub number: u64,
    index: usize,
}

impl History {
    pub(in crate::testing) fn retained(&self, number: u64) -> bool {
        self.runs.iter().any(|run| run.number == number)
    }
}

#[derive(Default)]
struct Counts {
    passed: usize,
    failed: usize,
    skipped: usize,
    missing: usize,
}

impl Counts {
    fn total(&self) -> usize {
        self.passed + self.failed + self.skipped + self.missing
    }
}

pub(super) struct Run {
    number: u64,
    finished: chrono::DateTime<chrono::Local>,
    elapsed: Option<Duration>,
    root: PathBuf,
    provider: Provider,
    in_container: bool,
    origin: Option<compare::Origin>,
    kind: &'static str,
    status: &'static str,
    incomplete: bool,
    coverage_error: Box<str>,
    runner_error: Box<str>,
    counts: Counts,
    rows: Vec<Row>,
}

struct Row {
    key: Option<compare::Key>,
    name: Box<str>,
    group: Box<str>,
    status: Status,
    message: Box<str>,
    // Relative to Run::root. Only resolved on an explicit click.
    source: Option<Source>,
    failure_location: bool,
}

fn clipped(text: &str, limit: usize) -> Box<str> {
    let cut = text.len() > limit;
    let end = if cut {
        vsr_syntax::floor_char_boundary(text, limit - '…'.len_utf8())
    } else {
        text.len()
    };
    let mut result = text[..end].replace(char::is_control, " ");
    if cut {
        result.push('…');
    }
    result.into_boxed_str()
}

fn group(id: &TestId, case: &Case) -> Box<str> {
    let (parent, parts) = match &id.target {
        Target::Python => return Box::default(),
        Target::Cargo(target) => return clipped(&target.label(), MAX_LABEL),
        Target::Node { file, suite } => (file.as_ref(), suite.as_ref()),
        Target::Extension { controller, parents } => (controller.as_ref(), parents.as_ref()),
    };
    let mut label = clipped(parent, MAX_LABEL).into_string();
    for (depth, part) in parts.iter().enumerate() {
        if label.len() >= MAX_LABEL {
            break;
        }
        label.push_str(" › ");
        label.push_str(&clipped(case.group_label(depth + 1, part), MAX_LABEL));
    }
    clipped(&label, MAX_LABEL)
}

fn location(root: &Path, source: &Source) -> Option<Source> {
    let path = source.path.strip_prefix(root).ok()?;
    if path.as_os_str().is_empty()
        || path.as_os_str().len() > MAX_PATH
        || !(1..=i32::MAX as usize).contains(&source.line)
        || path.components().any(|part| !matches!(part, Component::Normal(_)))
    {
        return None;
    }
    Some(Source { path: path.to_owned(), line: source.line })
}

impl Row {
    fn capture(root: &Path, id: &TestId, case: &Case, previous: Option<&Case>) -> Self {
        let failed = case.status == Status::Failed;
        let failure = case.failure.as_ref().filter(|_| failed);
        let failure_source = failure.and_then(|error| error.source.as_ref());
        let source = if case.node_duplicate
            || previous.is_some_and(|case| case.node_duplicate)
            || matches!(case.status, Status::Missing | Status::Ready)
        {
            None
        } else {
            failure_source.or(case.source.as_ref()).or_else(|| previous?.source.as_ref())
        };
        let message = match case.status {
            Status::Failed => failure
                .map(|error| error.message.trim())
                .filter(|text| !text.is_empty())
                .unwrap_or("The runner reported a failure without a message."),
            Status::Missing | Status::Ready => "The selected test did not report a result.",
            _ => "",
        };
        Self {
            key: None,
            name: clipped(case.label(id), MAX_LABEL),
            group: group(id, case),
            status: case.status,
            message: clipped(message, MAX_MESSAGE),
            source: source.and_then(|source| location(root, source)),
            failure_location: failure_source.is_some(),
        }
    }

    fn bytes(&self) -> usize {
        self.key.as_ref().map_or(0, |key| key.len())
            + self.name.len()
            + self.group.len()
            + self.message.len()
            + self.source.as_ref().map_or(0, |source| source.path.as_os_str().len())
    }
}

impl Run {
    pub fn capture(model: &Explorer, action: &Action, report: &Report) -> Option<Self> {
        if matches!(report.status, "Cancelled" | "Could not run tests")
            || model.root.as_os_str().len() > MAX_PATH
        {
            return None;
        }
        let (kind, selected) = match action {
            Action::Discover => return None,
            Action::All => ("Run All", None),
            Action::Selected(ids) if report.on_save => ("Run on Save", Some(ids)),
            Action::Selected(ids) => ("Run Selected", Some(ids)),
            Action::File(plan) if plan.node_catalog.is_some() => {
                let kind = if report.on_save { "Run on Save" } else { "Run Selected" };
                (kind, Some(&plan.selection.ids))
            }
            Action::File(plan) if plan.cursor.as_ref().is_some_and(|run| run.from_gutter) => {
                ("Run from Gutter", Some(&plan.selection.ids))
            }
            Action::File(plan) if plan.cursor.is_some() => {
                ("Run at Cursor", Some(&plan.selection.ids))
            }
            Action::File(plan) => ("Run File", Some(&plan.selection.ids)),
            Action::Coverage(selection) => ("Coverage", Some(&selection.ids)),
        };
        let mut run = Self {
            number: 0,
            finished: chrono::Local::now(),
            elapsed: report.elapsed,
            root: model.root.clone(),
            provider: model.provider,
            in_container: model.in_container,
            origin: compare::Origin::capture(model, action),
            kind,
            status: report.status,
            incomplete: report.incomplete,
            coverage_error: match &report.coverage {
                Some(Err(error)) => clipped(error, MAX_MESSAGE),
                _ => Box::default(),
            },
            runner_error: Box::default(),
            counts: Counts::default(),
            rows: Vec::new(),
        };
        if let Some(ids) = selected {
            // A repeated requested ID would reuse a single report twice.
            if run.origin.is_some() && !ids.windows(2).all(|pair| pair[0] < pair[1]) {
                let mut seen = std::collections::BTreeSet::new();
                if ids.iter().any(|id| !seen.insert(id)) {
                    run.origin = None;
                }
            }
            let missing = Case { status: Status::Missing, ..Case::default() };
            let cases = ids.iter().map(|id| (id, report.tests.get(id).unwrap_or(&missing)));
            run.collect(cases, Some(&model.tests), &report.output);
        } else {
            run.collect(report.tests.iter(), None, &report.output);
        }
        Some(run)
    }

    fn collect<'a>(
        &mut self,
        cases: impl Iterator<Item = (&'a TestId, &'a Case)> + Clone,
        previous: Option<&super::Cases>,
        output: &str,
    ) {
        // Count the entire reply. A large passing suite cannot crowd late
        // failures out of the bounded, separately owned detail list.
        for (_, case) in cases.clone() {
            match case.status {
                Status::Failed => self.counts.failed += 1,
                Status::Passed => self.counts.passed += 1,
                Status::Skipped => self.counts.skipped += 1,
                Status::Missing | Status::Ready => self.counts.missing += 1,
            }
        }
        // A compiler or test launcher may fail before reporting any failed
        // cases. Keep only a short, plain-text tail for that failure.
        if self.status == "Failed" && self.counts.failed == 0 {
            let output = output.trim_end();
            let start = output.len().saturating_sub(MAX_MESSAGE - 3);
            let start = vsr_syntax::floor_char_boundary(output, start);
            self.runner_error = clipped(&output[start..], MAX_MESSAGE);
        }
        let mut bytes =
            self.root.as_os_str().len() + self.coverage_error.len() + self.runner_error.len();
        if let Some(compare::Origin::Python(key)) = &self.origin {
            bytes += key.len();
        }
        let mut key_budget = compare::KEY_BUDGET;
        for failed in [true, false] {
            for (id, case) in cases.clone().filter(|(_, c)| (c.status == Status::Failed) == failed)
            {
                if self.rows.len() == MAX_ROWS {
                    return;
                }
                let old = previous.and_then(|old| old.get(id));
                let mut row = Row::capture(&self.root, id, case, old);
                if self.origin.is_some() {
                    row.key = compare::key(id, case, old, &mut key_budget);
                }
                bytes += row.bytes();
                if bytes > MAX_BYTES {
                    return;
                }
                self.rows.push(row);
            }
        }
    }

    fn resolve(&self, state: &VsrAppState, source: &Source) -> Option<Source> {
        if state.active_root() != Some(&self.root)
            || self.root.canonicalize().ok()? != self.root
            || !state.folders.is_empty() && !state.folders.iter().any(|(p, _)| p == &self.root)
        {
            return None;
        }
        let path = coverage::local_file(&self.root, &source.path).ok()?;
        (path == self.root.join(&source.path)).then_some(Source { path, line: source.line })
    }
}
