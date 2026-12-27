//! Pin a reviewed, local Python selection. Never infer "all" from an empty list.
use crate::testing::{Explorer, Provider, Status, Target, TestId, VsrAppState};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(in crate::testing) fn eligible(
    model: &Explorer,
    state: &VsrAppState,
) -> Result<(), &'static str> {
    if model.in_container || model.route.is_some() {
        return Err("Coverage cannot run in a Dev Container.");
    }
    if !model.provider.uses_python() {
        return Err("Coverage requires local Python unittest or pytest.");
    }
    if state.active_root() != Some(&model.root) || !model.trusted || model.python.trim().is_empty()
    {
        return Err("Choose a Python executable and trust the active folder first.");
    }
    if model.pending.is_some() || model.coverage.importing() {
        return Err("Wait for the current test run or LCOV import to finish.");
    }
    if model.auto.stale() {
        return Err("Saved files changed. Discover tests again before measuring coverage.");
    }
    if !model.tree.has_selection() {
        return Err("Select a discovered Python test or group first.");
    }
    Ok(())
}

pub(in crate::testing) struct Selection {
    pub root: PathBuf,
    pub provider: Provider,
    pub python: String,
    pub ids: Vec<TestId>,
    pub locations: BTreeMap<String, (PathBuf, usize)>,
}

fn location<'a>(model: &'a Explorer, id: &TestId) -> Result<(&'a Path, usize), &'static str> {
    let source = model
        .tests
        .get(id)
        .filter(|case| case.status != Status::Missing && id.target == Target::Python)
        .and_then(|case| case.source.as_ref())
        .ok_or("Coverage requires discovered local Python sources. Discover again.")?;
    let relative = source
        .path
        .strip_prefix(&model.root)
        .map_err(|_| "A test source is outside the active folder.")?;
    Ok((relative, source.line))
}

impl Selection {
    pub fn capture(model: &Explorer, state: &VsrAppState) -> Result<Self, &'static str> {
        eligible(model, state)?;
        let ids = model.tree.selected_ids();
        if ids.is_empty() {
            return Err("Select a discovered Python test or group first.");
        }
        let mut locations = BTreeMap::new();
        for id in &ids {
            let (relative, line) = location(model, id)?;
            if id.name.trim().is_empty()
                || id.name.chars().any(char::is_control)
                || locations.insert(id.name.to_string(), (relative.to_owned(), line)).is_some()
            {
                return Err("Invalid or ambiguous Python test ID. Discover again.");
            }
        }
        Ok(Self {
            root: model.root.clone(),
            provider: model.provider,
            python: model.python.clone(),
            ids,
            locations,
        })
    }

    pub fn current(&self, model: &Explorer, state: &VsrAppState) -> bool {
        self.root == model.root
            && self.provider == model.provider
            && self.python == model.python
            && eligible(model, state).is_ok()
            && self.ids == model.tree.selected_ids()
            && self.ids.iter().all(|id| {
                self.locations
                    .get(id.name.as_ref())
                    .is_some_and(|(path, line)| location(model, id) == Ok((path.as_path(), *line)))
            })
    }
}
