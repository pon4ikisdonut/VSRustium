//! Per-workspace hot exit. Clean files always come from disk. Only unsaved
//! documents need a text backup, kept in the user's private data directory.
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use vsr_core::{LanguageId, LineEnding, NotificationLevel};
use vsr_editor::{normalize_cursors, Cursor, EditGroup, EditOp, EncodingInfo, ScrollState};
use vsr_workspace::{atomic_write, FileLockGuard, FileSnapshot, WorkspaceError};

use crate::state::{TabContent, VsrAppState};

#[derive(Serialize, Deserialize)]
struct Session {
    workspace: Option<PathBuf>,
    active: Option<u64>,
    secondary: Option<u64>,
    tabs: Vec<(u64, Tab)>,
}

#[derive(Serialize, Deserialize)]
enum Tab {
    Welcome,
    Settings,
    Editor {
        path: Option<PathBuf>,
        name: String,
        language: LanguageId,
        cursors: Vec<Cursor>,
        scroll: ScrollState,
        backup: Option<Backup>,
    },
}

#[derive(Serialize, Deserialize)]
struct Backup {
    baseline: Option<FileSnapshot>,
    text: String,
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
fn acquire(state: &VsrAppState) -> Result<FileLockGuard> {
    let path = session_path(state);
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path.parent().expect("session directory"))?;

    match FileLockGuard::try_lock_exclusive(&path.with_extension("owner")) {
        Ok(lock) => Ok(lock),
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
            self.paused = state
                .session_lock
                .as_ref()
                .and_then(|_| FileSnapshot::capture(&session_path(state)).ok());
            state.session_lock = None;
        }
        true
    }
}

// Another window may have owned recovery while this one was disabled. Leave
// its drafts intact if they have not been restored in this window.
fn protect_other_drafts(state: &mut VsrAppState, paused: Option<FileSnapshot>) -> Result<()> {
    let path = session_path(state);
    if !path.try_exists()? {
        return Ok(());
    }
    let (bytes, snapshot) = FileSnapshot::read(&path)?;
    if Some(snapshot) == paused {
        return Ok(());
    }
    let previous: Session = serde_json::from_slice(&bytes)?;
    ensure!(previous.workspace.as_ref() == state.workspace_id(), "Session workspace mismatch");
    if previous.tabs.iter().any(|(_, tab)| matches!(tab, Tab::Editor { backup: Some(_), .. })) {
        let stamp = chrono::Utc::now().timestamp_micros();
        let copy = path.with_extension(format!("{stamp}.previous"));
        fs::hard_link(&path, &copy)?;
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
    connect(state, |state| restore(state).map(|_| ()));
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
    for tab in &state.tabs {
        tab.id.hash(&mut hash);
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

fn persist(state: &VsrAppState, keep_edits: bool) -> Result<()> {
    // The quit command may fire in the same frame as a folder switch, before
    // the desktop update loop has had a chance to acquire the new workspace.
    let path = session_path(state);
    ensure!(
        state
            .session_lock
            .as_ref()
            .is_some_and(|lock| lock.lock_path() == path.with_extension("owner")),
        "No recovery lock for this workspace"
    );
    let mut tabs = Vec::new();
    for tab in &state.tabs {
        let saved = match &tab.content {
            TabContent::Welcome => Tab::Welcome,
            TabContent::Settings => Tab::Settings,
            TabContent::Diff { .. } => continue,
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
                        text: doc.buffer.text(),
                        encoding: doc.encoding,
                        ending: doc.line_ending(),
                    }),
                }
            }
        };
        tabs.push((tab.id, saved));
    }
    let bytes = serde_json::to_vec(&Session {
        workspace: state.workspace_id().cloned(),
        active: state.active_tab,
        secondary: state.secondary_tab.filter(|_| state.split_editor),
        tabs,
    })?;
    atomic_write(&path, &bytes)?;
    Ok(())
}

/// Reopen persisted tabs, preserving focus on a file explicitly opened at startup.
/// Returns the number of tabs restored.
pub fn restore(state: &mut VsrAppState) -> Result<usize> {
    let path = session_path(state);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.into()),
    };
    let session: Session = match serde_json::from_slice(&bytes) {
        Ok(session) => session,
        Err(error) => {
            // Preserve a damaged backup before a subsequent checkpoint replaces it.
            let stamp = chrono::Utc::now().timestamp_micros();
            fs::hard_link(&path, path.with_extension(format!("{stamp}.invalid")))?;
            return Err(error.into());
        }
    };
    ensure!(session.workspace.as_ref() == state.workspace_id(), "Session workspace mismatch");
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
                    let group = EditGroup::LineEnding { from: doc.line_ending(), to: b.ending };
                    doc.apply_ops(vec![EditOp::new(0, doc.buffer.text(), b.text)], cursors, group);
                    doc.buffer.set_line_ending(b.ending);
                    doc.encoding = b.encoding;
                    doc.take_journal();
                    if let Some(path) = doc.path.clone() {
                        let version = doc.version as i32;
                        let text = doc.buffer.text();
                        state.lsp_host.did_change(&path, language, version, text);
                    }
                } else {
                    doc.cursors = cursors;
                    normalize_cursors(&mut doc.cursors, &doc.buffer);
                }
            }
        }
        restored += 1;
        if session.active == Some(old_id) {
            active = state.active_tab;
        }
        if session.secondary == Some(old_id) {
            secondary = state.active_tab;
        }
    }
    state.active_tab = explicit.or(active).or(state.active_tab);
    state.secondary_tab = secondary.filter(|id| Some(*id) != state.active_tab);
    state.split_editor = state.secondary_tab.is_some();
    state.editor_focused = state.active_doc().is_some();
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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
