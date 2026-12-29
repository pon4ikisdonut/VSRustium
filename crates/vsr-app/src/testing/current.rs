//! A file run is a closed set of discovered IDs. Never fall back to Run All.
mod cursor;

use super::{coverage, Action, Cases, Explorer, Overlay, Provider, Status, Target, VsrAppState};
use egui::Context;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use vsr_core::DocumentId;

pub(super) const CHANGED: &str = "Current file changed. Save it and Discover tests again.";
const DISCOVER: &str = "No matching tests. Use Discover for this file’s test provider.";
const LIMIT: usize = 1024 * 1024;

pub(super) fn eligible(model: &Explorer, state: &VsrAppState) -> Result<(), &'static str> {
    if state.active_root() != Some(&model.root)
        || state.remote.is_mounted()
        || model.in_container
        || model.route.is_some()
    {
        return Err("Open a local folder and select a local test provider.");
    }
    if !model.provider.uses_python() && model.provider != Provider::Node {
        return Err("Choose unittest, pytest or node:test and Discover tests.");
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
    doc: DocumentId,
    version: u64,
}

pub(super) struct CursorRun {
    pub catalog: Arc<coverage::Selection>,
    pub line: usize,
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
        for (id, case) in &model.tests {
            let here = case.source.as_ref().is_some_and(|s| s.path == *path);
            let digest = match &id.target {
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
        let revision = revision.ok_or(DISCOVER)?;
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
            && state.active_root() == Some(&model.root)
            && state.active_doc().is_some_and(|d| {
                d.id == self.doc
                    && d.version == self.version
                    && d.path.as_ref() == Some(&self.path)
                    && !d.is_dirty()
            })
    }

    pub fn verify(&self) -> io::Result<()> {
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
    capture: fn(&Explorer, &VsrAppState) -> Result<Plan, &'static str>,
) {
    let id = egui::Id::new("test-explorer");
    let stored = ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Explorer>>>(id).clone());
    state.test_watch.observe(&stored);
    let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
    model.poll(state);
    model.history.hide();
    crate::actions::open_overlay(state, Overlay::Testing);
    match capture(&model, state) {
        Ok(plan) => model.start(state, ctx, Action::File(Arc::new(plan))),
        Err(reason) => {
            if model.pending.is_none() {
                model.status = reason;
            }
            state.toast(vsr_core::NotificationLevel::Warning, reason);
        }
    }
}
