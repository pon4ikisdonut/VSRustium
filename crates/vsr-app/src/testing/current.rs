//! A file run is a closed set of discovered IDs. Never fall back to Run All.
mod cursor;
pub(super) mod gutter;

use super::{
    cargo, coverage, Action, Cases, Explorer, Overlay, Provider, Status, Target, VsrAppState,
};
use egui::Context;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use vsr_core::DocumentId;

pub(super) const CHANGED: &str = "Current file changed. Save it and Discover tests again.";
const DISCOVER: &str = "No matching tests. Use Discover for this file’s test provider.";
pub(super) const LIMIT: usize = 1024 * 1024;
const RUST: &str = "Discover ordinary #[test] functions in one local Cargo lib, bin or integration test target. Custom harnesses, generated tests and ambiguous sources are unsupported.";

pub(super) fn eligible(model: &Explorer, state: &VsrAppState) -> Result<(), &'static str> {
    if state.active_root() != Some(&model.root)
        || state.remote.is_mounted()
        || model.in_container
        || model.route.is_some()
    {
        return Err("Open a local folder and select a local test provider.");
    }
    if model.provider == Provider::Extension {
        return Err("Choose Cargo, unittest, pytest or node:test and Discover tests.");
    }
    if model.pending.is_some() || model.coverage.importing() {
        return Err("Wait for the current test operation.");
    }
    let doc = state.active_doc().ok_or("Open a saved test file first.")?;
    if doc.is_dirty() || doc.path.is_none() {
        return Err("Save the current file before running tests.");
    }
    if !doc.path.as_ref().is_some_and(|p| p.starts_with(&model.root)) {
        return Err("Open a test file inside the active folder.");
    }
    if !model.trusted {
        return Err("Trust the active folder in Test Explorer before running tests.");
    }
    if !model.can_start() {
        return Err("Choose a Python interpreter.");
    }
    if model.auto.stale() {
        return Err(CHANGED);
    }
    if model.tests.is_empty() {
        return Err(DISCOVER);
    }
    Ok(())
}

pub(super) struct Plan {
    pub selection: Arc<coverage::Selection>,
    // At Cursor still checks the entire collected file before narrowing to one definition.
    pub cursor: Option<CursorRun>,
    pub path: PathBuf,
    pub revision: [u8; 32],
    pub cargo: Option<Arc<cargo::Catalog>>,
    pub interpreter: Option<Arc<super::continuous::Interpreter>>,
    // A continuous Node run owns a subset. Check the original file's
    // complete static ID/line catalog again before running that subset.
    pub node_catalog: Option<Arc<coverage::Selection>>,
    pub doc: DocumentId,
    pub version: u64,
}

pub(super) struct CursorRun {
    pub catalog: Arc<coverage::Selection>,
    pub line: usize,
    pub byte: Option<usize>,
    pub from_gutter: bool,
}

impl Plan {
    pub fn capture(model: &Explorer, state: &VsrAppState) -> Result<Self, &'static str> {
        eligible(model, state)?;
        let doc = state.active_doc().ok_or(CHANGED)?;
        let path = doc.path.as_ref().ok_or(CHANGED)?;
        let relative = path.strip_prefix(&model.root).map_err(|_| CHANGED)?;
        if doc.buffer.len_bytes() > LIMIT {
            return Err("Run File supports test files up to 1 MiB.");
        }
        let mut ids = Vec::new();
        let mut revision = None;
        let mut cargo = None;
        for (id, case) in &model.tests {
            let here = case.source.as_ref().is_some_and(|s| s.path == *path);
            let digest = match &id.target {
                Target::Cargo(target) if model.provider == Provider::Rust && here => {
                    if target.is_doc() {
                        return Err(
                            "This file includes doctests. Select tests in Test Explorer instead.",
                        );
                    }
                    let catalog = case.cargo_catalog.as_ref().ok_or(RUST)?;
                    if !Arc::ptr_eq(cargo.get_or_insert_with(|| catalog.clone()), catalog) {
                        return Err("This file belongs to multiple Cargo targets. Select tests in Test Explorer.");
                    }
                    catalog.revision(id, case.source.as_ref().ok_or(CHANGED)?)
                }
                Target::Python if model.provider.uses_python() && here => {
                    case.python_revision.as_deref()
                }
                Target::Node { file, .. }
                    if model.provider == Provider::Node && Path::new(file.as_ref()) == relative =>
                {
                    if !here {
                        return Err(CHANGED);
                    }
                    case.node_revision.as_deref()
                }
                _ => continue,
            };
            let digest = digest.ok_or("No verified source revision. Discover tests again.")?;
            if case.status == Status::Missing
                || revision.replace(*digest).is_some_and(|old| old != *digest)
            {
                return Err(CHANGED);
            }
            ids.push(id.clone());
        }
        let revision =
            revision.ok_or(if model.provider == Provider::Rust { RUST } else { DISCOVER })?;
        if let Some(catalog) = &cargo {
            if !catalog.matches(path, &ids) {
                return Err(CHANGED);
            }
            if !catalog.clean(state) {
                return Err("Save the Cargo manifest and Rust test modules before running tests.");
            }
        }
        let active: [u8; 32] = Sha256::digest(doc.to_save_bytes()).into();
        if active != revision {
            return Err(CHANGED);
        }
        let selection = Arc::new(coverage::Selection::from_ids(model, ids)?);
        Ok(Self {
            selection,
            cursor: None,
            path: path.clone(),
            revision,
            cargo,
            interpreter: None,
            node_catalog: None,
            doc: doc.id,
            version: doc.version,
        })
    }

    pub fn current(&self, model: &Explorer, state: &VsrAppState) -> bool {
        model.trusted
            && !model.in_container
            && model.route.is_none()
            && !state.remote.is_mounted()
            && !model.auto.stale()
            && self.selection.root == model.root
            && self.selection.provider == model.provider
            && self.selection.python == model.python
            && self.cargo.as_ref().is_none_or(|catalog| {
                catalog.clean(state)
                    && self
                        .selection
                        .ids
                        .first()
                        .and_then(|id| model.tests.get(id))
                        .and_then(|case| case.cargo_catalog.as_ref())
                        .is_some_and(|known| Arc::ptr_eq(known, catalog))
            })
            && state.active_root() == Some(&model.root)
            && state.active_doc().is_some_and(|d| {
                d.id == self.doc
                    && d.version == self.version
                    && d.path.as_ref() == Some(&self.path)
                    && !d.is_dirty()
            })
    }

    pub fn verify(&self) -> io::Result<()> {
        if let Some(catalog) = &self.cargo {
            let ids = &self.selection.ids;
            let valid = match &self.cursor {
                None => catalog.matches(&self.path, ids),
                Some(cursor) => {
                    let file = &cursor.catalog.ids;
                    catalog.matches(&self.path, file)
                        && matches!(ids.as_slice(), [id]
                        if file.contains(id) && cursor.byte.and_then(|b| catalog.at(id, b)) == Some(cursor.line))
                }
            };
            if !valid || !catalog.unchanged(&self.selection.root) {
                return Err(io::Error::other(
                    "Cargo test selection, manifest or module changed. Discover again.",
                ));
            }
        }
        if read(&self.selection.root, &self.path, LIMIT)
            .is_none_or(|(digest, _)| digest != self.revision)
        {
            return Err(io::Error::other(CHANGED));
        }
        Ok(())
    }
}

fn read(root: &Path, path: &Path, limit: usize) -> Option<([u8; 32], usize)> {
    let (canonical, meta) = coverage::inspect_local(root, path).ok()?;
    if canonical != path {
        return None;
    }
    let bytes = coverage::read_checked(
        &canonical,
        &meta,
        limit as u64,
        "Test file exceeds discovery budget",
    )
    .ok()?;
    Some((Sha256::digest(&bytes).into(), bytes.len()))
}

// Only a complete, successful local discovery can authorize a Python file.
// Read each test source once on the worker, within the same budget as Node.
pub(super) fn pin(root: &Path, tests: &mut Cases) {
    let mut remaining = 16 * LIMIT;
    let mut cache = BTreeMap::new();
    for case in tests.values_mut() {
        let Some(source) = &case.source else { continue };
        let revision = cache.entry(&source.path).or_insert_with(|| {
            if remaining == 0 {
                return None;
            }
            let (digest, len) = read(root, &source.path, remaining.min(LIMIT))?;
            remaining -= len;
            Some(Arc::new(digest))
        });
        case.python_revision.clone_from(revision);
    }
}

pub(crate) fn run_current_file(state: &mut VsrAppState, ctx: &Context) {
    run(state, ctx, Plan::capture);
}

pub(crate) fn run_at_cursor(state: &mut VsrAppState, ctx: &Context) {
    run(state, ctx, Plan::at_cursor);
}

fn run(
    state: &mut VsrAppState,
    ctx: &Context,
    capture: impl FnOnce(&Explorer, &VsrAppState) -> Result<Plan, &'static str>,
) {
    let stored = super::explorer(state, ctx);
    let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
    model.poll(state);
    model.history.hide();
    let captured = capture(&model, state);
    // Keep an already visible test sidebar live. Closing the modal revokes
    // its approval, which would otherwise hide the result after each click.
    let in_sidebar = state.sidebar_visible
        && state.active_view == crate::state::ActivityView::Testing
        && captured
            .as_ref()
            .is_ok_and(|plan| plan.cursor.as_ref().is_some_and(|run| run.from_gutter));
    if !in_sidebar {
        crate::actions::open_overlay(state, Overlay::Testing);
    }
    match captured {
        Ok(plan) => model.start(state, ctx, Action::File(Arc::new(plan))),
        Err(reason) => {
            if model.pending.is_none() {
                model.status = reason;
            }
            state.toast(vsr_core::NotificationLevel::Warning, reason);
        }
    }
}
