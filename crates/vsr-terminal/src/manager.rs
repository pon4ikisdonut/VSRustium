use std::path::PathBuf;

use crate::error::TerminalError;
use crate::session::{TerminalId, TerminalSession, TerminalSpawnOptions};

/// A managed terminal tab owning a live [`TerminalSession`].
pub struct TerminalTab {
    pub id: TerminalId,
    pub title: String,
    pub session: TerminalSession,
    launch_title: Option<String>,
    use_shell_name: bool,
}

impl TerminalTab {
    /// Only an automatically named shell uses its executable name. A task,
    /// profile or user title can legitimately start with "Terminal ".
    #[must_use]
    pub fn display_title(&self) -> &str {
        if self.use_shell_name {
            std::path::Path::new(self.session.shell())
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&self.title)
        } else {
            &self.title
        }
    }
}

/// Manages multiple integrated terminal tabs (create, switch, rename, close, resize).
pub struct TerminalManager {
    tabs: Vec<TerminalTab>,
    active: Option<TerminalId>,
    splits: Vec<Vec<TerminalId>>,
    next_id: u64,
}

impl Default for TerminalManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalManager {
    /// Creates an empty terminal manager.
    #[must_use]
    pub const fn new() -> Self {
        Self { tabs: Vec::new(), active: None, splits: Vec::new(), next_id: 1 }
    }

    /// Spawns a new terminal tab and marks it active.
    pub fn create(
        &mut self,
        opts: TerminalSpawnOptions,
        title: Option<String>,
    ) -> Result<TerminalId, TerminalError> {
        let id = TerminalId::new(self.next_id);
        let session = TerminalSession::spawn(opts)?;
        self.next_id += 1;

        self.tabs.push(TerminalTab {
            id,
            title: title.clone().unwrap_or_else(|| format!("Terminal {}", id.as_u64())),
            session,
            use_shell_name: title.is_none(),
            launch_title: title,
        });
        self.active = Some(id);
        Ok(id)
    }

    /// Spawns a default user shell tab and marks it active.
    pub fn create_default(
        &mut self,
        cwd: Option<PathBuf>,
        rows: u16,
        cols: u16,
    ) -> Result<TerminalId, TerminalError> {
        let mut opts = TerminalSpawnOptions::default().with_size(rows, cols);
        if let Some(dir) = cwd {
            opts = opts.with_cwd(dir);
        }
        self.create(opts, None)
    }

    /// Returns all open terminal tabs in display order.
    #[must_use]
    pub fn tabs(&self) -> &[TerminalTab] {
        &self.tabs
    }

    /// Returns the number of open terminal tabs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Returns `true` if no terminal tabs are open.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Returns the ID of the currently active tab, if any.
    #[must_use]
    pub const fn active_id(&self) -> Option<TerminalId> {
        self.active
    }

    /// Returns a reference to the currently active tab, if any.
    #[must_use]
    pub fn active(&self) -> Option<&TerminalTab> {
        let id = self.active?;
        self.tabs.iter().find(|t| t.id == id)
    }

    /// Returns a mutable reference to the currently active tab, if any.
    pub fn active_mut(&mut self) -> Option<&mut TerminalTab> {
        let id = self.active?;
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// Looks up a tab by ID.
    #[must_use]
    pub fn get(&self, id: TerminalId) -> Option<&TerminalTab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// Switches the active tab to `id`. Returns `true` if the tab exists.
    pub fn switch(&mut self, id: TerminalId) -> bool {
        if self.tabs.iter().any(|t| t.id == id) {
            self.active = Some(id);
            true
        } else {
            false
        }
    }

    /// Ordered panes of a split group. An independent terminal has no group.
    #[must_use]
    pub fn panes(&self, id: TerminalId) -> Option<&[TerminalId]> {
        self.splits.iter().find(|group| group.contains(&id)).map(Vec::as_slice)
    }

    /// Place a newly opened, independent terminal immediately after its source.
    pub fn split(&mut self, source: TerminalId, new: TerminalId) -> bool {
        if source == new
            || self.get(source).is_none()
            || self.get(new).is_none()
            || self.panes(new).is_some()
        {
            return false;
        }
        for group in &mut self.splits {
            if let Some(index) = group.iter().position(|&id| id == source) {
                group.insert(index + 1, new);
                return true;
            }
        }
        self.splits.push(vec![source, new]);
        true
    }

    /// Keep the session open as an independent terminal.
    pub fn unsplit(&mut self, id: TerminalId) -> bool {
        let Some(index) = self.splits.iter().position(|group| group.contains(&id)) else {
            return false;
        };
        let group = &mut self.splits[index];
        group.retain(|pane| *pane != id);
        if group.len() < 2 {
            self.splits.remove(index);
        }
        true
    }

    /// Renames the tab identified by `id`. Returns `true` if found.
    pub fn rename(&mut self, id: TerminalId, title: impl Into<String>) -> bool {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            tab.title = title.into();
            tab.use_shell_name = false;
            true
        } else {
            false
        }
    }

    /// Restore the original task/profile title or the shell's automatic name.
    pub fn reset_title(&mut self, id: TerminalId) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        tab.use_shell_name = tab.launch_title.is_none();
        tab.title = tab.launch_title.clone().unwrap_or_else(|| format!("Terminal {}", id.as_u64()));
        true
    }

    /// Shuts down and removes the tab identified by `id`.
    pub fn close(&mut self, id: TerminalId) -> bool {
        self.take(id).is_some()
    }

    /// Remove one tab, preferring a sibling for the new selection. The caller
    /// can drop the returned session on a worker to avoid blocking UI on exit.
    #[must_use]
    pub fn take(&mut self, id: TerminalId) -> Option<TerminalTab> {
        let pos = self.tabs.iter().position(|t| t.id == id)?;
        let tab = self.tabs.remove(pos);
        if self.active == Some(id) {
            self.active = self
                .panes(id)
                .and_then(|group| {
                    let i = group.iter().position(|&pane| pane == id)?;
                    Some(group[(i + 1) % group.len()])
                })
                .or_else(|| self.tabs.get(pos).or_else(|| self.tabs.last()).map(|tab| tab.id));
        }
        self.unsplit(id);
        Some(tab)
    }

    /// Shuts down and removes all open terminal tabs.
    pub fn close_all(&mut self) {
        for tab in self.tabs.drain(..) {
            let _ = tab.session.shutdown();
        }
        self.splits.clear();
        self.active = None;
    }

    /// Resizes all open terminal tabs to `(rows, cols)`.
    pub fn resize_all(&self, rows: u16, cols: u16) {
        for tab in &self.tabs {
            if let Err(err) = tab.session.resize(rows, cols) {
                tracing::debug!(id = %tab.id, error = %err, "Failed to resize terminal tab");
            }
        }
    }
}
