//! An explicit provider, independent from every local or container runner.
//! No watch event, activation event or paint can ask it to discover or run.
pub(super) mod on_save;
mod profiles;
mod progress;
pub(super) use progress::Live;
mod report;
mod sources;
#[cfg(test)]
mod tests;

use super::{
    publish_diagnostics, Action, Explorer, Pending, Provider, Report, Target, VsrAppState,
};
use crate::host::adapters::{self, Controller};
use anyhow::{ensure, Context as _, Result};
use egui::{Context, Ui};
pub(crate) use report::Response;
use report::Review;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::oneshot;

#[derive(Default)]
pub(super) struct Binding {
    controller: Option<Arc<Controller>>,
    run: Option<u32>,
    coverage: Option<u32>,
    pub index: Option<Arc<Index>>,
}

// Recreated on every discovery, even for a refresh with identical IDs.
// Pinned coverage requests must refer to this exact snapshot.
pub(super) struct Index {
    generation: u32,
    sources: BTreeMap<PathBuf, String>,
    allowed: BTreeMap<super::TestId, Vec<u32>>,
    counts: BTreeMap<u32, usize>,
}

impl Binding {
    // Weak identity distinguishes a reloaded controller even if all IDs
    // and profile serials are reused. The snapshot keeps no running host.
    pub(super) fn history_profile(
        &self,
        coverage: bool,
    ) -> Option<(std::sync::Weak<Controller>, u32)> {
        Some((Arc::downgrade(self.controller.as_ref()?), self.profile(coverage)?.serial))
    }

    pub fn revoked(&self, state: &VsrAppState) -> bool {
        self.controller.as_ref().is_some_and(|c| !adapters::current(state, c))
    }

    pub fn tracks(&self, relative: &Path) -> bool {
        self.index.as_ref().is_some_and(|index| index.sources.contains_key(relative))
    }
}

fn installed_picker(ui: &mut Ui, state: &mut VsrAppState) {
    let packages = adapters::installed(state);
    if packages.is_empty() {
        return;
    }
    let single = state.folders.len() == 1;
    let id = if single { "shared-test-extensions" } else { "folder-test-extensions" };
    let mut selected = None;
    ui.add_enabled_ui(!adapters::busy(state), |ui| {
        egui::ComboBox::from_id_salt((id, state.active_root()))
            .selected_text("Installed extensions…")
            .width(ui.available_width().min(300.))
            .show_ui(ui, |ui| {
                ui.weak(if single {
                    "Extensions with a main entry may have no tests."
                } else {
                    "Test support is checked after loading."
                });
                for ext in packages {
                    ui.push_id((&ext.id, &ext.path), |ui| {
                        if ui.selectable_label(false, &ext.id).clicked() {
                            selected = Some(ext.clone());
                        }
                    });
                }
            });
    });
    if let Some(ext) = selected {
        adapters::load_installed(state, ext);
    }
}

pub(super) fn settings(ui: &mut Ui, state: &mut VsrAppState, model: &mut Explorer) {
    let (root, _) = match adapters::selected(state) {
        Ok(folder) => folder,
        Err(reason) => {
            ui.weak(reason);
            return;
        }
    };
    let multi = state.folders.len() > 1;
    if multi {
        ui.strong("Test folder");
        ui.add(egui::Label::new(crate::host::review_path(root)).wrap());
        ui.weak("Only this folder is sent to the adapter. Switching folders stops it.");
        installed_picker(ui, state);
    }
    let controllers = adapters::available(state);
    if controllers.is_empty() {
        ui.weak("Load a trusted CommonJS extension that registers test controllers.");
        let enabled = !adapters::busy(state);
        if multi {
            if let Some(package) = adapters::reload_candidate(state).map(Path::to_owned) {
                if ui.add_enabled(enabled, egui::Button::new("Reload for This Folder…")).clicked()
                {
                    adapters::load(state, package);
                    return;
                }
            }
            if ui.add_enabled(enabled, egui::Button::new("Load Folder Adapter…")).clicked() {
                if let Some(folder) = rfd::FileDialog::new()
                    .set_title("Select unpacked Node test extension")
                    .pick_folder()
                {
                    adapters::load(state, folder);
                }
            }
        } else {
            if ui.add_enabled(enabled, egui::Button::new("Load Extension…")).clicked() {
                crate::host::pick(state);
            }
            installed_picker(ui, state);
            if !adapters::busy(state) && state.host.owner.is_some() {
                ui.weak("The active extension has no registered test controller.");
            }
        }
        return;
    }
    let mut selected = model.adapter.controller.clone();
    egui::ComboBox::from_id_salt("test-controller")
        .selected_text(selected.as_ref().map_or("Choose a controller", |c| c.label.as_str()))
        .width(ui.available_width().min(300.))
        .show_ui(ui, |ui| {
            for c in controllers {
                if ui
                    .selectable_label(
                        selected.as_ref().is_some_and(|a| Arc::ptr_eq(a, c)),
                        format!("{} · {}", c.label, c.id),
                    )
                    .clicked()
                {
                    selected = Some(c.clone());
                }
            }
        });
    let Some(controller) = selected else { return };
    if !model.adapter.controller.as_ref().is_some_and(|c| Arc::ptr_eq(c, &controller)) {
        *model = Explorer {
            provider: Provider::Extension,
            adapter: Binding::new(controller.clone()),
            auto: super::auto::Auto::new(model.auto.enabled),
            history: std::mem::take(&mut model.history),
            ..Explorer::new(model.root.clone())
        };
        publish_diagnostics(state, &model.tests);
    }
    let owner = state.host.owner.as_deref().unwrap_or("Local extension");
    ui.weak(format!("{owner} · {}", controller.id));
    profiles::settings(ui, model, state, &controller);
    ui.checkbox(
        &mut model.trusted,
        "I trust this folder and adapter. Discovery and tests can run project code.",
    );
    ui.weak("Cancel stops the shared host if the adapter takes over two seconds to return.");
}

pub(super) fn can_discover(model: &Explorer, state: &VsrAppState) -> bool {
    model.provider == Provider::Extension
        && !model.in_container
        && model.route.is_none()
        && model.can_start()
        && state.active_root() == Some(&model.root)
        && model.adapter.controller.as_ref().is_some_and(|c| adapters::current(state, c))
        && !adapters::busy(state)
}

fn ready(model: &Explorer, state: &VsrAppState) -> bool {
    can_discover(model, state)
        && !model.tests.is_empty()
        && !model.auto.stale()
        && model.adapter.index.is_some()
}

pub(super) fn can_run(model: &Explorer, state: &VsrAppState) -> bool {
    ready(model, state) && model.adapter.count(false) > 0
}

pub(super) fn can_measure(model: &Explorer, state: &VsrAppState) -> bool {
    ready(model, state) && model.adapter.any(model.tree.selected_ids().iter(), true)
}

pub(crate) struct Job {
    review: Review,
    started: Instant,
    result: oneshot::Sender<Report>,
    cancel: oneshot::Receiver<()>,
    pub(crate) cancel_sent: Option<Instant>,
}

impl Job {
    pub(crate) fn cancelled(&mut self) -> bool {
        self.cancel_sent.is_some()
            || self.result.is_closed()
            || !matches!(self.cancel.try_recv(), Err(oneshot::error::TryRecvError::Empty))
    }

    pub(crate) fn finish(
        mut self,
        state: &VsrAppState,
        ctx: &Context,
        response: Result<Response, String>,
    ) {
        if self.cancelled() || !adapters::current(state, &self.review.controller) {
            return;
        }
        // Canonicalization, source reads and line aggregation belong off the
        // UI thread. The receiving Explorer still checks cancellation and identity.
        let ctx = ctx.clone();
        state.runtime.spawn_blocking(move || {
            let parsed = response
                .map_err(anyhow::Error::msg)
                .and_then(|reply| self.review.validate(reply, || self.result.is_closed()));
            let mut report = parsed.unwrap_or_else(|error| Report {
                status: "Could not run tests",
                output: format!("Adapter error: {error:#}").chars().take(8192).collect(),
                ..Report::default()
            });
            report.elapsed = Some(self.started.elapsed());
            if self.result.send(report).is_ok() {
                ctx.request_repaint();
            }
        });
    }
}

fn submit(
    model: &Explorer,
    state: &mut VsrAppState,
    mut action: Action,
) -> Result<(Pending, Option<Live>)> {
    ensure!(can_discover(model, state), "Choose and trust an available test controller first.");
    let controller = model.adapter.controller.as_ref().context("Missing test controller")?;
    let mut review = Review {
        controller: controller.clone(),
        root: model.root.clone(),
        scoped: state.folders.len() > 1,
        expected: BTreeMap::new(),
        sources: BTreeMap::new(),
        generation: None,
        profile: None,
        coverage: false,
    };
    let mut input = json!({"action":"discover"});
    let mut live = None;
    if matches!(action, Action::Discover) {
        if let Some(session) = &model.continuous {
            input = session.adapter_refresh().context("Review the adapter selection again.")?;
        }
    } else {
        let mut ids = match &action {
            Action::All => model.tests.keys().cloned().collect(),
            Action::Selected(ids) => ids.clone(),
            Action::Coverage(selection) => {
                ensure!(selection.current(model, state), "Coverage target changed.");
                review.coverage = true;
                selection.ids.clone()
            }
            Action::File(_) => {
                anyhow::bail!("Current-file runs require the built-in local providers.")
            }
            Action::Discover => unreachable!(),
        };
        ensure!(!ids.is_empty() && ids.len() <= 2048, "Select 1–2048 tests.");
        ensure!(ready(model, state), "Tests changed. Discover again.");
        let profile = model
            .adapter
            .profile(review.coverage)
            .context("This adapter has no matching test profile.")?;
        review.profile = Some(profile.serial);
        let index = model.adapter.index.as_ref().context("Discover tests first.")?;
        ensure!(
            ids.iter().all(|id| index.allowed.contains_key(id)),
            "Unknown test. Discover again."
        );
        ids.retain(|id| model.adapter.allows(id, review.coverage));
        ensure!(!ids.is_empty(), "No tests match the selected profile.");
        review.generation = Some(index.generation);
        let mut include = Vec::with_capacity(ids.len());
        for id in &ids {
            let Target::Extension { controller: owner, parents } = &id.target else {
                anyhow::bail!("Expected an extension test");
            };
            let case = model.tests.get(id).context("Test disappeared. Discover again.")?;
            if let Some(source) = &case.source {
                let relative = source.path.strip_prefix(&model.root)?;
                let digest = index.sources.get(relative).context("Unknown adapter source.")?;
                review.sources.insert(relative.to_owned(), digest.clone());
            }
            ensure!(
                owner.as_ref() == controller.id
                    && review.expected.insert(id.clone(), case.source.clone()).is_none(),
                "Unexpected or duplicate test ID"
            );
            let mut path = parents.to_vec();
            path.push(id.name.to_string());
            include.push(path);
        }
        input = json!({"action":if review.coverage {"coverage"} else {"run"},
            "generation":review.generation, "profile":profile.serial, "include":include,
            "sources":review.sources});
        live = Some(Live::new(index.clone(), profile.serial, &ids));
        // A tagged Run All only updates matching leaves. Keep the other cases
        // and their IDs in the tree. Rerun repeats this exact filtered set.
        if !review.coverage && (!matches!(action, Action::All) || ids.len() != model.tests.len()) {
            action = Action::Selected(ids);
        }
    }
    let (cancel, signal) = oneshot::channel();
    let (tx, result) = oneshot::channel();
    let job =
        Job { review, started: Instant::now(), result: tx, cancel: signal, cancel_sent: None };
    adapters::submit(state, controller, input, job)?;
    Ok((Pending { action, changed: false, result, cancel: Some(cancel) }, live))
}

pub(super) fn start(model: &mut Explorer, state: &mut VsrAppState, action: Action) {
    if model.pending.is_some() {
        return;
    }
    match submit(model, state, action) {
        Err(error) => model.receive(
            Action::Discover,
            Report {
                status: "Could not run tests",
                output: format!("{error:#}"),
                ..Report::default()
            },
        ),
        Ok((pending, live)) => {
            // Refresh can replace test items even if cancelled. Only a
            // complete discovery reply establishes a new runnable index.
            if matches!(pending.action, Action::Discover) {
                model.adapter.index = None;
            }
            model.coverage.clear_generated();
            model.status = match pending.action {
                Action::Discover => "Discovering…",
                Action::Coverage(_) => "Running with coverage…",
                _ => "Running…",
            };
            model.output.clear();
            model.lines.clear();
            model.live = live;
            if let Some(preview) = &model.live {
                model.tree.progress(model.provider, &model.tests, Some(preview));
            }
            model.pending = Some(pending);
        }
    }
}
