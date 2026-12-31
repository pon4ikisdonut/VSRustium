//! Continuous Run only consumes the editor's successful manual Save command.
//! Filesystem notifications can invalidate consent, never schedule execution.
mod node;

use super::{
    adapter::{self, on_save},
    coverage, current, debug, Action, Explorer, NotificationLevel, Overlay, Pending, Provider,
    Report, VsrAppState,
};
use crate::state::ActivityView;
use crate::tasks::variables::command_path;
use crate::ui::review::text;
use egui::{Context, Ui};
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use vsr_core::{AppPaths, LanguageId};
use vsr_workspace::FileSnapshot;

const CHANGED: &str = "Continuous Run stopped. Save and Discover tests again.";

fn local(path: &Path) -> bool {
    path.is_absolute()
        && command_path(path).is_ok_and(|s| !s.starts_with(r"\\") && !s.starts_with("//"))
}

// Retain the venv entry point as well as its target. Re-check the actual
// program chosen by the runner, not just the user's PATH lookup string.
#[derive(PartialEq)]
pub(super) struct Interpreter {
    program: String,
    target: PathBuf,
    digest: [u8; 32],
}

impl Interpreter {
    fn capture(program: &str) -> io::Result<Self> {
        let path = Path::new(program);
        if !local(path) {
            return Err(io::Error::other("Choose a local Python executable."));
        }
        let target = path.canonicalize()?;
        if !local(&target) {
            return Err(io::Error::other("Expected a local interpreter target."));
        }
        let bytes = coverage::read_checked(
            &target,
            &target.symlink_metadata()?,
            32 * 1024 * 1024,
            "Continuous Run supports interpreter executables up to 32 MiB.",
        )
        .map_err(io::Error::other)?;
        Ok(Self { program: program.into(), target, digest: Sha256::digest(bytes).into() })
    }

    pub(super) fn verify(&self, program: &str) -> io::Result<()> {
        if program != self.program || Self::capture(program)? != *self {
            return Err(io::Error::other(
                "Python executable changed. Review Continuous Run again.",
            ));
        }
        Ok(())
    }
}

pub(super) struct Session {
    enabled: bool,
    paths: AppPaths,
    tab: u64,
    selected: Option<usize>,
    snapshot: FileSnapshot,
    plan: Arc<current::Plan>,
    node_check: Option<node::Check>,
    adapter: Option<on_save::Pin>,
}

impl Session {
    pub(super) fn reviewing(&self) -> bool {
        !self.enabled
    }

    fn review(model: &Explorer, state: &VsrAppState) -> Result<Self, String> {
        if !model.tree.filter.is_empty() {
            return Err("Clear the test filter before enabling Continuous Run.".into());
        }
        if !local(&model.root) {
            return Err("Open a local test file.".into());
        }
        let (adapter, mut plan) = if model.provider == Provider::Extension {
            let (pin, plan) = on_save::Pin::capture(model, state)?;
            (Some(pin), plan)
        } else {
            (None, current::Plan::capture(model, state)?)
        };
        plan.verify().map_err(|e| e.to_string())?;
        let node_check = if adapter.is_some() {
            None
        } else if model.provider == Provider::Node {
            node::capture(model, state, &mut plan)?;
            Some(node::Check::start(state, &model.root))
        } else {
            Self::python(model, state, &mut plan)?;
            None
        };
        let session = Self {
            enabled: false,
            paths: state.paths.clone(),
            tab: state.active_tab.ok_or(CHANGED)?,
            selected: model.tree.selected_row(),
            snapshot: *state.file_snapshots.get(&plan.path).ok_or(CHANGED)?,
            plan: Arc::new(plan),
            node_check,
            adapter,
        };
        if !session.current(model, state) {
            return Err("Finish other operations and open Testing in the sidebar.".into());
        }
        Ok(session)
    }

    fn python(
        model: &Explorer,
        state: &VsrAppState,
        plan: &mut current::Plan,
    ) -> Result<(), String> {
        if !model.provider.uses_python()
            || state.active_doc().is_none_or(|d| d.language != LanguageId::Python)
        {
            return Err("Open a local Python test file.".into());
        }
        if plan.path.extension().is_none_or(|ext| ext != "py")
            || plan.selection.ids.len() > 128
            || plan.selection.ids.iter().any(|id| id.name.len() > 512)
        {
            return Err("Choose a .py file with up to 128 tests and IDs up to 512 bytes.".into());
        }
        let command = model.python.trim();
        let path = Path::new(command);
        if !local(path) && path.file_name() != Some(path.as_os_str()) {
            return Err("Use a Python executable name or absolute local path.".into());
        }
        let program = debug::executable(command, &model.root)?;
        let interpreter = Interpreter::capture(&program).map_err(|e| e.to_string())?;
        // A bare name must not resolve via the workspace, even through a
        // symlink that ultimately targets a system Python.
        let cwd = command_path(&model.root)?;
        if !path.is_absolute()
            && (interpreter.target.starts_with(&model.root)
                || Path::new(&program).starts_with(Path::new(cwd.as_ref())))
        {
            return Err(
                "For a workspace interpreter enter its absolute path and Discover again.".into()
            );
        }
        plan.interpreter = Some(Arc::new(interpreter));
        Ok(())
    }

    fn current(&self, model: &Explorer, state: &VsrAppState) -> bool {
        let plan = &self.plan;
        let selection = &plan.selection;
        model.trusted
            && model.root == selection.root
            && model.provider == selection.provider
            && model.python == selection.python
            && !model.in_container
            && model.route.is_none()
            && !model.auto.stale()
            && !model.coverage.importing()
            && model.debug_review.is_none()
            && !model.history.visible()
            && model.tree.selected_row() == self.selected
            && model.tree.filter.is_empty()
            && (!matches!(selection.provider, Provider::Node | Provider::Extension)
                || model.tree.selected_ids() == selection.ids)
            && self.adapter.as_ref().is_none_or(|pin| pin.current(model, state))
            && state.sidebar_visible
            && state.active_view == ActivityView::Testing
            && state.overlay != Overlay::Testing
            && !state.remote.is_mounted()
            && !state.dap_host.has_session()
            && !state.task_runner.prelaunch()
            && !state.debug.launch.reviewing()
            && !state.debug.container.reviewing()
            && state.paths == self.paths
            && state.active_tab == Some(self.tab)
            && state.active_root() == Some(&selection.root)
            && !state.conflict_states.contains_key(&plan.path)
            && state.file_snapshots.get(&plan.path) == Some(&self.snapshot)
            && state.active_doc().is_some_and(|doc| {
                doc.id == plan.doc
                    && if selection.provider == Provider::Node {
                        node::language(&selection.root, &plan.path) == Some(doc.language)
                    } else if selection.provider == Provider::Extension {
                        self.adapter.is_some()
                    } else {
                        doc.language == LanguageId::Python
                    }
                    && doc.path.as_ref() == Some(&plan.path)
                    && if doc.is_dirty() {
                        self.enabled && model.pending.is_none()
                    } else {
                        doc.version == plan.version
                    }
            })
    }

    fn matches(&self, other: &Self) -> bool {
        let a = &self.plan;
        let b = &other.plan;
        if let Some(pin) = &self.adapter {
            return other.adapter.as_ref().is_some_and(|new| pin.matches(new))
                && a.doc == b.doc
                && a.version == b.version
                && a.path == b.path
                && self.tab == other.tab
                && self.snapshot == other.snapshot
                && self.paths == other.paths
                && self.selected == other.selected
                && a.selection.root == b.selection.root
                && a.revision == b.revision
                && a.selection.ids == b.selection.ids;
        }
        // Node's second digest is compared on completion, before enabling.
        a.interpreter.is_some()
            && (a.interpreter == b.interpreter
                || (a.node_catalog.is_some() && other.node_check.is_some()))
            && a.revision == b.revision
            && a.selection.ids == b.selection.ids
            && a.selection.locations == b.selection.locations
            && a.selection.node == b.selection.node
            && a.node_catalog.as_ref().and_then(|c| c.node.as_ref())
                == b.node_catalog.as_ref().and_then(|c| c.node.as_ref())
    }

    pub(super) fn saved_echo(&self, relative: &Path, cached: &mut Option<bool>) -> bool {
        self.enabled
            && self.plan.path.strip_prefix(&self.plan.selection.root).ok() == Some(relative)
            && *cached.get_or_insert_with(|| self.plan.verify().is_ok())
    }

    pub(super) fn adapter_source(&self, relative: &Path) -> bool {
        self.adapter.is_some()
            && self.plan.path.strip_prefix(&self.plan.selection.root).ok() == Some(relative)
    }

    pub(super) fn adapter_refresh(&self) -> Option<serde_json::Value> {
        if !self.enabled {
            return None;
        }
        self.adapter.as_ref()?.refresh(&self.plan)
    }
}

impl Explorer {
    pub(super) fn stop_continuous(&mut self) {
        if self.continuous.take().is_some() && self.pending.is_some() {
            self.auto.invalidate();
        }
    }

    pub(super) fn check_continuous(&mut self, state: &mut VsrAppState) {
        if self.continuous.as_ref().is_some_and(|run| !run.current(self, state)) {
            self.stop();
            self.status = "Continuous Run off";
        } else if let Some(run) = &mut self.continuous {
            if let Err(message) = run.poll_node() {
                self.continuous = None;
                self.status = "Continuous Run off";
                state.toast(NotificationLevel::Warning, message);
            }
        }
    }

    // Keep a separate cancellation point after extension discovery: even a
    // reply already queued when the user changes selection cannot start Run.
    pub(super) fn finish_adapter_refresh(
        &mut self,
        state: &mut VsrAppState,
        pending: &Pending,
        report: Option<Report>,
    ) {
        let Some(mut run) = self.continuous.take() else { return };
        self.last = None;
        if !pending.changed
            && pending.cancel.is_some()
            && run
                .adapter
                .as_mut()
                .zip(report)
                .is_some_and(|(pin, reply)| pin.accept(self, &run.plan, reply))
        {
            super::publish_diagnostics(state, &self.tests);
            if run.current(self, state) {
                adapter::start(self, state, Action::Selected(run.plan.selection.ids.clone()));
                if self.pending.is_some() {
                    self.continuous = Some(run);
                    self.status = "Running on save…";
                    return;
                }
            }
        }
        self.adapter.index = None;
        self.auto.invalidate();
        self.status = "Adapter changed or refresh failed. Discover and review again.";
    }

    pub(super) fn finish_continuous(&mut self, pending: &Pending, report: Option<&Report>) {
        let Some(run) = &self.continuous else { return };
        if pending.changed
            || pending.cancel.is_none()
            || !report.is_some_and(|r| {
                matches!(r.status, "Finished" | "Failed")
                    && !r.incomplete
                    && if run.adapter.is_some() {
                        r.tests.len() == run.plan.selection.ids.len()
                            && run.plan.selection.ids.iter().all(|id| {
                                r.tests.get(id).is_some_and(|c| c.status != super::Status::Missing)
                            })
                    } else {
                        r.tests.keys().eq(run.plan.selection.ids.iter())
                    }
            })
        {
            self.continuous = None;
            self.auto.invalidate();
            return;
        }
        if run.adapter.is_some() {
            return;
        }
        if run.plan.node_catalog.is_some() {
            if !report.is_some_and(|report| node::advance(&run.plan, report, &mut self.tests)) {
                self.continuous = None;
                self.auto.invalidate();
            }
            return;
        }
        // Only a completed exact file run may advance the discovery revision.
        let digest = Arc::new(run.plan.revision);
        for id in &run.plan.selection.ids {
            if let Some(case) = self.tests.get_mut(id) {
                case.python_revision = Some(digest.clone());
            }
        }
    }

    fn saved(
        &mut self,
        state: &mut VsrAppState,
        ctx: &Context,
        dirty: bool,
    ) -> Result<(), &'static str> {
        let mut run = self.continuous.take().ok_or(CHANGED)?;
        let old = &run.plan;
        let doc = state.active_doc().ok_or(CHANGED)?;
        if self.pending.is_some()
            || !run.enabled
            || doc.id != old.doc
            || doc.is_dirty()
            || doc.buffer.len_bytes() > current::LIMIT
        {
            return Err(CHANGED);
        }
        let revision = Sha256::digest(doc.to_save_bytes()).into();
        let changed = revision != old.revision;
        if changed && !dirty {
            return Err(CHANGED);
        }
        run.snapshot = *state.file_snapshots.get(&old.path).ok_or(CHANGED)?;
        let mut selection = old.selection.clone();
        if old.node_catalog.is_some() {
            Arc::make_mut(&mut selection).node.as_mut().ok_or(CHANGED)?.revision =
                Arc::new(revision);
        }
        run.plan = Arc::new(current::Plan {
            selection,
            cursor: None,
            path: old.path.clone(),
            revision,
            cargo: None,
            interpreter: old.interpreter.clone(),
            node_catalog: old.node_catalog.clone(),
            doc: old.doc,
            version: doc.version,
        });
        if !run.current(self, state) {
            return Err(CHANGED);
        }
        if changed && run.adapter.is_some() {
            run.plan.verify().map_err(|_| CHANGED)?;
            self.continuous = Some(run);
            adapter::start(self, state, Action::Discover);
            self.pending.as_ref().ok_or(CHANGED)?;
            self.status = "Checking adapter tests…";
            return Ok(());
        }
        if changed {
            self.start(state, ctx, Action::File(run.plan.clone()));
            self.pending.as_ref().ok_or(CHANGED)?;
            self.status = "Running on save…";
        }
        self.continuous = Some(run);
        Ok(())
    }
}

/// Keep this at the two explicit Save entry points. Auto Save, Save All,
/// conflict resolution and closing a dirty tab share save_tab but not this hook.
pub(crate) fn manual_save(state: &mut VsrAppState, ctx: &Context, tab: u64) {
    let stored = ctx.data(|d| d.get_temp::<Arc<Mutex<Explorer>>>(egui::Id::new("test-explorer")));
    let active = stored.filter(|stored| {
        let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
        if model.continuous.is_none() {
            return false;
        }
        model.reset_if_changed(state);
        model.check_continuous(state);
        model.continuous.as_ref().is_some_and(|run| run.enabled && run.tab == tab)
    });
    let dirty = state.active_doc().is_some_and(|d| d.is_dirty());
    let saved = state.save_tab(tab);
    if let Some(stored) = active {
        let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
        if !saved || state.overlay != Overlay::None || model.saved(state, ctx, dirty).is_err() {
            model.stop();
            model.auto.invalidate();
            model.status = CHANGED;
        }
    }
}

pub(super) fn show(ui: &mut Ui, state: &mut VsrAppState, model: &mut Explorer) -> bool {
    let Some(run) = &model.continuous else {
        if model.provider != Provider::Rust
            && !model.in_container
            && state.overlay == Overlay::None
            && state.active_view == ActivityView::Testing
            && state.active_doc().is_some_and(|doc| {
                if model.provider == Provider::Extension {
                    doc.path.is_some()
                } else if model.provider == Provider::Node {
                    doc.path
                        .as_ref()
                        .is_some_and(|path| node::language(&model.root, path) == Some(doc.language))
                } else {
                    doc.language == LanguageId::Python
                }
            })
        {
            let ready = if model.provider == Provider::Extension {
                on_save::eligible(model, state)
            } else {
                current::eligible(model, state).and_then(|()| node::eligible(model, state))
            };
            if ui
                .add_enabled(ready.is_ok(), egui::Button::new("Continuous Run…"))
                .on_disabled_hover_text(ready.err().unwrap_or_default())
                .on_hover_text(if matches!(model.provider, Provider::Node | Provider::Extension) {
                    "Review the selected test or group for runs after manual Save"
                } else {
                    "Review this file's tests for automatic runs after manual Save"
                })
                .clicked()
            {
                match Session::review(model, state) {
                    Ok(session) => model.continuous = Some(session),
                    Err(error) => state.toast(NotificationLevel::Warning, error),
                }
            }
        }
        return false;
    };
    if run.enabled {
        let stop = ui
            .horizontal_wrapped(|ui| {
                ui.strong("Run on Save · ON");
                ui.button("Turn Off")
                    .on_hover_text("Stop Continuous Run and cancel the current run")
                    .clicked()
            })
            .inner;
        let count = run.plan.selection.ids.len();
        let noun = if count == 1 { "test" } else { "tests" };
        ui.add(
            egui::Label::new(format!(
                "{} · {count} {noun}",
                text(&run.plan.path.file_name().unwrap_or_default().to_string_lossy()),
            ))
            .truncate(),
        )
        .on_hover_text(text(&run.plan.path.to_string_lossy()).into_owned());
        if stop {
            model.stop();
            model.status = "Continuous Run off";
        }
        return false;
    }

    let plan = &run.plan;
    ui.strong("Review Continuous Run");
    if run.node_check.is_some() {
        ui.label("Checking Node.js executable…");
        ui.spinner();
        if ui.button("Cancel").clicked() {
            model.continuous = None;
        }
        return true;
    }
    if run.adapter.is_none() {
        ui.label("Each manual Save of changes to this file will run the listed tests. Imports, fixtures and hooks can execute project code.");
        ui.label("This window only. Keep this editor and Testing sidebar active. Auto Save never starts a run. Changing IDs or lines requires Discover again.");
    }
    ui.label(model.provider.label());
    if let Some(pin) = &run.adapter {
        pin.show(ui);
    } else if let Some(interpreter) = &plan.interpreter {
        if plan.node_catalog.is_some() {
            ui.label(format!("Node.js: {}", text(&interpreter.program)));
            ui.label(format!("Target: {}", text(&interpreter.target.to_string_lossy())));
            ui.weak("Only the selected tests are filtered. The entire module loads. Adding, removing or moving tests anywhere in this file stops Continuous Run.");
        } else {
            ui.label(format!("Python: {}", text(&interpreter.program)));
        }
    }
    ui.label(format!("Folder: {}", text(&model.root.to_string_lossy())));
    ui.label(format!("File: {}", text(&plan.path.to_string_lossy())));
    let kind = if plan.node_catalog.is_some() || run.adapter.is_some() {
        "Selected"
    } else {
        "Discovered"
    };
    ui.strong(format!("{kind} tests ({})", plan.selection.ids.len()));
    egui::ScrollArea::vertical().id_salt("continuous-tests").max_height(136.).show(ui, |ui| {
        for (name, (_, line)) in &plan.selection.locations {
            ui.label(format!("Line {line} · {}", text(name)));
        }
        if let Some(node) = &plan.selection.node {
            node::show(ui, node);
        }
        if run.adapter.is_some() {
            on_save::show_ids(ui, model, plan);
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.button("Enable on Save").clicked() {
            let old = model.continuous.take().unwrap();
            match Session::review(model, state) {
                Ok(mut session) if old.matches(&session) => {
                    if let Some(check) = &mut session.node_check {
                        check.expected = old.plan.interpreter.clone();
                    } else {
                        session.enabled = true;
                    }
                    model.continuous = Some(session);
                }
                _ => state.toast(NotificationLevel::Warning, CHANGED),
            }
        }
        if ui.button("Cancel").clicked() {
            model.continuous = None;
        }
    });
    true
}
