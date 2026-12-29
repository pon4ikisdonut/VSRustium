//! Closed files keep their last saved marker set. A hot-exit draft has its
//! own digest and rows and must never substitute for the saved source.
use super::{
    storage::{regular, Scope, MAX_SOURCE},
    Breakpoints, EditorDocument,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use vsr_workspace::FileSnapshot;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Recovery {
    pub digest: [u8; 32],
    pub points: Breakpoints,
    pub links: Vec<(usize, usize)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Unchecked,
    Verified,
    Changed,
    /// An editor is open on a different revision. Keep both sets separate.
    Unbound,
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(super) snapshot: FileSnapshot,
    pub points: Breakpoints,
    pub(super) recovery: Option<Recovery>,
    status: Status,
}

fn digest(doc: &EditorDocument) -> [u8; 32] {
    let mut hash = Sha256::new();
    for chunk in doc.buffer.rope().chunks() {
        hash.update(chunk.as_bytes());
    }
    hash.finalize().into()
}

fn valid_rows(points: &Breakpoints, lines: usize) -> bool {
    points.iter().next_back().is_none_or(|last| *last < lines)
}

impl Entry {
    pub(super) fn loaded(snapshot: FileSnapshot, points: Breakpoints) -> Self {
        Self { snapshot, points, recovery: None, status: Status::Unchecked }
    }

    pub fn changed(&self) -> bool {
        matches!(self.status, Status::Changed | Status::Unbound)
    }

    pub fn unbound(&self) -> bool {
        self.status == Status::Unbound
    }

    pub(super) fn require_review(&mut self) {
        self.points.require_review();
        if let Some(recovery) = &mut self.recovery {
            recovery.points.require_review();
        }
    }

    pub(super) fn closed(&mut self) {
        if self.unbound() {
            self.status = Status::Changed;
        }
    }

    pub(super) fn verified(&self) -> bool {
        self.status == Status::Verified
    }

    fn matches(&self, snapshot: FileSnapshot) -> bool {
        self.snapshot.size == snapshot.size && self.snapshot.fnv1a_hash == snapshot.fnv1a_hash
    }

    pub(super) fn check_source(&self, path: &Path, budget: &mut u64) -> Option<()> {
        let meta = fs::symlink_metadata(path).ok()?;
        if !regular(&meta, false)
            || meta.len() != self.snapshot.size
            || meta.len() > MAX_SOURCE
            || path.canonicalize().ok()? != path
        {
            return None;
        }
        *budget = budget.checked_sub(meta.len())?;
        let mut bytes = Vec::new();
        let file = crate::file_access::open_regular(path).ok()?;
        if file.metadata().ok()?.len() != meta.len() {
            return None;
        }
        file.take(meta.len() + 1).read_to_end(&mut bytes).ok()?;
        if !self.matches(FileSnapshot::from_bytes(&bytes, 0))
            || std::str::from_utf8(&bytes).is_err()
        {
            return None;
        }
        valid_rows(&self.points, bytes.split(|b| *b == b'\n').count()).then_some(())
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Catalog {
    pub(super) scope: Option<Scope>,
    pub files: BTreeMap<PathBuf, Entry>,
    revision: Option<[u8; 32]>,
    pub(super) dirty: bool,
    pub warning: Option<&'static str>,
}

impl Catalog {
    pub(super) fn load(scope: Scope) -> Self {
        let mut catalog = Self::default();
        match scope.load() {
            Ok((files, revision)) => {
                catalog.files = files;
                catalog.revision = revision;
            }
            Err(_) => catalog.warning = Some("Cannot read saved breakpoints. Keeping changes in memory to protect the original data."),
        }
        catalog.scope = Some(scope);
        catalog
    }

    pub(super) fn flush(&mut self) {
        let Some(scope) = &self.scope else { return };
        if !self.dirty || self.warning.is_some() {
            return;
        }
        match scope.save(&self.files, self.revision) {
            Ok(revision) => {
                self.dirty = false;
                self.revision = Some(revision);
            }
            Err(_) => self.warning = Some("Breakpoint data changed or could not be saved. Changes are in memory only. Reopen the workspace to reload."),
        }
    }

    pub fn forget(&mut self, path: &Path) {
        self.dirty |= self.files.remove(path).is_some();
    }

    pub(super) fn observe(
        &mut self,
        doc: &EditorDocument,
        snapshot: FileSnapshot,
        keep_draft: bool,
    ) {
        let Some(path) = &doc.path else { return };
        let old = self.files.get(path);
        if (doc.breakpoints.is_empty() && old.is_none())
            || !self.scope.as_ref().is_some_and(|s| s.contains(path))
        {
            return;
        }
        if snapshot.size > MAX_SOURCE || doc.malformed_utf8_count != 0 || path.to_str().is_none() {
            return;
        }
        // Opening a changed file must not erase a stored marker set.
        if old.is_some_and(Entry::unbound) {
            return;
        }
        let draft = keep_draft && doc.is_dirty() && doc.buffer.len_bytes() <= MAX_SOURCE as usize;
        let (points, links) = match doc.history.breakpoints_at_save(&doc.breakpoints, draft) {
            Some(saved) => (saved.points, saved.links),
            None => {
                // The saved undo branch is gone. Preserve only the known
                // disk set and do not invent a mapping into the current draft.
                let prior = old.filter(|e| e.matches(snapshot)).map(|e| e.points.clone());
                (prior.unwrap_or_default(), Vec::new())
            }
        };
        let recovery = (draft && (!points.is_empty() || !doc.breakpoints.is_empty()))
            .then(|| Recovery { digest: digest(doc), points: doc.breakpoints.clone(), links });
        if points.is_empty() && recovery.is_none() {
            self.forget(path);
            return;
        }
        if old.is_some_and(|e| e.matches(snapshot) && e.points == points && e.recovery == recovery)
        {
            return;
        }
        self.files
            .insert(path.clone(), Entry { snapshot, points, recovery, status: Status::Verified });
        self.dirty = true;
    }

    pub fn attach(&mut self, doc: &mut EditorDocument, snapshot: FileSnapshot) {
        let Some(path) = &doc.path else { return };
        let Some(entry) = self.files.get_mut(path) else { return };
        if entry.matches(snapshot)
            && !doc.is_dirty()
            && doc.malformed_utf8_count == 0
            && valid_rows(&entry.points, doc.buffer.len_lines())
            && path.canonicalize().ok().as_ref() == Some(path)
        {
            doc.breakpoints = entry.points.clone();
            entry.status = Status::Verified;
        } else {
            entry.status = Status::Unbound;
        }
    }

    pub(super) fn recover(&self, doc: &mut EditorDocument, disk: Breakpoints) {
        let backup = doc
            .path
            .as_ref()
            .and_then(|p| self.files.get(p))
            .filter(|e| e.verified())
            .and_then(|e| e.recovery.as_ref())
            .filter(|backup| {
                doc.buffer.len_bytes() <= MAX_SOURCE as usize
                    && valid_rows(&backup.points, doc.buffer.len_lines())
                    && digest(doc) == backup.digest
            });
        if let Some(backup) = backup {
            doc.breakpoints = backup.points.clone();
        }
        doc.history
            .set_recovery_breakpoints(disk, backup.map(|b| b.links.clone()).unwrap_or_default());
    }

    pub(super) fn validate(&mut self, path: &Path, budget: &mut u64) -> bool {
        let Some(entry) = self.files.get_mut(path) else { return false };
        if entry.unbound() {
            return false;
        }
        let valid = entry.check_source(path, budget).is_some();
        entry.status = if valid { Status::Verified } else { Status::Changed };
        valid
    }
}

#[cfg(all(test, unix))]
#[test]
fn saved_breakpoint_sources_must_be_regular_and_match_the_saved_revision() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("source.py");
    let saved = b"one\ntwo";
    let entry = Entry::loaded(FileSnapshot::from_bytes(saved, 0), Breakpoints::default());
    let check = || entry.check_source(&path, &mut { MAX_SOURCE });
    fs::write(&path, saved).unwrap();
    assert!(check().is_some());
    fs::write(&path, b"one\ntee").unwrap();
    assert!(check().is_none());
    fs::remove_file(&path).unwrap();
    let target = root.join("other.py");
    fs::write(&target, saved).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(check().is_none());
    fs::remove_file(&path).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR).unwrap();
    assert!(check().is_none());
}
