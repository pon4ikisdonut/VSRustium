//! Manual Save asks the already approved host to refresh one file, then
//! repeats an ordinary Run request only if every discovered test still matches.
use super::{
    adapters, can_run, Action, Controller, Explorer, Index, Report, Target, Ui, VsrAppState,
};
use crate::testing::{coverage, current, Cases, Status};
use crate::ui::review::text;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use vsr_core::LanguageId;

const INVALID: &str = "Select a test or group in the active saved file and Discover again.";

pub(in crate::testing) fn eligible(
    model: &Explorer,
    state: &VsrAppState,
) -> Result<(), &'static str> {
    if !can_run(model, state) || model.coverage.importing() {
        return Err("Trust a local adapter, choose a Run profile and Discover tests.");
    }
    if model.tests.len() > 128 || model.adapter.index.as_ref().is_none_or(|i| i.sources.len() != 1)
    {
        return Err("Use a controller with up to 128 tests in one source file.");
    }
    if !model.tree.filter.is_empty() || !model.tree.has_selection() {
        return Err("Clear the filter and select a test or group.");
    }
    let doc = state.active_doc().ok_or(INVALID)?;
    let path = doc.path.as_ref().ok_or(INVALID)?;
    if doc.is_dirty()
        || doc.buffer.len_bytes() > current::LIMIT
        || path.strip_prefix(&model.root).is_err()
        || model.tests.values().any(|c| c.source.as_ref().is_none_or(|s| s.path != *path))
    {
        return Err("Open the controller’s single local source and save it (up to 1 MiB).");
    }
    if !model.tree.selected_ids().iter().all(|id| model.adapter.allows(id, false)) {
        return Err("Choose a Run profile that supports every selected test.");
    }
    Ok(())
}

pub(in crate::testing) struct Pin {
    controller: Arc<Controller>,
    index: Arc<Index>,
    package: PathBuf,
    owner: Option<String>,
    profile: u32,
    coverage: Option<u32>,
    language: LanguageId,
}

// Check every source location and label, including unselected siblings.
// Status and source bytes can change independently of test identity.
pub(super) fn same_catalog(old: &Index, before: &Cases, new: &Index, after: &Cases) -> bool {
    new.generation > old.generation
        && new.allowed == old.allowed
        && before.len() == after.len()
        && after.iter().all(|(id, case)| {
            before.get(id).is_some_and(|prior| {
                prior.source == case.source && prior.adapter_labels == case.adapter_labels
            })
        })
}

impl Pin {
    pub(in crate::testing) fn capture(
        model: &Explorer,
        state: &VsrAppState,
    ) -> Result<(Self, current::Plan), &'static str> {
        eligible(model, state)?;
        let doc = state.active_doc().ok_or(INVALID)?;
        let path = doc.path.as_ref().ok_or(INVALID)?;
        let relative = path.strip_prefix(&model.root).map_err(|_| INVALID)?;
        let index = model.adapter.index.clone().ok_or(INVALID)?;
        let revision = Sha256::digest(doc.to_save_bytes());
        if index.sources.get(relative) != Some(&format!("{revision:x}"))
            || !index.allowed.keys().eq(model.tests.keys())
            || model
                .tests
                .values()
                .any(|c| c.status == Status::Missing || c.adapter_labels.is_none())
        {
            return Err(INVALID);
        }
        let mut selection = coverage::Selection::from_ids(model, model.tree.selected_ids())?;
        // A coverage profile is independent of the reviewed Run profile.
        selection.adapter_index = None;
        let pin = Self {
            controller: model.adapter.controller.clone().ok_or(INVALID)?,
            index,
            package: adapters::source(state).ok_or(INVALID)?.to_owned(),
            owner: state.host.owner.clone(),
            profile: model.adapter.run.ok_or(INVALID)?,
            coverage: model.adapter.coverage,
            language: doc.language,
        };
        let plan = current::Plan {
            selection: Arc::new(selection),
            cursor: None,
            path: path.clone(),
            revision: revision.into(),
            cargo: None,
            interpreter: None,
            node_catalog: None,
            doc: doc.id,
            version: doc.version,
        };
        Ok((pin, plan))
    }

    pub(in crate::testing) fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.controller, &other.controller)
            && Arc::ptr_eq(&self.index, &other.index)
            && self.profile == other.profile
            && self.coverage == other.coverage
            && self.package == other.package
            && self.owner == other.owner
            && self.language == other.language
    }

    pub(in crate::testing) fn current(&self, model: &Explorer, state: &VsrAppState) -> bool {
        let refreshing =
            model.pending.as_ref().is_some_and(|p| matches!(p.action, Action::Discover));
        model.adapter.controller.as_ref().is_some_and(|c| Arc::ptr_eq(c, &self.controller))
            && model.adapter.run == Some(self.profile)
            && model.adapter.coverage == self.coverage
            && if refreshing {
                model.adapter.index.is_none()
            } else {
                model.adapter.index.as_ref().is_some_and(|i| Arc::ptr_eq(&self.index, i))
            }
            && adapters::source(state) == Some(&self.package)
            && self.owner == state.host.owner
            && state.active_doc().is_some_and(|doc| doc.language == self.language)
            && adapters::current(state, &self.controller)
            && (model.pending.is_some() || !adapters::busy(state))
    }

    fn sources(&self, plan: &current::Plan) -> Option<std::collections::BTreeMap<PathBuf, String>> {
        let path = plan.path.strip_prefix(&plan.selection.root).ok()?;
        if !self.index.sources.contains_key(path) {
            return None;
        }
        let digest = sha2::digest::Output::<Sha256>::from(plan.revision);
        Some(std::collections::BTreeMap::from([(path.to_owned(), format!("{digest:x}"))]))
    }

    pub(in crate::testing) fn refresh(&self, plan: &current::Plan) -> Option<Value> {
        let sources = self.sources(plan)?;
        Some(json!({"action":"discover", "generation":self.index.generation, "sources":sources}))
    }

    pub(in crate::testing) fn accept(
        &mut self,
        model: &mut Explorer,
        plan: &current::Plan,
        report: Report,
    ) -> bool {
        let Some(index) = report.adapter_index else { return false };
        if report.status != "Discovered"
            || report.incomplete
            || self.sources(plan).as_ref() != Some(&index.sources)
            || !same_catalog(&self.index, &model.tests, &index, &report.tests)
            || plan.verify().is_err()
        {
            return false;
        }
        self.index = index.clone();
        model.adapter.index = Some(index);
        // Old failures and coverage apply to an earlier revision.
        model.tests = report.tests;
        model.tree.rebuild(model.provider, &model.tests);
        true
    }

    pub(in crate::testing) fn show(&self, ui: &mut Ui) {
        ui.label("On manual Save of changes, the extension will discover all tests again. If the list still matches, the editor requests the selected tests. Extension code runs with your permissions.");
        ui.label(
            "This session only. Keep this file and Testing open. Auto Save never starts a run.",
        );
        ui.label(format!(
            "Extension: {}",
            text(self.owner.as_deref().unwrap_or("Local extension"))
        ));
        ui.label(text(&self.package.to_string_lossy()).into_owned());
        ui.label(format!(
            "Controller: {} ({})",
            text(&self.controller.label),
            text(&self.controller.id)
        ));
        if let Some(profile) = self.controller.profiles.iter().find(|p| p.serial == self.profile) {
            ui.label(format!("Run profile #{}: {}", self.profile, text(&profile.label)));
            if let Some(tag) = &profile.tag {
                ui.label(format!("Tag: {}", text(tag)));
            }
        }
    }
}

pub(in crate::testing) fn show_ids(ui: &mut Ui, model: &Explorer, plan: &current::Plan) {
    for id in &plan.selection.ids {
        let Target::Extension { parents, .. } = &id.target else { continue };
        let Some(case) = model.tests.get(id) else { continue };
        let Some(source) = &case.source else { continue };
        let ids = parents
            .iter()
            .map(String::as_str)
            .chain([id.name.as_ref()])
            .map(|s| format!("{:?}", text(s)))
            .collect::<Vec<_>>()
            .join(" › ");
        ui.label(format!("Line {} · {} · {ids}", source.line, text(case.label(id))));
    }
}
