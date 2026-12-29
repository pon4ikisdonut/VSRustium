//! Project the report onto saved editor buffers. The reader already checks
//! source metadata. Never open an LCOV-supplied path during painting.
use super::{FileCoverage, VsrAppState};
use crate::testing::Explorer;
use egui::{Context, Id};
use std::fs::Metadata;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use vsr_core::{NotificationLevel, Position};
use vsr_editor::EditorDocument;
use vsr_workspace::FileSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::testing) struct Stamp {
    size: u64,
    modified: u128,
}

impl Stamp {
    pub(in crate::testing) fn capture(
        meta: &Metadata,
        report_time: Option<SystemTime>,
    ) -> Option<Self> {
        let modified = meta.modified().ok()?;
        if report_time.is_some_and(|t| modified > t) {
            return None;
        }
        let modified = modified.duration_since(UNIX_EPOCH).ok()?.as_nanos();
        (modified != 0).then_some(Self { size: meta.len(), modified })
    }

    fn matches(self, snapshot: &FileSnapshot) -> bool {
        self.modified == snapshot.mtime_unix_nanos && self.size == snapshot.size
    }
}

pub(crate) struct Lines(Arc<FileCoverage>);

impl Lines {
    pub(crate) fn at(&self, row: usize) -> Option<bool> {
        let line = row.checked_add(1)?;
        if self.0.missed.binary_search(&line).is_ok() {
            Some(false)
        } else {
            self.0.covered.binary_search(&line).is_ok().then_some(true)
        }
    }

    fn next(&self, row: usize, forward: bool) -> Option<usize> {
        let line = row.checked_add(1)?;
        let missed = &self.0.missed;
        let next = if forward {
            missed.get(missed.partition_point(|n| *n <= line)).or_else(|| missed.first())
        } else {
            missed[..missed.partition_point(|n| *n < line)].last().or_else(|| missed.last())
        };
        next?.checked_sub(1)
    }
}

fn lookup(
    state: &VsrAppState,
    doc: &EditorDocument,
    ctx: &Context,
    painting: bool,
) -> Option<Lines> {
    let path = doc.path.as_deref()?;
    if doc.is_dirty()
        || state.remote.contains_path(path)
        || state.conflict_states.contains_key(path)
    {
        return None;
    }
    let snapshot = state.file_snapshots.get(path)?;
    let root = state.active_root()?;
    let relative = path.strip_prefix(root).ok()?;
    // One nonblocking lookup per editor, independent of the number of rows.
    let model = ctx.data(|d| d.get_temp::<Arc<Mutex<Explorer>>>(Id::new("test-explorer")))?;
    let model = model.try_lock().ok()?;
    if model.root != *root || (painting && model.coverage.hide_gutter) {
        return None;
    }
    let files = &model.coverage.report.as_ref()?.files;
    let index = files.binary_search_by(|f| f.relative.as_path().cmp(relative)).ok()?;
    let data = &files[index];
    let last = data.covered.last().max(data.missed.last()).copied()?;
    if last > doc.buffer.len_lines() || !data.stamp?.matches(snapshot) {
        return None;
    }
    Some(Lines(data.clone()))
}

pub(crate) fn editor_coverage(
    state: &VsrAppState,
    doc: &EditorDocument,
    ctx: &Context,
) -> Option<Lines> {
    lookup(state, doc, ctx, true)
}

pub(crate) fn visit_missed(state: &mut VsrAppState, ctx: &Context, forward: bool) {
    let target = state.active_doc().and_then(|doc| {
        lookup(state, doc, ctx, false).map(|lines| lines.next(doc.cursor_position().line, forward))
    });
    let text = match target {
        Some(Some(row)) => {
            state.jump_to(state.active_tab, Position::new(row, 0));
            ctx.request_repaint();
            return;
        }
        Some(None) => "All measured lines in this file are covered.",
        None => "Open a saved file and load current coverage in Test Explorer.",
    };
    state.toast(NotificationLevel::Info, text);
}
