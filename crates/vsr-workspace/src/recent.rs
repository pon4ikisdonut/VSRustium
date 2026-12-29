use crate::error::{Result, WorkspaceError};
use crate::lock::{atomic_write, EditorWrite};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use vsr_core::AppPaths;

/// Default maximum number of unpinned recent workspace entries kept on disk.
pub const DEFAULT_MAX_RECENT_WORKSPACES: usize = 30;
const MAX_HISTORY_BYTES: u64 = 4 * 1024 * 1024;

/// A single recent or bookmarked (pinned) workspace folder entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub name: String,
    pub last_opened_unix: i64,
    #[serde(default)]
    pub pinned: bool,
}

/// Persisted list of recent folders and pinned workspace bookmarks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentWorkspaces {
    #[serde(default)]
    entries: Vec<RecentEntry>,
}

/// A menu action holds the entry as displayed, never its position in the list.
#[derive(Debug)]
pub enum RecentChange {
    Opened(PathBuf),
    TogglePin(RecentEntry),
    Forget(RecentEntry),
}

impl RecentWorkspaces {
    /// Load recent workspaces from `path`. Returns an empty list if the file does not exist yet.
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = match crate::snapshot::read_regular(path, MAX_HISTORY_BYTES) {
            Ok(b) => b,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(WorkspaceError::IoPath { path: path.to_path_buf(), source });
            }
        };
        let mut parsed: Self = serde_json::from_slice(&bytes)?;
        parsed.sort_entries();
        Ok(parsed)
    }

    /// Load recent workspaces from `path`, falling back to an empty list if missing or corrupt.
    pub fn load_or_default(path: &Path) -> Self {
        match Self::load(path) {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!("failed to load recent workspaces from {}: {err}", path.display());
                Self::default()
            }
        }
    }

    /// Load from the standard `AppPaths::recent_workspaces_path()`.
    pub fn load_from_app_paths(paths: &AppPaths) -> Result<Self> {
        Self::load(&paths.recent_workspaces_path())
    }

    /// Atomically persist recent workspaces as pretty-printed JSON to `path`.
    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_vec_pretty(self)?;
        atomic_write(path, &json)
    }

    /// Atomically persist to `AppPaths::recent_workspaces_path()`.
    pub fn save_to_app_paths(&self, paths: &AppPaths) -> Result<()> {
        self.save(&paths.recent_workspaces_path())
    }

    /// Apply to the latest history, keeping concurrent changes from other windows.
    /// A stale menu selection only refreshes this window and returns false. Never
    /// use load_or_default for a write, as that could replace unreadable history.
    pub fn apply(&mut self, paths: &AppPaths, change: RecentChange) -> Result<bool> {
        let path = paths.recent_workspaces_path();
        let write = EditorWrite::try_begin(&path)?;
        let mut current = Self::load(&path)?;
        match change {
            RecentChange::Opened(path) => current.record_open(path, DEFAULT_MAX_RECENT_WORKSPACES),
            RecentChange::TogglePin(ref shown) | RecentChange::Forget(ref shown) => {
                let mut matches = current.entries.iter().filter(|entry| entry.path == shown.path);
                if matches.next() != Some(shown) || matches.next().is_some() {
                    *self = current;
                    return Ok(false);
                }
                if matches!(change, RecentChange::TogglePin(_)) {
                    current.toggle_pin(&shown.path);
                } else {
                    current.remove(&shown.path);
                }
            }
        }
        let json = serde_json::to_vec_pretty(&current)?;
        if json.len() as u64 > MAX_HISTORY_BYTES {
            return Err(io::Error::other("Recent workspaces file exceeds 4 MiB").into());
        }
        write.commit(&json)?;
        *self = current;
        Ok(true)
    }

    /// Return entries ordered with pinned bookmarks first, then most recently opened.
    pub fn entries(&self) -> &[RecentEntry] {
        &self.entries
    }

    /// Record that `folder_path` was opened right now, promoting it to the top of recent folders.
    pub fn record_open(&mut self, folder_path: impl Into<PathBuf>, max_unpinned: usize) {
        let path = folder_path.into();
        let now = Utc::now().timestamp();
        self.record_open_at(path, now, max_unpinned);
    }

    /// Record an open event with an explicit Unix timestamp (useful for deterministic tests).
    pub fn record_open_at(&mut self, path: PathBuf, timestamp_unix: i64, max_unpinned: usize) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());

        if let Some(existing) = self.entries.iter_mut().find(|e| e.path == path) {
            existing.last_opened_unix = timestamp_unix;
            existing.name = name;
        } else {
            self.entries.push(RecentEntry {
                path,
                name,
                last_opened_unix: timestamp_unix,
                pinned: false,
            });
        }

        self.sort_entries();
        self.prune_unpinned(max_unpinned);
    }

    /// Remove an entry by path. Returns `true` if an entry was removed.
    pub fn remove(&mut self, path: &Path) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.path != path);
        self.entries.len() != before
    }

    /// Toggle bookmark pin state for `path`. Returns the new pin state if found.
    pub fn toggle_pin(&mut self, path: &Path) -> Option<bool> {
        let entry = self.entries.iter_mut().find(|e| e.path == path)?;
        entry.pinned = !entry.pinned;
        let state = entry.pinned;
        self.sort_entries();
        Some(state)
    }

    fn sort_entries(&mut self) {
        self.entries.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.last_opened_unix.cmp(&a.last_opened_unix))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
    }

    fn prune_unpinned(&mut self, max_unpinned: usize) {
        let mut unpinned_seen = 0usize;
        self.entries.retain(|entry| {
            if entry.pinned {
                true
            } else {
                unpinned_seen += 1;
                unpinned_seen <= max_unpinned
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn profile(root: &Path) -> AppPaths {
        AppPaths::from_root_dirs(root.join("cfg"), root.join("data"), root.join("cache"))
    }

    #[test]
    fn recent_actions_merge_windows_and_never_delete_a_folder_or_workspace_file() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let paths = profile(tmp.path());
        let folder = tmp.path().join("project");
        fs::create_dir(&folder)?;
        let file = folder.join("Orbit.code-workspace");
        fs::write(&file, b"{\"folders\":[]}")?;
        let mut a = RecentWorkspaces::default();
        let mut b = a.clone();
        assert!(a.apply(&paths, RecentChange::Opened(folder.clone()))?);
        let original = a.entries()[0].clone();
        assert!(b.apply(&paths, RecentChange::Opened(file.clone()))?);
        assert!(a.apply(&paths, RecentChange::TogglePin(original.clone()))?);
        assert_eq!(a.entries().len(), 2);
        assert!(a.entries()[0].pinned);
        let after_pin = fs::read(paths.recent_workspaces_path())?;
        // The second window still shows the now-pinned row as unpinned.
        assert!(!b.apply(&paths, RecentChange::Forget(original))?);
        assert_eq!(a.entries(), b.entries());
        assert_eq!(fs::read(paths.recent_workspaces_path())?, after_pin);
        assert!(b.apply(&paths, RecentChange::Forget(b.entries()[1].clone()))?);
        assert!(a.apply(&paths, RecentChange::TogglePin(a.entries()[0].clone()))?);
        assert_eq!(a.entries().len(), 1);
        assert!(!a.entries()[0].pinned);
        assert!(a.apply(&paths, RecentChange::Forget(a.entries()[0].clone()))?);
        assert!(RecentWorkspaces::load_from_app_paths(&paths)?.entries().is_empty());
        assert!(folder.is_dir());
        assert_eq!(fs::read(file)?, b"{\"folders\":[]}");
        Ok(())
    }

    #[test]
    fn recent_actions_refuse_a_busy_or_corrupt_history_without_mutating_the_list() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let paths = profile(tmp.path());
        let path = paths.recent_workspaces_path();
        let mut recent = RecentWorkspaces::default();
        recent.apply(&paths, RecentChange::Opened(tmp.path().to_owned()))?;
        let row = recent.entries()[0].clone();
        let guard = EditorWrite::try_begin(&path)?;
        assert!(matches!(
            recent.apply(&paths, RecentChange::Forget(row.clone())),
            Err(WorkspaceError::FileLocked(_))
        ));
        drop(guard);
        fs::write(&path, "broken")?;
        assert!(recent.apply(&paths, RecentChange::TogglePin(row.clone())).is_err());
        assert!(recent.apply(&paths, RecentChange::Opened(tmp.path().join("new"))).is_err());
        assert_eq!(recent.entries(), &[row]);
        assert_eq!(fs::read(&path)?, b"broken");
        Ok(())
    }
}
