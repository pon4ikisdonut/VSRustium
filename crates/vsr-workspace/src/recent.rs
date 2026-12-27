use crate::error::{Result, WorkspaceError};
use crate::lock::atomic_write;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use vsr_core::AppPaths;

/// Default maximum number of unpinned recent workspace entries kept on disk.
pub const DEFAULT_MAX_RECENT_WORKSPACES: usize = 30;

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

impl RecentWorkspaces {
    /// Load recent workspaces from `path`. Returns an empty list if the file does not exist yet.
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = match fs::read(path) {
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
