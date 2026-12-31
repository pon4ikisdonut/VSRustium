//! Test Explorer. Executing project code requires trust in the active folder.
pub(crate) mod adapter;
mod auto;
mod cargo;
mod commands;
mod continuous;
pub(crate) use continuous::manual_save;
mod coverage;
pub(crate) use coverage::{editor_coverage, visit_missed};
mod current;
pub(crate) use commands::RunCommand;
pub(crate) use current::{gutter::Gutter, run_at_cursor, run_current_file};
mod debug;
pub(crate) use debug::debug_at_cursor;
mod history;
mod runner;
#[cfg(test)]
mod tests;
mod tree;

use crate::state::{Overlay, TabContent, VsrAppState};
use crate::ui::icons;
pub(crate) use auto::Watch;
use egui::{Button, Context, ScrollArea, Ui};
use runner::{Report, Runner};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tree::Tree;
use vsr_core::{Diagnostic, DiagnosticSeverity, NotificationLevel, Position, Range};

const TEST_SOURCE: &str = "VSRustium Test Explorer";
type Cases = BTreeMap<TestId, Case>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Cargo(Arc<cargo::CargoTarget>),
    Python,
    Node { file: Arc<str>, suite: Arc<[String]> },
    Extension { controller: Arc<str>, parents: Arc<[String]> },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct TestId {
    target: Target,
    name: Arc<str>,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Provider {
    #[default]
    Rust,
    Python,
    Pytest,
    Node,
    Extension,
}

impl Provider {
    fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust · Cargo",
            Self::Python => "Python · unittest",
            Self::Pytest => "Python · pytest",
            Self::Node => "JS / TS · node:test",
            Self::Extension => "Extension adapter",
        }
    }

    fn uses_python(self) -> bool {
        matches!(self, Self::Python | Self::Pytest)
    }
}

#[derive(Clone)]
enum Action {
    Discover,
    All,
    Selected(Vec<TestId>),
    File(Arc<current::Plan>),
    Coverage(Arc<coverage::Selection>),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    #[default]
    Ready,
    Passed,
    Failed,
    Skipped,
    #[serde(skip)]
    Missing,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct Source {
    path: PathBuf,
    line: usize,
}

impl Source {
    fn validate(&mut self, root: &Path, cache: &mut HashMap<PathBuf, Option<PathBuf>>) -> bool {
        if self.line == 0 || self.line > i32::MAX as usize {
            return false;
        }
        let path = cache.entry(self.path.clone()).or_insert_with(|| {
            let path = root.join(&self.path);
            if !path.starts_with(root)
                || path.components().any(|c| c == std::path::Component::ParentDir)
            {
                return None;
            }
            let path = path.canonicalize().ok()?;
            (path.starts_with(root) && path.is_file()).then_some(path)
        });
        let Some(path) = path else { return false };
        self.path.clone_from(path);
        true
    }

    fn open(&self, state: &mut VsrAppState) {
        if self.path.canonicalize().as_ref().ok() == Some(&self.path) && self.path.is_file() {
            state.open_file_at(&self.path, self.line, 1);
        } else {
            state.toast(NotificationLevel::Warning, "Test source changed. Discover again.");
        }
    }
}

#[derive(Debug, Deserialize)]
struct Failure {
    message: String,
    source: Option<Source>,
}

#[derive(Default, Debug, Deserialize)]
struct Case {
    status: Status,
    source: Option<Source>,
    failure: Option<Failure>,
    // Only the local, byte-verified file runner can link a saved result.
    #[serde(skip)]
    result: Option<history::ResultLink>,
    // Only the local reader may associate results with scanned source bytes.
    #[serde(skip)]
    node_revision: Option<Arc<[u8; 32]>>,
    // Only a complete, unambiguous static entry may supply a cursor target.
    #[serde(skip)]
    node_call: Option<runner::node::discovery::Call>,
    #[serde(skip)]
    python_revision: Option<Arc<[u8; 32]>>,
    #[serde(skip)]
    cargo_catalog: Option<Arc<cargo::Catalog>>,
    // At least two runtime results share this exact file, suite and name.
    #[serde(skip)]
    node_duplicate: bool,
    // Repeated reports for one Python ID cannot establish a history transition.
    #[serde(skip)]
    python_duplicate: bool,
    // Stable extension IDs are independent of these display labels.
    #[serde(skip)]
    adapter_labels: Option<Arc<[String]>>,
}

impl Case {
    fn label<'a>(&'a self, id: &'a TestId) -> &'a str {
        self.adapter_labels
            .as_ref()
            .and_then(|names| names.last())
            .map_or(id.name.as_ref(), String::as_str)
    }

    fn group_label<'a>(&'a self, depth: usize, fallback: &'a str) -> &'a str {
        self.adapter_labels
            .as_ref()
            .and_then(|names| names.get(depth))
            .map_or(fallback, String::as_str)
    }

    fn validate_sources(&mut self, root: &Path, cache: &mut HashMap<PathBuf, Option<PathBuf>>) {
        if self.source.as_mut().is_some_and(|s| !s.validate(root, cache)) {
            self.source = None;
        }
        if let Some(error) = &mut self.failure {
            if error.source.as_mut().is_some_and(|s| !s.validate(root, cache)) {
                error.source = None;
            }
        }
    }

    fn failed_at(&self) -> Option<&Source> {
        if self.status != Status::Failed {
            return None;
        }
        self.failure.as_ref().and_then(|f| f.source.as_ref()).or(self.source.as_ref())
    }
}

/// Incoming language-server batches replace only language-server diagnostics.
pub(crate) fn merge_diagnostics(
    previous: Option<&Vec<Diagnostic>>,
    mut incoming: Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    incoming.extend(
        previous
            .into_iter()
            .flatten()
            .filter(|d| d.source.as_deref() == Some(TEST_SOURCE) || crate::tasks::problems::owns(d))
            .cloned(),
    );
    incoming
}

fn publish_diagnostics(state: &mut VsrAppState, tests: &Cases) {
    let mut failures = HashMap::<_, Vec<Diagnostic>>::new();
    for (id, case) in tests {
        let Some(source) = case.failed_at() else { continue };
        let row = source.line - 1;
        let message = case.failure.as_ref().map_or("Test failed", |f| &f.message);
        let prefix = match &id.target {
            Target::Cargo(t) => format!("{} · ", t.label()),
            Target::Node { suite, .. } if !suite.is_empty() => format!("{} · ", suite.join(" › ")),
            Target::Extension { controller, .. } => {
                format!("{} · ", case.group_label(0, controller))
            }
            _ => String::new(),
        };
        let diagnostic = Diagnostic::new(
            Range::new(Position::new(row, 0), Position::new(row, 1)),
            DiagnosticSeverity::Error,
            format!("{prefix}{}: {message}", case.label(id)),
        )
        .with_source(TEST_SOURCE);
        failures.entry(source.path.clone()).or_default().push(diagnostic);
    }
    for tab in &mut state.tabs {
        let TabContent::Editor(doc) = &mut tab.content else { continue };
        let Some(path) = &doc.path else { continue };
        if failures.contains_key(path)
            || doc.diagnostics.iter().any(|d| d.source.as_deref() == Some(TEST_SOURCE))
        {
            let mut next = doc.diagnostics.clone();
            next.retain(|d| d.source.as_deref() != Some(TEST_SOURCE));
            next.extend(failures.get(path).into_iter().flatten().cloned());
            doc.set_diagnostics(next);
        }
    }
    state.workspace_diagnostics.retain(|_, diagnostics| {
        let empty = diagnostics.is_empty();
        diagnostics.retain(|d| d.source.as_deref() != Some(TEST_SOURCE));
        empty || !diagnostics.is_empty()
    });
    for (path, diagnostics) in failures {
        state.workspace_diagnostics.entry(path).or_default().extend(diagnostics);
    }
}

struct Pending {
    action: Action,
    changed: bool,
    result: oneshot::Receiver<Report>,
    cancel: Option<oneshot::Sender<()>>,
}

#[derive(Default)]
struct Explorer {
    root: PathBuf,
    provider: Provider,
    trusted: bool,
    in_container: bool,
    route: Option<crate::containers::Route>,
    python: String,
    tests: Cases,
    tree: Tree,
    last: Option<Action>,
    status: &'static str,
    output: String,
    lines: Vec<std::ops::Range<usize>>,
    history: history::History,
    // History survives a change of editor root or runner. Output does not.
    output_run: Option<u64>,
    pending: Option<Pending>,
    auto: auto::Auto,
    debug_review: Option<debug::Review>,
    continuous: Option<continuous::Session>,
    coverage: coverage::Panel,
    adapter: adapter::Binding,
    live: Option<adapter::Live>,
}

impl Explorer {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            python: if cfg!(windows) { "python" } else { "python3" }.into(),
            ..Self::default()
        }
    }

    fn clear_preview(&mut self) {
        // Restore the committed selection before validating a coverage reply.
        if self.live.take().is_some() {
            self.tree.progress(self.provider, &self.tests, None);
        }
    }

    fn stop(&mut self) {
        self.stop_continuous();
        self.clear_preview();
        self.auto.pause();
        self.debug_review = None;
        if let Some(cancel) = self.pending.as_mut().and_then(|p| p.cancel.take()) {
            self.status = "Cancelling…";
            let _ = cancel.send(());
        }
    }

    fn route<'a>(&self, state: &'a VsrAppState) -> Option<&'a crate::containers::Route> {
        state.container_shell.as_ref().filter(|r| self.in_container && r.root == self.root)
    }

    fn reset_if_changed(&mut self, state: &mut VsrAppState) {
        if self.history.bind(state)
            || state
                .active_root()
                .map_or(!self.root.as_os_str().is_empty(), |root| *root != self.root)
        {
            self.stop();
            let mut next = Self::new(state.active_root().cloned().unwrap_or_default());
            next.history = std::mem::take(&mut self.history);
            next.auto.enabled = self.auto.enabled;
            if self.provider == Provider::Node {
                next.provider = Provider::Node;
                next.in_container = self.in_container;
                next.route = next.route(state).cloned();
            } else if self.provider == Provider::Extension {
                next.provider = Provider::Extension;
            }
            *self = next;
            publish_diagnostics(state, &self.tests);
        } else if self.adapter.revoked(state) {
            self.stop();
            self.history.revoke_adapter();
            *self = Self {
                provider: Provider::Extension,
                status: "Extension stopped or changed. Choose an adapter again.",
                history: std::mem::take(&mut self.history),
                ..Self::new(self.root.clone())
            };
            publish_diagnostics(state, &self.tests);
        } else if self.route.as_ref() != self.route(state) {
            self.stop();
            self.coverage.clear_generated();
            *self = Self {
                root: self.root.clone(),
                provider: self.provider,
                in_container: self.in_container,
                route: self.route(state).cloned(),
                python: std::mem::take(&mut self.python),
                auto: auto::Auto::new(self.auto.enabled),
                coverage: std::mem::take(&mut self.coverage),
                history: std::mem::take(&mut self.history),
                ..Self::default()
            };
            publish_diagnostics(state, &self.tests);
        }
    }

    fn can_start(&self) -> bool {
        self.trusted
            && self.pending.is_none()
            && (!self.provider.uses_python() || self.in_container || !self.python.trim().is_empty())
    }

    fn start(&mut self, app: &VsrAppState, ctx: &Context, action: Action) {
        if self.provider == Provider::Extension {
            return;
        }
        // Keep the untrusted path separate from every executable runner.
        if self.provider == Provider::Node && matches!(action, Action::Discover) {
            self.discover_local(app, ctx);
            return;
        }
        if !self.can_start()
            || app.active_root() != Some(&self.root)
            || self.route.as_ref() != self.route(app)
        {
            return;
        }
        if let (Provider::Node, Action::Selected(ids)) = (self.provider, &action) {
            if let Err(message) = runner::node::validate_known(ids, &self.tests) {
                self.status = message;
                return;
            }
        }
        if let Action::File(plan) = &action {
            if !plan.current(self, app) {
                self.status = current::CHANGED;
                return;
            }
        }
        if let Action::Coverage(selection) = &action {
            if !selection.current(self, app) {
                self.status = "Coverage selection changed. Select the tests again.";
                return;
            }
            self.coverage = coverage::Panel::default();
        } else {
            self.coverage.clear_generated();
        }
        // Explicit runs replace the on-save session. Its own save path restores
        // consent only after starting the exact reviewed plan.
        self.continuous = None;
        self.auto.pause();
        self.debug_review = None;
        let runner = Runner {
            root: self.root.clone(),
            provider: self.provider,
            in_container: self.in_container,
            route: self.route.clone(),
            python: self.python.clone(),
        };
        let (cancel, rx) = oneshot::channel();
        let (tx, result) = oneshot::channel();
        self.status = match action {
            Action::Discover => "Discovering…",
            Action::File(ref plan) if plan.cursor.as_ref().is_some_and(|run| run.from_gutter) => {
                "Running test from gutter…"
            }
            Action::File(ref plan) if plan.cursor.is_some() => "Running test at cursor…",
            Action::File(_) => "Running current file…",
            Action::Coverage(_) => "Running with coverage…",
            _ => "Running…",
        };
        self.pending =
            Some(Pending { action: action.clone(), changed: false, result, cancel: Some(cancel) });
        self.output.clear();
        self.lines.clear();
        let ctx = ctx.clone();
        app.runtime.spawn(async move {
            let _ = tx.send(runner.run(action, rx).await);
            ctx.request_repaint();
        });
    }

    fn poll(&mut self, state: &mut VsrAppState) {
        self.reset_if_changed(state);
        self.check_continuous(state);
        debug::discard_stale(self, state);
        self.coverage.poll();
        let Some(mut pending) = self.pending.take() else { return };
        self.output_run = None;
        if let Action::File(plan) = &pending.action {
            if pending.changed || (pending.cancel.is_some() && !plan.current(self, state)) {
                pending.changed = true;
                if let Some(cancel) = pending.cancel.take() {
                    let _ = cancel.send(());
                }
            }
        }
        let mut result = pending.result.try_recv();
        if matches!(result, Err(oneshot::error::TryRecvError::Empty))
            && !pending.changed
            && pending.cancel.is_some()
        {
            if let Some(live) = &mut self.live {
                match live.poll(state, &self.adapter, matches!(pending.action, Action::Coverage(_)))
                {
                    Some(true) => self.tree.progress(self.provider, &self.tests, Some(live)),
                    Some(false) => {}
                    None => self.clear_preview(),
                }
            }
        } else if pending.changed
            || pending.cancel.is_none()
            || result.is_err()
            || matches!(pending.action, Action::Coverage(_))
        {
            self.clear_preview();
        }
        if let Ok(report) = &mut result {
            // A partial reply ends Continuous Run. Remember what started this
            // run before that happens. A manual rerun reuses the same plan.
            report.on_save = self.continuous.is_some();
        }
        if !matches!(result, Err(oneshot::error::TryRecvError::Empty)) {
            if self.provider == Provider::Extension
                && matches!(pending.action, Action::Discover)
                && self.continuous.is_some()
            {
                self.finish_adapter_refresh(state, &pending, result.ok());
                return;
            }
            self.finish_continuous(&pending, result.as_ref().ok());
        }
        match result {
            Ok(report) => {
                if pending.changed && matches!(pending.action, Action::File(_)) {
                    self.status = current::CHANGED;
                    return;
                }
                if pending.changed && matches!(pending.action, Action::Discover) {
                    self.status = "Files changed during discovery";
                    return;
                }
                // A reply can already be queued when Cancel reaches the UI.
                // Never publish its history, diagnostics or last selection.
                if pending.cancel.is_none() {
                    self.status =
                        if pending.changed && matches!(pending.action, Action::Coverage(_)) {
                            "Coverage target changed. Discover again."
                        } else {
                            "Cancelled"
                        };
                    return;
                }
                if self.provider == Provider::Extension && pending.changed {
                    self.status = "Adapter sources changed. Discover again.";
                    return;
                }
                if let Action::Coverage(selection) = &pending.action {
                    if pending.changed || !selection.current(self, state) {
                        self.status = "Coverage target changed. Discover again.";
                        return;
                    }
                }
                if !pending.changed
                    && matches!(pending.action, Action::Discover | Action::All)
                    && !matches!(report.status, "Cancelled" | "Could not run tests")
                {
                    self.auto.fresh();
                }
                self.receive(pending.action, report);
                publish_diagnostics(state, &self.tests);
            }
            Err(oneshot::error::TryRecvError::Empty) => self.pending = Some(pending),
            Err(_) if pending.cancel.is_none() => self.status = "Cancelled",
            Err(_) => self.status = "Worker stopped",
        }
    }

    fn receive(&mut self, action: Action, mut report: Report) {
        // Snapshot only this reply, before selected cases merge with the live tree.
        self.output_run = self.record_run(&action, &mut report);
        if matches!(action, Action::Coverage(_)) && report.status != "Cancelled" {
            self.coverage.generated(report.coverage.take(), &report.output);
        }
        self.status = report.status;
        self.output = report.output;
        self.lines.clear();
        let mut start = 0;
        for line in self.output.split_inclusive('\n').take(50_000) {
            let end = start + line.trim_end_matches(['\r', '\n']).len();
            self.lines.push(start..end);
            start += line.len();
        }
        if self.status == "Cancelled" || self.status == "Could not run tests" {
            self.clear_preview();
            return;
        }
        // Rebuild directly from the reply. A user may already have selected
        // a newly failed test which was hidden before the preview.
        self.live = None;
        if self.provider == Provider::Extension && matches!(action, Action::Discover) {
            self.adapter.index = report.adapter_index;
            // Same IDs can now belong to different tagged profiles.
            self.last = None;
        }
        let file_run = matches!(action, Action::File(_));
        let selected = match action {
            Action::File(plan) => {
                let ids = plan.selection.ids.clone();
                self.last = Some(Action::File(plan));
                Some(ids)
            }
            Action::Selected(ids) => Some(ids),
            Action::Coverage(selection) => Some(selection.ids.clone()),
            Action::All => {
                self.last = Some(Action::All);
                None
            }
            Action::Discover => {
                if matches!(self.last, Some(Action::File(_))) {
                    self.last = None;
                }
                None
            }
        };
        if let Some(ids) = selected {
            for id in &ids {
                let mut case = report
                    .tests
                    .remove(id)
                    .unwrap_or_else(|| Case { status: Status::Missing, ..Case::default() });
                if case.source.is_none() {
                    case.source = self.tests.get(id).and_then(|old| old.source.clone());
                }
                if let Some(old) = self.tests.get(id).filter(|old| old.source == case.source) {
                    case.python_revision.clone_from(&old.python_revision);
                    case.cargo_catalog.clone_from(&old.cargo_catalog);
                    if old.node_revision == case.node_revision {
                        case.node_call = old.node_call;
                    }
                }
                self.tests.insert(id.clone(), case);
            }
            // Rerun repeats the IDs. Only the explicit coverage action measures them.
            if !file_run {
                self.last = (self.provider != Provider::Extension
                    || ids.iter().all(|id| self.adapter.allows(id, false)))
                .then_some(Action::Selected(ids));
            }
        } else {
            self.tests = report.tests;
        }
        self.tree.rebuild(self.provider, &self.tests);
    }
}

/// Continue polling while the user is in the editor. Switching folders revokes trust
/// and drops the old receiver before any stale result can publish diagnostics.
pub(crate) fn poll(state: &mut VsrAppState, ctx: &Context) {
    let id = egui::Id::new("test-explorer");
    if let Some(stored) = ctx.data(|d| d.get_temp::<Arc<Mutex<Explorer>>>(id)) {
        let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
        if !auto::visible(state) {
            model.auto.pause();
        }
        model.poll(state);
    }
}

pub(crate) fn sidebar(state: &mut VsrAppState, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    render(state, &ctx, Some(ui));
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    render(state, ctx, None);
}

fn explorer(state: &mut VsrAppState, ctx: &Context) -> Arc<Mutex<Explorer>> {
    let id = egui::Id::new("test-explorer");
    let stored = ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Explorer>>>(id).clone());
    state.test_watch.observe(&stored);
    stored
}

fn render(state: &mut VsrAppState, ctx: &Context, panel: Option<&mut Ui>) {
    let id = egui::Id::new("test-explorer");
    let stored = explorer(state, ctx);
    let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
    model.poll(state);
    if let Some(ui) = panel {
        let close = ScrollArea::vertical()
            .id_salt(("testing-side", model.history.visible()))
            .show(ui, |ui| {
                egui::Frame::new().inner_margin(8.).show(ui, |ui| draw(ui, state, &mut model)).inner
            })
            .inner;
        if close {
            model.stop();
            model.trusted = false;
            state.sidebar_visible = false;
        }
        return;
    }
    let dialog = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 70.).clamp(240., 900.));
        // Keep the controls in place when results arrive or a filter hides
        // rows. Otherwise the modal remembers the small, empty first frame.
        if state.active_root().is_some() {
            ui.set_height((ctx.screen_rect().height() - 64.).clamp(100., 720.));
        }
        ScrollArea::vertical()
            .id_salt(("testing-dialog", model.history.visible()))
            .show(ui, |ui| draw(ui, state, &mut model))
            .inner
    });
    if dialog.inner || dialog.should_close() {
        model.stop();
        model.trusted = false;
        state.overlay = Overlay::None;
    }
}

fn settings(ui: &mut Ui, state: &mut VsrAppState, model: &mut Explorer) {
    let label = state
        .folders
        .iter()
        .find(|(path, _)| path == &model.root)
        .map(|(_, name)| name.as_str())
        .or_else(|| model.root.file_name()?.to_str())
        .unwrap_or("Workspace");
    let path = crate::tasks::variables::command_path(&model.root)
        .unwrap_or_else(|_| model.root.to_string_lossy());
    ui.add(egui::Label::new(egui::RichText::new(label).strong()).truncate())
        .on_hover_text(path.as_ref());
    ui.add_enabled_ui(model.pending.is_none(), |ui| {
        let mut provider = model.provider;
        egui::ComboBox::from_id_salt("test-profile")
            .selected_text(provider.label())
            .width(ui.available_width().min(300.))
            .show_ui(ui, |ui| {
                for item in [Provider::Rust, Provider::Python, Provider::Pytest, Provider::Node, Provider::Extension] {
                    ui.selectable_value(&mut provider, item, item.label());
                }
            });
        let mut changed = provider != model.provider;
        if provider == Provider::Extension {
            model.in_container = false;
        } else {
            changed |= ui.checkbox(&mut model.in_container, "Run in Dev Container").changed();
        }
        if provider.uses_python() && !model.in_container {
            changed |= ui
                .add(
                    egui::TextEdit::singleline(&mut model.python)
                        .hint_text("Python executable")
                        .desired_width(ui.available_width().min(480.)),
                )
                .on_hover_text("Python executable or virtual environment interpreter")
                .changed();
        }
        if changed {
            model.coverage.clear_generated();
            *model = Explorer {
                root: model.root.clone(),
                provider,
                in_container: model.in_container,
                route: model.route(state).cloned(),
                python: std::mem::take(&mut model.python),
                auto: auto::Auto::new(model.auto.enabled),
                coverage: std::mem::take(&mut model.coverage),
                history: std::mem::take(&mut model.history),
                ..Explorer::default()
            };
            publish_diagnostics(state, &model.tests);
        }
        if provider == Provider::Extension {
            adapter::settings(ui, state, model);
            return;
        }
        if let Some(route) = &model.route {
            ui.label(format!("Container {:.12}", route.id)).on_hover_text(&route.id);
        } else if model.in_container {
            ui.label("Use the existing Dev Container for this folder.");
        }
        if provider == Provider::Node {
            ui.weak("Discover reads saved files locally. Running tests requires Node.js 22.18+. Run All includes generated tests.")
                .on_hover_text("Use the built-in node:test module. TypeScript needs erasable types and type stripping enabled.");
            ui.checkbox(&mut model.trusted, "I trust this folder. Running tests executes project code.");
        } else {
            ui.checkbox(
                &mut model.trusted,
                "I trust this folder. Discovery and tests run project code.",
            );
        }
    });
}

fn actions(ui: &mut Ui, state: &mut VsrAppState, model: &mut Explorer) {
    let extension = model.provider == Provider::Extension;
    let enabled = model.can_start() && (!extension || adapter::can_run(model, state));
    let mut action = None;
    let mut command = None;
    ui.horizontal_wrapped(|ui| {
        let discover = if model.provider == Provider::Node {
            model.can_discover_local(state)
        } else if extension {
            adapter::can_discover(model, state)
        } else {
            enabled
        };
        if ui.add_enabled(discover, Button::new("Discover")).clicked() {
            action = Some(Action::Discover);
        }
        if ui.add_enabled(enabled, Button::new("Run All"))
            .on_hover_text("Run all tests supported by this profile, including hidden tests")
            .clicked() {
            command = Some(RunCommand::All);
        }
        if !extension {
            let eligible = current::eligible(model, state);
            if ui.add_enabled(eligible.is_ok(), Button::new("Run File"))
                .on_disabled_hover_text(eligible.err().unwrap_or_default())
                .on_hover_text(if model.provider == Provider::Rust {
                    "Run all discovered #[test] functions in this saved file, including hidden tests. Requires one local Cargo target without doctests in this file."
                } else {
                    "Run every discovered test in the current saved file, including hidden tests"
                })
                .clicked() {
                match current::Plan::capture(model, state) {
                    Ok(plan) => action = Some(Action::File(Arc::new(plan))),
                    Err(error) => model.status = error,
                }
            }
        }
        let group = model.tree.has_selection() && model.tree.selected_test().is_none();
        let label = if group { "Run Group" } else { "Run Selected" };
        let matches_profile = !extension || model.adapter.any(model.tree.selected_ids().iter(), false);
        if ui
            .add_enabled(enabled && model.tree.has_selection() && matches_profile, Button::new(label))
            .on_hover_text("Run the selected test or the matching tests in the selected group")
            .clicked()
        {
            action = Some(Action::Selected(model.tree.selected_ids()));
        }
        let eligibility = coverage::eligible(model, state);
        if ui
            .add_enabled(eligibility.is_ok(), Button::new("Run with Coverage"))
            .on_disabled_hover_text(eligibility.err().unwrap_or_default())
            .on_hover_text(if extension {
                "Run the selected test or filtered group with the extension’s coverage profile."
            } else if model.provider == Provider::Node {
                "Run the selected saved tests once with Node.js line coverage. Node may exclude the test file itself."
            } else {
                "Run the selected local Python test or filtered group with coverage.py"
            })
            .clicked()
        {
            match coverage::Selection::capture(model, state) {
                Ok(selection) => action = Some(Action::Coverage(Arc::new(selection))),
                Err(error) => model.status = error,
            }
        }
        if ui.add_enabled(enabled && model.last.is_some(), Button::new("Rerun"))
            .on_hover_text("Repeat the last run for this folder and profile, regardless of filter")
            .clicked() {
            command = Some(RunCommand::Last);
        }
        if ui
            .add_enabled(enabled && !model.tree.failed.is_empty()
                && (!extension || model.adapter.any(model.tree.failed.iter(), false)), Button::new("Rerun Failed"))
            .on_hover_text("Rerun failed tests supported by this profile, including hidden tests")
            .clicked()
        {
            command = Some(RunCommand::Failed);
        }
        if let Some(pending) = &model.pending {
            let mut cancel = ui.add_enabled(pending.cancel.is_some(), Button::new("Cancel"));
            if extension {
                cancel = cancel.on_hover_text(
                    "Ask the adapter to cancel. If it does not return within two seconds, the shared extension host stops.",
                );
            }
            if cancel.clicked() {
                if matches!(pending.action, Action::Discover) {
                    model.stop();
                } else {
                    command = Some(RunCommand::Cancel);
                }
            }
        }
        if !model.status.is_empty() {
            ui.strong(model.status);
        }
    });
    if let Some(command) = command {
        command.dispatch(model, state, ui.ctx());
    } else if let Some(action) = action {
        model.submit(state, ui.ctx(), action);
    }
}

fn draw(ui: &mut Ui, state: &mut VsrAppState, model: &mut Explorer) -> bool {
    let cursor_review = model.debug_review.as_ref().is_some_and(debug::Review::at_cursor);
    let reviewing = model.continuous.as_ref().is_some_and(continuous::Session::reviewing);
    let close = ui
        .horizontal(|ui| {
            ui.label(
                egui::RichText::new("TEST EXPLORER").size(11.).color(state.palette.side_bar_fg),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let close = ui
                    .add(
                        Button::new(egui::RichText::new('\u{ea76}').font(icons::codicon_font(16.)))
                            .frame(false),
                    )
                    .on_hover_text("Close Test Explorer")
                    .clicked();
                if model.pending.is_none() && !cursor_review && !reviewing {
                    model.history.toggle(ui);
                }
                close
            })
            .inner
        })
        .inner;
    if state.active_root().is_none() {
        ui.label("Open a workspace folder first.");
        return close;
    }
    // Keep approval visible at the top even if the target is filtered out.
    // The underlying tree selection and filter stay intact on cancellation.
    if cursor_review {
        ui.push_id("debug-at-cursor", |ui| debug::show(ui, state, model));
        return close;
    }
    if model.history.visible() {
        model.history.show(ui, state);
        if model.history.is_empty() {
            model.tree.gutter = None;
        }
        return close;
    }
    if continuous::show(ui, state, model) {
        return close;
    }
    settings(ui, state, model);
    let measuring = matches!(model.pending.as_ref().map(|p| &p.action), Some(Action::Coverage(_)));
    if ui
        .add_enabled(
            !measuring,
            egui::TextEdit::singleline(&mut model.tree.filter)
                .hint_text("Filter tests · @failed")
                .desired_width(ui.available_width()),
        )
        .on_hover_text(
            "Search a test, file or suite name. Try @failed login.\n\
             @failed  @passed  @skipped  @ready  @missing (no result)\n\
             Live adapters also support @queued and @running.\n\
             @failed @skipped matches either. !@skipped excludes skipped tests.\n\
             Use \\@failed for a literal name. Run All and Rerun Failed ignore this filter.",
        )
        .changed()
    {
        model.tree.refilter(model.provider, &model.tests, model.live.as_ref());
    }
    actions(ui, state, model);
    if let Some(live) = &model.live {
        live.show(ui);
    }
    // A background source scan can finish between pointer-down and
    // pointer-up. Never let it displace a runtime test or a debug decision.
    let preview_below = model.provider.uses_python() && !model.tests.is_empty();
    if !close && !preview_below {
        model.auto_discovery(state, ui);
    }
    let measuring = matches!(model.pending.as_ref().map(|p| &p.action), Some(Action::Coverage(_)));
    let coverage_source = model.coverage.show(ui, state, &model.root, measuring);
    let height = ((ui.ctx().screen_rect().height() - 330.) * 0.5).clamp(72., 480.);
    if model.live.is_none() {
        // Keep this row one line high, including when a reply changes which
        // tests match while the user is pointing at the tree below.
        ui.horizontal(|ui| {
            if model.tree.matched < model.tests.len()
                && !model.tree.filter.trim().is_empty()
                && ui.add_enabled(!measuring, Button::new("Clear Filter").small()).clicked()
            {
                model.tree.filter.clear();
                model.tree.refilter(model.provider, &model.tests, None);
            }
            let count = format!(
                "{} of {} tests visible · {} failed total",
                model.tree.matched,
                model.tests.len(),
                model.tree.failed.len()
            );
            ui.add(egui::Label::new(egui::RichText::new(count).weak()).truncate());
        });
    }
    let mut open = ui
        .add_enabled_ui(!measuring, |ui| {
            model.tree.show(ui, &state.palette, &model.tests, model.live.as_ref(), height)
        })
        .inner
        .or(coverage_source);
    debug::show(ui, state, model);
    if let Some(id) = model.tree.selected_test() {
        let case = &model.tests[id];
        ui.add(egui::Label::new(case.label(id)).truncate()).on_hover_text(id.name.as_ref());
        if let Some(source) = &case.source {
            if ui.link(format!("Go to Test · line {}", source.line)).clicked() {
                open = Some(source.clone());
            }
        }
        if let Some(error) = case
            .failure
            .as_ref()
            .filter(|_| model.live.as_ref().is_none_or(|live| !live.includes(id)))
        {
            ui.colored_label(state.palette.error_fg, &error.message);
            if let Some(source) = &error.source {
                if ui.link(format!("Go to Failure · line {}", source.line)).clicked() {
                    open = Some(source.clone());
                }
            }
        }
    }
    if !close && preview_below {
        model.auto_discovery(state, ui);
    }
    if let Some(source) = open {
        source.open(state);
        if state.overlay == Overlay::Testing {
            state.overlay = Overlay::None;
        }
    }
    ui.separator();
    ui.horizontal(|ui| {
        ui.strong("Output");
        if !model.output.is_empty() && ui.small_button("Copy").clicked() {
            ui.ctx().copy_text(model.output.clone());
        }
    });
    if let Some(live) = &model.live {
        live.output(ui);
    } else {
        model.show_output_run(ui);
    }
    ScrollArea::both().id_salt("test-output").max_height(height).show_rows(
        ui,
        ui.text_style_height(&egui::TextStyle::Monospace),
        model.lines.len(),
        |ui, range| {
            for line in &model.lines[range] {
                let text = &model.output[line.clone()];
                let end = vsr_syntax::floor_char_boundary(text, text.len().min(8192));
                let label =
                    if text.len() > end { format!("{}…", &text[..end]) } else { text.to_owned() };
                ui.add(egui::Label::new(egui::RichText::new(label).monospace()).extend());
            }
        },
    );
    close
}
