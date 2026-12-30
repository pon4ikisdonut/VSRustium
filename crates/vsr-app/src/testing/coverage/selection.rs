//! Pin a reviewed local selection. Never infer "all" from an empty list.
use crate::testing::{Explorer, Provider, Status, Target, TestId, VsrAppState};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(in crate::testing) fn eligible(
    model: &Explorer,
    state: &VsrAppState,
) -> Result<(), &'static str> {
    if model.in_container || model.route.is_some() {
        return Err("Coverage cannot run in a Dev Container.");
    }
    if model.provider == Provider::Rust {
        return Err("Choose a Python, node:test or extension coverage provider.");
    }
    if state.active_root() != Some(&model.root) || !model.trusted {
        return Err("Trust the active folder before running tests.");
    }
    if model.provider.uses_python() && model.python.trim().is_empty() {
        return Err("Choose a Python executable first.");
    }
    if model.pending.is_some() || model.coverage.importing() {
        return Err("Wait for the current test run or LCOV import to finish.");
    }
    if model.auto.stale() {
        return Err("Saved files changed. Discover tests again before measuring coverage.");
    }
    if model.provider == Provider::Extension && !crate::testing::adapter::can_measure(model, state)
    {
        return Err("Select tests supported by the active Coverage profile.");
    }
    if !model.tree.has_selection() {
        return Err("Select a discovered test or group first.");
    }
    Ok(())
}

#[derive(Clone)]
pub(in crate::testing) struct Selection {
    pub root: PathBuf,
    pub provider: Provider,
    pub python: String,
    pub ids: Vec<TestId>,
    pub locations: BTreeMap<String, (PathBuf, usize)>,
    pub node: Option<NodeSource>,
    pub adapter_index: Option<(Arc<crate::testing::adapter::Index>, u32)>,
}

// A group in the Node tree belongs to one entry file. Keep the full ID,
// including all suite components, even for tests with identical leaf names.
#[derive(Clone, PartialEq)]
pub(in crate::testing) struct NodeSource {
    pub file: Arc<str>,
    pub revision: Arc<[u8; 32]>,
    pub lines: BTreeMap<TestId, usize>,
}

impl NodeSource {
    fn capture(model: &Explorer, ids: &[TestId]) -> Result<Self, &'static str> {
        const CHANGED: &str = "Select tests declared in one saved Node test file. Discover again.";
        let first = ids.first().ok_or(CHANGED)?;
        let Target::Node { file, .. } = &first.target else { return Err(CHANGED) };
        let revision =
            model.tests.get(first).and_then(|c| c.node_revision.as_ref()).ok_or(CHANGED)?;
        let mut lines = BTreeMap::new();
        for id in ids {
            let Target::Node { file: entry, suite } = &id.target else { return Err(CHANGED) };
            let case = model.tests.get(id).ok_or(CHANGED)?;
            let source = case.source.as_ref().ok_or(CHANGED)?;
            if entry != file
                || case.node_revision.as_ref() != Some(revision)
                || source.path.strip_prefix(&model.root).ok() != Some(Path::new(file.as_ref()))
                || case.status == Status::Missing
                || source.line == 0
                || lines.insert(id.clone(), source.line).is_some()
            {
                return Err(CHANGED);
            }
            if suite
                .iter()
                .map(String::as_str)
                .chain([id.name.as_ref()])
                .any(|s| s.trim().is_empty() || s.chars().any(char::is_control))
            {
                return Err("This Node test name cannot be selected reliably.");
            }
        }
        Ok(Self { file: file.clone(), revision: revision.clone(), lines })
    }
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
    fn selected(model: &Explorer) -> Vec<TestId> {
        let mut ids = model.tree.selected_ids();
        if model.provider == Provider::Extension {
            ids.retain(|id| model.adapter.allows(id, true));
        }
        ids
    }

    pub fn capture(model: &Explorer, state: &VsrAppState) -> Result<Self, &'static str> {
        eligible(model, state)?;
        Self::from_ids(model, Self::selected(model))
    }

    pub(in crate::testing) fn from_ids(
        model: &Explorer,
        ids: Vec<TestId>,
    ) -> Result<Self, &'static str> {
        if ids.is_empty() {
            return Err("Select a discovered test or group first.");
        }
        let mut locations = BTreeMap::new();
        let node = if model.provider == Provider::Node {
            let source = NodeSource::capture(model, &ids)?;
            crate::testing::runner::node::validate_known(&ids, &model.tests)?;
            Some(source)
        } else if model.provider == Provider::Rust {
            if !ids.iter().all(|id| {
                matches!(&id.target, Target::Cargo(t) if !t.is_doc())
                    && model
                        .tests
                        .get(id)
                        .is_some_and(|c| c.cargo_catalog.is_some() && c.status != Status::Missing)
            }) {
                return Err("Invalid Cargo test selection. Discover again.");
            }
            None
        } else if model.provider == Provider::Extension {
            None
        } else {
            for id in &ids {
                let (relative, line) = location(model, id)?;
                if id.name.trim().is_empty()
                    || id.name.chars().any(char::is_control)
                    || locations.insert(id.name.to_string(), (relative.to_owned(), line)).is_some()
                {
                    return Err("Invalid or ambiguous Python test ID. Discover again.");
                }
            }
            None
        };
        Ok(Self {
            root: model.root.clone(),
            provider: model.provider,
            python: model.python.clone(),
            ids,
            locations,
            node,
            adapter_index: model
                .adapter
                .index
                .clone()
                .zip(model.adapter.profile(true).map(|p| p.serial)),
        })
    }

    pub fn current(&self, model: &Explorer, state: &VsrAppState) -> bool {
        self.root == model.root
            && self.provider == model.provider
            && self.python == model.python
            && eligible(model, state).is_ok()
            && self.ids == Self::selected(model)
            && match &self.node {
                Some(source) => {
                    self.provider == Provider::Node
                        && NodeSource::capture(model, &self.ids).as_ref() == Ok(source)
                }
                None if self.provider == Provider::Extension => {
                    self.adapter_index.as_ref().zip(model.adapter.index.as_ref()).is_some_and(
                        |((before, serial), now)| {
                            Arc::ptr_eq(before, now)
                                && model.adapter.profile(true).is_some_and(|p| p.serial == *serial)
                        },
                    ) && self.ids.iter().all(|id| model.tests.contains_key(id))
                }
                None => {
                    self.provider.uses_python()
                        && self.ids.iter().all(|id| {
                            self.locations.get(id.name.as_ref()).is_some_and(|(path, line)| {
                                location(model, id) == Ok((path.as_path(), *line))
                            })
                        })
                }
            }
    }
}
