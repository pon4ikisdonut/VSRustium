//! Per-workspace hot exit. Clean files always come from disk. Only unsaved
//! documents need a text backup, kept in the user's private data directory.
mod checkpoint;
mod storage;
pub(crate) use checkpoint::{start as start_checkpoint, Owner, Progress};

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use vsr_core::{LanguageId, LineEnding, NotificationLevel};
use vsr_editor::{normalize_cursors, Cursor, EditGroup, EditOp, EncodingInfo, ScrollState};
use vsr_workspace::{atomic_write, FileLockGuard, FileSnapshot, WorkspaceError};

use crate::state::activity_bar;
use crate::state::split::Layout;
use crate::state::{TabContent, VsrAppState};

/// The editor retains tabs when changing folders in the same window. Track
/// the last checkpoint this window wrote or restored, without keeping any
/// document text. A different window starts with its own empty history.
#[derive(Clone, Default)]
pub(crate) struct History(Arc<Mutex<VecDeque<Revision>>>);

struct Revision {
    path: PathBuf,
    digest: [u8; 32],
    activity_bar: activity_bar::Layout,
}

impl History {
    fn seen(&self, path: &Path, digest: &[u8; 32]) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|entry| entry.path == path && &entry.digest == digest)
    }

    fn activity_bar(&self, path: &Path) -> activity_bar::Layout {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|entry| entry.path == path)
            .map(|entry| entry.activity_bar)
            .unwrap_or_default()
    }

    fn remember(&self, path: &Path, digest: [u8; 32], activity_bar: activity_bar::Layout) {
        let mut recent = self.0.lock().unwrap_or_else(|e| e.into_inner());
        recent.retain(|entry| entry.path != path);
        recent.push_front(Revision { path: path.to_owned(), digest, activity_bar });
        recent.truncate(128);
    }
}

#[derive(Serialize, Deserialize)]
struct Session<T = String> {
    // Keep this first so editor_digest can skip just the preference without
    // serializing or scanning the document backups again.
    #[serde(default, skip_serializing_if = "activity_bar::Layout::is_default")]
    activity_bar: activity_bar::Layout,
    workspace: Option<PathBuf>,
    active: Option<u64>,
    secondary: Option<u64>,
    // Older checkpoints always put the active tab on the left.
    #[serde(default)]
    right_pane_active: bool,
    #[serde(default, deserialize_with = "restore_layout", skip_serializing_if = "Option::is_none")]
    split_layout: Option<Layout>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pinned: BTreeSet<u64>,
    tabs: Vec<(u64, Tab<T>)>,
}

// Only skip an exact leading field in our validated JSON. For other encodings,
// compare conservatively so a changed backup can never be mistaken for a pin.
fn editor_digest(bytes: &[u8]) -> [u8; 32] {
    let fields = bytes.strip_prefix(b"{").unwrap_or(bytes);
    let editors = fields.strip_prefix(br#""activity_bar":"#).and_then(|value| {
        let mut layout =
            serde_json::Deserializer::from_slice(value).into_iter::<serde::de::IgnoredAny>();
        layout.next()?.ok()?;
        value[layout.byte_offset()..].strip_prefix(b",")
    });
    Sha256::digest(editors.unwrap_or(fields)).into()
}

// A damaged layout preference must not prevent recovery of unsaved text.
fn restore_layout<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Layout>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value::<Layout>(value).ok().filter(|l| (100..=900).contains(&l.first)))
}

#[derive(Serialize, Deserialize)]
enum Tab<T = String> {
    Welcome,
    Settings,
    Editor {
        path: Option<PathBuf>,
        name: String,
        language: LanguageId,
        cursors: Vec<Cursor>,
        scroll: ScrollState,
        backup: Option<Backup<T>>,
    },
}

#[derive(Serialize, Deserialize)]
struct Backup<T = String> {
    baseline: Option<FileSnapshot>,
    text: T,
    encoding: EncodingInfo,
    ending: LineEnding,
}

fn session_path(state: &VsrAppState) -> PathBuf {
    let name = match state.workspace_id() {
        Some(root) => {
            let hash = FileSnapshot::from_bytes(root.as_os_str().as_encoded_bytes(), 0).fnv1a_hash;
            format!("{hash:016x}.json")
        }
        None => "empty-window.json".to_owned(),
    };
    state.paths.data_dir.join("sessions-v1").join(name)
}

// Keep a stable lock file separate from the atomically replaced JSON checkpoint.
// Never unlink the lock on drop: another process may already hold its inode.
fn acquire(state: &VsrAppState) -> Result<Owner> {
    let path = session_path(state);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path.parent().expect("session directory"))?;

    storage::directory(&path)?;
    match FileLockGuard::try_lock_exclusive(&path.with_extension("owner")) {
        Ok(lock) => Ok(Owner::new(lock)),
        Err(WorkspaceError::FileLocked(_)) => {
            anyhow::bail!("Another window owns recovery for this workspace")
        }
        Err(err) => Err(err.into()),
    }
}

fn requested(state: &VsrAppState) -> bool {
    !state.remote.is_mounted()
        && state.settings.extra.get("files.hotExit").and_then(|v| v.as_str()) != Some("off")
}

/// Track the preference separately from lock ownership. A failed lock or checkpoint
/// must not trigger another attempt (and a warning) on every frame.
pub(crate) struct Preference {
    enabled: bool,
    paused: Option<FileSnapshot>,
}

impl Preference {
    pub(crate) fn new(state: &VsrAppState) -> Self {
        Self { enabled: requested(state), paused: None }
    }

    pub(crate) fn sync(&mut self, state: &mut VsrAppState) -> bool {
        let enabled = requested(state);
        if self.enabled == enabled {
            return false;
        }
        self.enabled = enabled;
        if enabled {
            // A live window already has its own tabs, selections and undo history.
            // Reacquire ownership without replaying a stale checkpoint over them.
            let paused = self.paused.take();
            connect(state, |state| protect_other_drafts(state, paused));
        } else {
            state.hot_exit_enabled = false;
            // Capture the revision only after any earlier writes have finished.
            if let Some(owner) = &state.session_lock {
                if let Err(err) = owner.finish() {
                    state.toast(
                        NotificationLevel::Warning,
                        format!("Last recovery write failed. {err}"),
                    );
                }
            }
            self.paused = state
                .session_lock
                .as_ref()
                .and_then(|_| storage::read(&session_path(state)).ok().flatten())
                .map(|bytes| FileSnapshot::from_bytes(&bytes, 0));
            state.session_lock = None;
        }
        true
    }
}

// Another window may have owned recovery while this one was disabled. Leave
// its drafts intact if they have not been restored in this window.
fn protect_other_drafts(state: &mut VsrAppState, paused: Option<FileSnapshot>) -> Result<()> {
    let path = session_path(state);
    let Some(bytes) = storage::read(&path)? else { return Ok(()) };
    if paused.is_some_and(|snapshot| snapshot == FileSnapshot::from_bytes(&bytes, 0)) {
        return Ok(());
    }
    let previous: Session = serde_json::from_slice(&bytes)?;
    ensure!(previous.workspace.as_ref() == state.workspace_id(), "Session workspace mismatch");
    if previous.tabs.iter().any(|(_, tab)| matches!(tab, Tab::Editor { backup: Some(_), .. })) {
        let copy = storage::preserve(&path, &bytes, ".previous")?;
        state.toast(
            NotificationLevel::Warning,
            format!("Earlier unsaved drafts were preserved separately in {}", copy.display()),
        );
    }
    Ok(())
}

/// A switch releases the old workspace before checking the destination. If ownership
/// fails, this window must prompt for dirty tabs and leave the other backup untouched.
pub(crate) fn begin(state: &mut VsrAppState) {
    state.activity_bar = activity_bar::Layout::default();
    connect(state, |state| restore(state).map(|_| ()));
}

/// A folder change can beat the next periodic checkpoint. Flush only the
/// outgoing workspace while its identity and exclusive lock still agree.
pub(crate) fn flush_activity_bar(state: &mut VsrAppState) {
    if !state.hot_exit_enabled || !requested(state) {
        return;
    }
    let Ok((owner, path)) = current_owner(state) else { return };
    // A previous write can be saving a non-default layout while the user
    // clicks Reset. Let it finish before comparing the saved pins.
    if let Err(error) = owner.finish() {
        tracing::warn!("Could not finish the outgoing recovery checkpoint: {error}");
    }
    if state.recovery_history.activity_bar(&path) != state.activity_bar {
        if let Err(error) = save(state) {
            state.toast(
                NotificationLevel::Warning,
                format!("Could not save the Activity Bar layout. {error}"),
            );
        }
    }
}

fn connect(state: &mut VsrAppState, on_lock: impl FnOnce(&mut VsrAppState) -> Result<()>) {
    state.hot_exit_enabled = false;
    state.session_lock = None;
    if !requested(state) {
        return;
    }
    match acquire(state).and_then(|lock| {
        on_lock(state)?;
        Ok(lock)
    }) {
        Ok(lock) => {
            state.session_lock = Some(lock);
            state.hot_exit_enabled = true;
        }
        Err(err) => state.toast(
            NotificationLevel::Warning,
            format!("Hot exit disabled. Save changes before closing. {err}"),
        ),
    }
}

/// A cheap change detector. Avoid reading the rope on every frame.
pub(crate) fn fingerprint(state: &VsrAppState) -> u64 {
    let mut hash = DefaultHasher::new();
    state.workspace_id().hash(&mut hash);
    state.active_tab.hash(&mut hash);
    state.secondary_tab.hash(&mut hash);
    state.split_editor.hash(&mut hash);
    state.right_pane_active.hash(&mut hash);
    state.split_layout.hash(&mut hash);
    state.activity_bar.hash(&mut hash);
    for tab in &state.tabs {
        tab.id.hash(&mut hash);
        state.tab_pinned(tab.id).hash(&mut hash);
        if let TabContent::Editor(doc) = &tab.content {
            doc.path.hash(&mut hash);
            doc.version.hash(&mut hash);
            doc.is_dirty().hash(&mut hash);
            doc.language.hash(&mut hash);
            doc.line_ending().hash(&mut hash);
            std::mem::discriminant(&doc.encoding).hash(&mut hash);
            for cursor in &doc.cursors {
                (cursor.anchor, cursor.head).hash(&mut hash);
            }
        }
    }
    hash.finish()
}

/// Atomically checkpoint open tabs and unsaved buffers for the current workspace.
pub fn save(state: &VsrAppState) -> Result<()> {
    // A quit command can run in the frame that changed the setting.
    ensure!(requested(state), "Hot exit is disabled");
    persist(state, true)
}

/// Replace the checkpoint with file references only after an explicit discard.
pub fn discard(state: &VsrAppState) -> Result<()> {
    persist(state, false)
}

fn current_owner(state: &VsrAppState) -> Result<(&Owner, PathBuf)> {
    // A quit command can arrive between a folder switch and acquiring the new lock.
    let path = session_path(state);
    let owner = state
        .session_lock
        .as_ref()
        .filter(|owner| owner.lock.lock_path() == path.with_extension("owner"))
        .ok_or_else(|| anyhow::anyhow!("No recovery lock for this workspace"))?;
    Ok((owner, path))
}

fn persist(state: &VsrAppState, keep_edits: bool) -> Result<()> {
    let (owner, path) = current_owner(state)?;
    // Supersede even a failed periodic write with the exact final state.
    if let Err(err) = owner.finish() {
        tracing::warn!("Retrying failed recovery checkpoint on close: {err}");
    }
    capture(state, keep_edits).write(&path, &state.recovery_history)
}

// The JSON shape is unchanged. A captured rope shares its immutable chunks
// with the editor until either version is modified. Stream them into JSON.
struct Captured(vsr_editor::TextBuffer);

impl Serialize for Captured {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self.0.rope())
    }
}

impl Session<Captured> {
    fn write(&self, path: &Path, history: &History) -> Result<()> {
        let bytes = serde_json::to_vec(self)?;
        ensure!(bytes.len() as u64 <= storage::MAX_SESSION_BYTES, "Session exceeds 64 MiB");
        storage::validate(path)?;
        atomic_write(path, &bytes)?;
        history.remember(path, editor_digest(&bytes), self.activity_bar);
        Ok(())
    }
}

fn capture(state: &VsrAppState, keep_edits: bool) -> Session<Captured> {
    let mut tabs = Vec::new();
    for tab in &state.tabs {
        let saved = match &tab.content {
            TabContent::Welcome => Tab::Welcome,
            TabContent::Settings => Tab::Settings,
            TabContent::Diff { .. } | TabContent::Shortcuts => continue,
            TabContent::Editor(doc) => {
                if !keep_edits && doc.path.is_none() {
                    continue;
                }
                Tab::Editor {
                    path: doc.path.clone(),
                    name: doc.display_name(),
                    language: doc.language,
                    cursors: doc.cursors.clone(),
                    scroll: doc.scroll,
                    backup: (keep_edits && doc.is_dirty()).then(|| Backup {
                        baseline: doc
                            .path
                            .as_ref()
                            .and_then(|p| state.file_snapshots.get(p))
                            .copied(),
                        text: Captured(doc.buffer.clone()),
                        encoding: doc.encoding,
                        ending: doc.line_ending(),
                    }),
                }
            }
        };
        tabs.push((tab.id, saved));
    }
    Session {
        workspace: state.workspace_id().cloned(),
        active: state.active_tab,
        secondary: state.secondary_tab.filter(|_| state.split_editor),
        right_pane_active: state.split_editor && state.right_pane_active,
        split_layout: state.split_editor.then_some(state.split_layout),
        activity_bar: state.activity_bar,
        pinned: tabs.iter().map(|(id, _)| *id).filter(|id| state.tab_pinned(*id)).collect(),
        tabs,
    }
}

/// Reopen persisted tabs, preserving focus on a file explicitly opened at startup.
/// Returns the number of tabs restored.
pub fn restore(state: &mut VsrAppState) -> Result<usize> {
    let path = session_path(state);
    let Some(bytes) = storage::read(&path)? else { return Ok(0) };
    let session: Session = match serde_json::from_slice(&bytes) {
        Ok(session) => session,
        Err(error) => {
            // Preserve a damaged backup before a subsequent checkpoint replaces it.
            storage::preserve(&path, &bytes, ".invalid")?;
            return Err(error.into());
        }
    };
    ensure!(session.workspace.as_ref() == state.workspace_id(), "Session workspace mismatch");
    // Apply workspace preferences even when the tabs are already live.
    state.activity_bar = session.activity_bar;
    state.active_view = state.activity_bar.visible_view(state.active_view);
    // Another window may have changed only its Activity Bar pins. Still
    // recover any different draft under the same title or ID independently.
    let digest = editor_digest(&bytes);
    if state.recovery_history.seen(&path, &digest) {
        state.recovery_history.remember(&path, digest, session.activity_bar);
        return Ok(0);
    }
    let explicit = state.active_doc().and(state.active_tab);
    let mut active = None;
    let mut secondary = None;
    let mut restored = 0;
    for (old_id, tab) in session.tabs {
        match tab {
            Tab::Welcome => state.open_welcome_tab(),
            Tab::Settings => state.open_settings_tab(),
            Tab::Editor { path, name, language, cursors, scroll, backup } => {
                let opened = path.as_ref().filter(|p| p.is_file()).and_then(|p| state.open_file(p));
                if path.is_some() && backup.is_none() && opened.is_none() {
                    continue;
                }
                // Compare against the snapshot captured by open_file, never a
                // new baseline taken at quit after another program may have saved.
                let conflict = path.as_ref().is_some_and(|p| {
                    backup.as_ref().is_some_and(|b| {
                        opened.is_none()
                            || state.active_doc().is_some_and(|d| d.is_dirty())
                            || b.baseline.is_none()
                            || b.baseline.as_ref() != state.file_snapshots.get(p)
                    })
                });
                if opened.is_none() || conflict {
                    state.new_untitled_tab();
                    if let Some(number) =
                        name.strip_prefix("Untitled-").and_then(|n| n.parse::<usize>().ok())
                    {
                        state.next_untitled_num =
                            state.next_untitled_num.max(number.saturating_add(1));
                    }
                }
                if conflict {
                    state.toast(
                        NotificationLevel::Warning,
                        format!("Recovered {name} separately because its disk version could not be verified."),
                    );
                }
                let Some(doc) = state.active_doc_mut() else { continue };
                if doc.path.is_none() {
                    doc.untitled_name =
                        if conflict { format!("Recovered — {name}") } else { name };
                }
                doc.language = language;
                doc.scroll = scroll;
                if let Some(b) = backup {
                    let saved_points = std::mem::take(&mut doc.breakpoints);
                    let version = doc.version;
                    let group = EditGroup::LineEnding { from: doc.line_ending(), to: b.ending };
                    doc.apply_ops(vec![EditOp::new(0, doc.buffer.text(), b.text)], cursors, group);
                    let disk = if version != doc.version {
                        Some(saved_points)
                    } else {
                        doc.breakpoints = saved_points;
                        None
                    };
                    doc.buffer.set_line_ending(b.ending);
                    doc.encoding = b.encoding;
                    doc.take_journal();
                    if let Some(path) = doc.path.clone() {
                        let version = doc.version as i32;
                        let text = doc.buffer.text();
                        state.lsp_host.did_change(&path, language, version, text);
                        if let Some(points) = disk {
                            state.recover_breakpoints(points);
                        }
                    }
                } else {
                    doc.cursors = cursors;
                    normalize_cursors(&mut doc.cursors, &doc.buffer);
                }
            }
        }
        restored += 1;
        // IDs belong to a window. An explicit startup tab, a skipped file or a
        // recovered draft may all have shifted the newly allocated IDs.
        if session.pinned.contains(&old_id) {
            if let Some(id) = state.active_tab {
                state.set_tab_pinned(id, true);
            }
        }
        if session.active == Some(old_id) {
            active = state.active_tab;
        }
        if session.secondary == Some(old_id) {
            secondary = state.active_tab;
        }
    }
    // Restore the two physical positions before following a startup file.
    // A shared ID represents a mirror. A missing tab must not create one.
    state.active_tab = active.or(state.active_tab);
    state.secondary_tab = secondary.filter(|_| active.is_some());
    state.split_editor = state.secondary_tab.is_some();
    state.group_maximized = false;
    state.right_pane_active = state.split_editor && session.right_pane_active;
    state.split_layout = session.split_layout.filter(|_| state.split_editor).unwrap_or_default();
    if let Some(id) = explicit {
        state.select_tab(id);
    }
    state.editor_focused = state.active_doc().is_some();
    // Opening a batch of restored tabs is not user navigation.
    state.navigation = Default::default();
    state.recovery_history.remember(&path, digest, session.activity_bar);
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(dir: &Path) -> Result<VsrAppState> {
        let paths = vsr_core::AppPaths::from_root_dirs(
            dir.join("config"),
            dir.join("data"),
            dir.join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        state.workspace_root = Some(dir.to_owned());
        Ok(state)
    }

    #[test]
    fn returning_to_a_workspace_keeps_live_drafts_and_does_not_replay_old_tabs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let other = base.join("second");
        fs::create_dir(&other)?;
        let file = base.join("notes.txt");
        fs::write(&file, "disk")?;
        let mut state = window(&base)?;
        begin(&mut state);
        let first = state.open_file(&file).unwrap();
        state.active_doc_mut().unwrap().insert_text("draft ");
        let second = state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("first");
        state.set_tab_pinned(second, true);
        state.secondary_tab = Some(first);
        state.split_editor = true;
        save(&state)?;

        state.open_folder(&other);
        begin(&mut state);
        state.active_doc_mut().unwrap().insert_text(" edit");
        state.set_tab_pinned(second, false);
        let before = state.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
        state.open_folder(&base);
        begin(&mut state);
        assert!(state.hot_exit_enabled);
        assert_eq!(state.tabs.iter().map(|t| t.id).collect::<Vec<_>>(), before);
        assert_eq!(state.active_tab, Some(second));
        assert!(!state.tab_pinned(second));
        assert_eq!(state.active_doc().unwrap().buffer.text(), "first edit");
        assert!(state.active_doc_mut().unwrap().undo());
        assert_eq!(state.active_doc().unwrap().buffer.text(), "first");
        assert_eq!(fs::read_to_string(file)?, "disk");
        Ok(())
    }

    #[test]
    fn activity_bar_changes_in_another_window_do_not_replay_the_same_draft() -> Result<()> {
        use crate::state::ActivityView::Search;
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let other = base.join("second");
        fs::create_dir(&other)?;
        let mut first = window(&base)?;
        begin(&mut first);
        let draft = first.new_untitled_tab();
        first.active_doc_mut().unwrap().insert_text("draft");
        first.set_tab_pinned(draft, true);
        save(&first)?;
        let path = session_path(&first);
        assert!(first.try_open_folder(&other));
        begin(&mut first);
        first.active_doc_mut().unwrap().insert_text(" local edit");

        let mut second = window(&base)?;
        begin(&mut second);
        assert_eq!(second.active_doc().unwrap().buffer.text(), "draft");
        second.activity_bar.toggle(Search);
        save(&second)?;
        let checkpoint = fs::read(&path)?;
        second.session_lock = None;

        assert!(first.try_open_folder(&base));
        begin(&mut first);
        assert_eq!(first.activity_bar, second.activity_bar);
        assert_eq!(first.tabs.len(), 1);
        assert_eq!(first.active_tab, Some(draft));
        assert!(first.tab_pinned(draft));
        assert_eq!(first.active_doc().unwrap().buffer.text(), "draft local edit");
        // Merely applying the other window's layout must not trigger a write.
        assert!(first.try_open_folder(&other));
        assert_eq!(fs::read(path)?, checkpoint);
        Ok(())
    }

    #[test]
    fn revisiting_recovery_does_not_suppress_new_drafts_from_another_window() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let mut first = window(&base)?;
        let mut second = window(&base)?;
        begin(&mut first);
        first.new_untitled_tab();
        first.active_doc_mut().unwrap().insert_text("ours");
        save(&first)?;
        first.session_lock = None;
        begin(&mut second);
        assert_eq!(second.active_doc().unwrap().buffer.text(), "ours");
        second.activity_bar.toggle(crate::state::ActivityView::Search);
        second.active_doc_mut().unwrap().insert_text(" changed elsewhere");
        save(&second)?;
        second.session_lock = None;
        begin(&mut first);
        assert_eq!(first.activity_bar, second.activity_bar);
        assert_eq!(first.active_doc().unwrap().buffer.text(), "ours");
        let editors = first
            .tabs
            .iter()
            .filter_map(|tab| match &tab.content {
                TabContent::Editor(doc) => Some(doc.buffer.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(editors, ["ours", "ours changed elsewhere"]);
        let count = first.tabs.len();
        // Even a rapid switch before the first periodic write must not
        // replay the already recovered external draft a second time.
        begin(&mut first);
        assert_eq!(first.tabs.len(), count);
        Ok(())
    }

    #[test]
    fn restores_order_selection_split_and_unsaved_text_without_writing_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("notes.txt");
        fs::write(&path, "disk")?;
        let mut state = window(dir.path())?;
        let file = state.open_file(&path).expect("opened file");
        let before = fingerprint(&state);
        state.active_doc_mut().unwrap().insert_text("draft ");
        assert_ne!(before, fingerprint(&state));
        state.new_untitled_tab();
        let doc = state.active_doc_mut().unwrap();
        doc.insert_text("Ω😀 text");
        doc.cursors = vec![Cursor::selection(2, 0), Cursor::collapsed(5)];
        doc.encoding = EncodingInfo::Utf8Bom;
        state.secondary_tab = Some(file);
        state.split_editor = true;
        state.session_lock = Some(acquire(&state)?);
        save(&state)?;
        let mut other = window(dir.path())?;
        other.workspace_root = None;
        assert_eq!(restore(&mut other)?, 0);
        other.workspace_root = state.workspace_root.clone();
        assert_eq!(restore(&mut other)?, 2);
        let doc = other.active_doc().unwrap();
        assert_eq!(doc.buffer.text(), "Ω😀 text");
        assert_eq!(doc.encoding, EncodingInfo::Utf8Bom);
        assert_eq!(doc.cursors, state.active_doc().unwrap().cursors);
        assert!(doc.is_dirty());
        assert!(other.split_editor);
        assert_eq!(other.secondary_tab, Some(other.tabs[0].id));
        other.active_tab = other.secondary_tab;
        let doc = other.active_doc_mut().unwrap();
        assert!(doc.is_dirty());
        assert_eq!(doc.buffer.text(), "draft disk");
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), "disk");
        assert_eq!(fs::read_to_string(path)?, "disk");
        Ok(())
    }

    #[test]
    fn pinned_editors_remap_ids_when_restoring_an_explicit_startup_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, "one")?;
        fs::write(&b, "two")?;
        let mut state = window(dir.path())?;
        let pin = state.open_file(&a).unwrap();
        let before = fingerprint(&state);
        state.set_tab_pinned(pin, true);
        assert_ne!(before, fingerprint(&state));
        state.active_doc_mut().unwrap().insert_text("draft ");
        state.toggle_split();
        state.open_file(&b).unwrap();
        state.session_lock = Some(acquire(&state)?);
        save(&state)?;

        let mut restored = window(dir.path())?;
        let explicit = restored.open_file(&b).unwrap();
        assert_eq!(restore(&mut restored)?, 2);
        let fresh = restored.tabs[0].id;
        assert_ne!(fresh, pin);
        assert!(restored.tab_pinned(fresh));
        assert!(!restored.tab_pinned(explicit));
        assert_eq!(restored.split_tabs(), Some([explicit, fresh]));
        assert_eq!(restored.active_tab, Some(explicit));
        restored.close_unpinned_tabs();
        assert_eq!(restored.tabs.len(), 1);
        assert_eq!(restored.active_doc().unwrap().buffer.text(), "draft one");
        assert!(restored.has_dirty_tabs());
        assert_eq!(fs::read_to_string(a)?, "one");
        Ok(())
    }

    #[test]
    fn activity_bar_switch_before_checkpoint_keeps_only_the_outgoing_layout() -> Result<()> {
        use crate::state::ActivityView::{Explorer, Search, Testing};
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let other = base.join("second");
        fs::create_dir(&other)?;
        let mut state = window(&base)?;
        begin(&mut state);
        let draft = state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("draft");
        state.set_tab_pinned(draft, true);
        state.activity_bar.move_to(Testing, Explorer);
        state.activity_bar.toggle(Search);
        let first = state.activity_bar;
        let first_path = session_path(&state);
        // No explicit Save or periodic checkpoint between the drag and Open.
        assert!(state.try_open_folder(&other));
        let second_path = session_path(&state);
        assert!(first_path.is_file() && !second_path.exists());
        begin(&mut state);
        assert!(state.activity_bar.is_default());
        state.activity_bar.toggle(Testing);
        start_checkpoint(&state, &egui::Context::default(), fingerprint(&state))?;
        state.activity_bar = activity_bar::Layout::default();
        assert!(state.try_open_folder(&base));
        let second: Session = serde_json::from_slice(&fs::read(&second_path)?)?;
        assert_eq!(second.workspace.as_ref(), Some(&other));
        assert!(second.activity_bar.is_default());
        begin(&mut state);
        assert_eq!(state.activity_bar, first);
        assert_eq!(state.tabs.len(), 1);
        assert!(state.tab_pinned(draft));
        assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
        Ok(())
    }

    #[test]
    fn activity_bar_switch_never_writes_without_current_ownership_and_hot_exit() -> Result<()> {
        use crate::state::ActivityView::{Debug, Search};
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let other = base.join("second");
        fs::create_dir(&other)?;
        let mut state = window(&base)?;
        begin(&mut state);
        state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("old draft");
        save(&state)?;
        let first_path = session_path(&state);
        let before = fs::read(&first_path)?;
        state.activity_bar.toggle(Search);
        // The preference can change in the same frame as the switch.
        state.settings.extra.insert("files.hotExit".into(), serde_json::json!("off"));
        assert!(state.try_open_folder(&other));
        let second_path = session_path(&state);
        state.settings.extra.remove("files.hotExit");
        // A second switch before begin() still holds the first folder's lock.
        state.activity_bar.toggle(Debug);
        state.active_doc_mut().unwrap().insert_text("new ");
        assert!(state.try_open_folder(&base));
        assert_eq!(fs::read(&first_path)?, before);
        assert!(!second_path.exists());
        Ok(())
    }

    #[test]
    fn activity_bar_reloads_workspace_pins_even_for_seen_sessions_and_protects_drafts() -> Result<()>
    {
        use crate::state::ActivityView::{Explorer, Extensions, Search};
        let dir = tempfile::tempdir()?;
        let mut state = window(dir.path())?;
        begin(&mut state);
        state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("draft");
        let initial = fingerprint(&state);
        state.activity_bar.move_to(Extensions, Explorer);
        let moved = fingerprint(&state);
        assert_ne!(initial, moved);
        state.activity_bar.toggle(Explorer);
        assert_ne!(moved, fingerprint(&state));
        let pins = state.activity_bar;
        save(&state)?;
        let path = session_path(&state);

        state.workspace_root = Some(dir.path().join("other"));
        begin(&mut state);
        assert!(state.activity_bar.is_default());
        state.activity_bar.toggle(Search);
        state.workspace_root = Some(dir.path().to_owned());
        begin(&mut state);
        assert_eq!(state.activity_bar, pins);
        assert_eq!(state.active_view, Extensions);
        assert_eq!(state.tabs.len(), 1);
        drop(state);

        let mut restored = window(dir.path())?;
        assert_eq!(restore(&mut restored)?, 1);
        assert_eq!(restored.activity_bar, pins);
        assert_eq!(restored.active_doc().unwrap().buffer.text(), "draft");
        let bytes = fs::read(&path)?;
        let mut private = window(dir.path())?;
        private.settings.extra.insert("files.hotExit".into(), serde_json::json!("off"));
        begin(&mut private);
        assert!(private.activity_bar.is_default() && !private.hot_exit_enabled);
        private.activity_bar.toggle(Search);
        assert!(save(&private).is_err());
        assert_eq!(fs::read(&path)?, bytes);

        let mut json: serde_json::Value = serde_json::from_slice(&bytes)?;
        let mut hidden = json["activity_bar"].clone();
        for pair in hidden.as_array_mut().unwrap() {
            pair[1] = false.into();
        }
        let mut duplicate = json["activity_bar"].clone();
        duplicate[0] = duplicate[1].clone();
        let mut foreign = json["activity_bar"].clone();
        foreign[0][0] = "ExtensionViews".into();
        json.as_object_mut().unwrap().remove("activity_bar");
        for invalid in [None, Some(hidden), Some(duplicate), Some(foreign), Some(false.into())] {
            if let Some(value) = invalid {
                json["activity_bar"] = value;
            }
            fs::write(&path, serde_json::to_vec(&json)?)?;
            let mut other = window(dir.path())?;
            assert_eq!(restore(&mut other)?, 1);
            assert!(other.activity_bar.is_default());
            assert_eq!(other.active_doc().unwrap().buffer.text(), "draft");
        }
        Ok(())
    }

    #[test]
    fn split_layout_restores_size_and_ignores_invalid_metadata_without_losing_the_draft(
    ) -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut state = window(dir.path())?;
        state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("unsaved");
        state.toggle_split();
        let horizontal = fingerprint(&state);
        state.split_towards(true);
        let stacked = fingerprint(&state);
        assert_ne!(horizontal, stacked);
        state.split_layout.first = 318;
        assert_ne!(stacked, fingerprint(&state));
        state.focus_other_pane();
        let resized = fingerprint(&state);
        state.group_maximized = true;
        assert_eq!(resized, fingerprint(&state));
        let path = session_path(&state);
        state.session_lock = Some(acquire(&state)?);
        save(&state)?;

        let mut restored = window(dir.path())?;
        assert_eq!(restore(&mut restored)?, 1);
        assert_eq!(restored.split_layout, state.split_layout);
        assert!(!restored.group_maximized);
        assert!(restored.right_pane_active);
        let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        for invalid in [
            serde_json::json!({"first":999, "stacked":true}),
            serde_json::json!({"first":-20, "stacked":true}),
            serde_json::json!({"first":500, "stacked":"yes"}),
            serde_json::json!(null),
        ] {
            json["split_layout"] = invalid;
            fs::write(&path, serde_json::to_vec(&json)?)?;
            let mut other = window(dir.path())?;
            assert_eq!(restore(&mut other)?, 1);
            assert_eq!(other.split_layout, Layout::default());
            assert!(other.split_editor && other.right_pane_active);
            assert_eq!(other.active_doc().unwrap().buffer.text(), "unsaved");
        }
        Ok(())
    }

    #[test]
    fn restores_split_side_and_reads_legacy_checkpoints_with_explicit_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let left = dir.path().join("left.txt");
        let right = dir.path().join("right.txt");
        fs::write(&left, "left")?;
        fs::write(&right, "right")?;
        let mut state = window(dir.path())?;
        state.open_file(&right).unwrap();
        state.toggle_split();
        state.open_file(&left).unwrap();
        state.focus_other_pane();
        let path = session_path(&state);
        state.session_lock = Some(acquire(&state)?);
        save(&state)?;
        let mut reopened = window(dir.path())?;
        assert_eq!(restore(&mut reopened)?, 2);
        assert!(reopened.right_pane_active);
        assert_eq!(reopened.active_doc().unwrap().buffer.text(), "right");
        assert_eq!(reopened.split_tabs(), Some([reopened.tabs[1].id, reopened.tabs[0].id]));

        let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        legacy.as_object_mut().unwrap().remove("right_pane_active");
        legacy.as_object_mut().unwrap().remove("split_layout");
        fs::write(&path, serde_json::to_vec(&legacy)?)?;
        let mut old = window(dir.path())?;
        assert_eq!(restore(&mut old)?, 2);
        assert!(!old.right_pane_active);
        assert_eq!(old.split_layout, Layout::default());
        assert_eq!(old.split_tabs(), Some([old.tabs[0].id, old.tabs[1].id]));
        let mut explicit = window(dir.path())?;
        let chosen = explicit.open_file(&left).unwrap();
        restore(&mut explicit)?;
        assert_eq!(explicit.active_tab, Some(chosen));
        assert!(explicit.right_pane_active);
        assert_eq!(explicit.split_tabs(), Some([explicit.tabs[1].id, chosen]));
        assert_eq!(explicit.tabs.len(), 2);

        fs::remove_file(&right)?;
        let mut missing = window(dir.path())?;
        assert_eq!(restore(&mut missing)?, 1);
        assert!(!missing.split_editor && !missing.right_pane_active);
        assert_eq!(missing.active_doc().unwrap().buffer.text(), "left");
        Ok(())
    }

    #[test]
    fn mirrored_draft_checkpoints_focus_without_duplicating_documents() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut state = window(dir.path())?;
        state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("one draft");
        state.toggle_split();
        let before = fingerprint(&state);
        state.focus_other_pane();
        assert_ne!(before, fingerprint(&state));
        state.session_lock = Some(acquire(&state)?);
        save(&state)?;
        let mut reopened = window(dir.path())?;
        assert_eq!(restore(&mut reopened)?, 1);
        assert!(reopened.right_pane_active);
        let id = reopened.active_tab.unwrap();
        assert_eq!(reopened.split_tabs(), Some([id, id]));
        assert_eq!(reopened.active_doc().unwrap().buffer.text(), "one draft");
        reopened.request_close_tab(id);
        assert!(!reopened.split_editor && !reopened.right_pane_active);
        assert!(reopened.has_dirty_tabs());
        Ok(())
    }

    #[test]
    fn changed_and_deleted_files_recover_detached_and_discard_clears_backups() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("notes.txt");
        fs::write(&path, "disk")?;
        let mut state = window(dir.path())?;
        state.open_file(&path).expect("opened file");
        state.active_doc_mut().unwrap().insert_text("draft ");
        fs::write(&path, "edit")?;
        state.session_lock = Some(acquire(&state)?);
        save(&state)?;
        state.session_lock = None;
        let mut reopened = window(dir.path())?;
        restore(&mut reopened)?;
        let recovered = reopened.active_doc().unwrap();
        assert!(recovered.path.is_none() && recovered.is_dirty());
        assert_eq!(recovered.buffer.text(), "draft disk");
        assert_eq!(fs::read_to_string(&path)?, "edit");
        fs::remove_file(&path)?;
        let mut missing = window(dir.path())?;
        restore(&mut missing)?;
        assert_eq!(missing.active_doc().unwrap().buffer.text(), "draft disk");
        assert!(!path.exists());
        reopened.session_lock = Some(acquire(&reopened)?);
        discard(&reopened)?;
        assert!(!fs::read_to_string(session_path(&reopened))?.contains("draft"));
        Ok(())
    }

    #[test]
    fn oversized_checkpoint_is_never_loaded_or_replaced() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut state = window(dir.path())?;
        begin(&mut state);
        save(&state)?;
        let path = session_path(&state);
        fs::OpenOptions::new().write(true).open(&path)?.set_len(storage::MAX_SESSION_BYTES + 1)?;
        assert!(restore(&mut state).is_err());
        assert!(protect_other_drafts(&mut state, None).is_err());
        assert!(save(&state).is_err());
        assert_eq!(path.metadata()?.len(), storage::MAX_SESSION_BYTES + 1);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn reject_redirected_or_shared_recovery_files_and_directories() -> Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir()?;
        let mut state = window(dir.path())?;
        begin(&mut state);
        save(&state)?;
        let path = session_path(&state);
        let sessions = path.parent().unwrap();
        let copy = dir.path().join("extra");
        fs::hard_link(&path, &copy)?;
        assert!(restore(&mut state).is_err());
        fs::remove_file(&copy)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert!(restore(&mut state).is_err());
        fs::rename(&path, &copy)?;
        symlink(&copy, &path)?;
        assert!(protect_other_drafts(&mut state, None).is_err());
        assert!(save(&state).is_err());
        state.session_lock = None;
        fs::set_permissions(sessions, fs::Permissions::from_mode(0o755))?;
        assert!(acquire(&state).is_err());
        fs::rename(sessions, dir.path().join("moved"))?;
        symlink(dir.path(), sessions)?;
        assert!(acquire(&state).is_err());
        assert!(restore(&mut state).is_err());
        Ok(())
    }

    #[test]
    fn preserves_damaged_checkpoint_before_the_next_save() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut state = window(dir.path())?;
        state.session_lock = Some(acquire(&state)?);
        save(&state)?;
        let path = session_path(&state);
        fs::write(&path, "truncated")?;
        assert!(restore(&mut state).is_err());
        assert!(state.tabs.is_empty());
        save(&state)?;
        let mut entries = fs::read_dir(path.parent().unwrap())?;
        assert!(entries.any(|entry| {
            let path = entry.unwrap().path();
            path.extension().is_some_and(|ext| ext == "invalid")
                && fs::read_to_string(path).unwrap() == "truncated"
        }));
        Ok(())
    }

    #[test]
    fn clean_files_reread_disk_and_clamp_cursors() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("notes.txt");
        fs::write(&path, "original")?;
        let mut state = window(dir.path())?;
        state.open_file(&path).expect("opened file");
        state.active_doc_mut().unwrap().cursors = vec![Cursor::collapsed(8)];
        state.session_lock = Some(acquire(&state)?);
        save(&state)?;
        assert!(!fs::read_to_string(session_path(&state))?.contains("original"));
        fs::write(&path, "π")?;
        let mut reopened = window(dir.path())?;
        restore(&mut reopened)?;
        let doc = reopened.active_doc().unwrap();
        assert_eq!(doc.buffer.text(), "π");
        assert_eq!(doc.primary_cursor(), Cursor::collapsed(1));
        assert!(!doc.is_dirty());
        Ok(())
    }

    #[test]
    fn second_window_cannot_replace_or_discard_recovery() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut first = window(dir.path())?;
        let mut second = window(dir.path())?;
        begin(&mut first);
        first.new_untitled_tab();
        first.active_doc_mut().unwrap().insert_text("first draft");
        save(&first)?;
        begin(&mut second);
        assert!(!second.hot_exit_enabled);
        assert!(second.tabs.is_empty());
        assert!(save(&second).is_err());
        assert!(discard(&second).is_err());
        drop(first);
        begin(&mut second);
        assert!(second.hot_exit_enabled);
        assert_eq!(second.active_doc().unwrap().buffer.text(), "first draft");
        Ok(())
    }

    #[test]
    fn enabling_hot_exit_respects_another_owner_and_preserves_its_drafts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut owner = window(dir.path())?;
        begin(&mut owner);
        owner.new_untitled_tab();
        owner.active_doc_mut().unwrap().insert_text("previous owner");
        save(&owner)?;
        let path = session_path(&owner);
        let original = fs::read(&path)?;

        let mut live = window(dir.path())?;
        live.settings.extra.insert("files.hotExit".into(), "off".into());
        begin(&mut live);
        let mut preference = Preference::new(&live);
        live.new_untitled_tab();
        live.active_doc_mut().unwrap().insert_text("current window");
        live.settings.extra.remove("files.hotExit");
        assert!(preference.sync(&mut live));
        assert!(!live.hot_exit_enabled && live.session_lock.is_none());
        assert!(save(&live).is_err());
        assert_eq!(fs::read(&path)?, original);
        drop(owner);
        assert!(!preference.sync(&mut live), "a lock failure must not retry on each frame");
        assert!(!live.hot_exit_enabled);

        live.settings.extra.insert("files.hotExit".into(), "off".into());
        assert!(preference.sync(&mut live));
        live.settings.extra.remove("files.hotExit");
        assert!(preference.sync(&mut live));
        assert!(live.hot_exit_enabled);
        assert_eq!(live.tabs.len(), 1);
        assert_eq!(live.active_doc().unwrap().buffer.text(), "current window");
        save(&live)?;
        assert!(fs::read_to_string(&path)?.contains("current window"));
        assert!(fs::read_dir(path.parent().unwrap())?.flatten().any(|entry| {
            let copy = entry.path();
            copy.extension().is_some_and(|ext| ext == "previous")
                && fs::read(copy).is_ok_and(|bytes| bytes == original)
        }));
        Ok(())
    }

    #[test]
    fn switching_workspace_never_writes_using_the_old_lock() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut first = window(dir.path())?;
        let mut second = window(dir.path())?;
        second.workspace_root = None;
        begin(&mut first);
        begin(&mut second);
        assert!(first.hot_exit_enabled && second.hot_exit_enabled);
        first.workspace_root = None;
        assert!(save(&first).is_err());
        begin(&mut first);
        assert!(!first.hot_exit_enabled);
        second.workspace_root = Some(dir.path().to_owned());
        begin(&mut second);
        assert!(second.hot_exit_enabled);
        save(&second)?;
        Ok(())
    }
}
