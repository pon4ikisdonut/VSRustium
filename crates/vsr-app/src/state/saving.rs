//! Ordinary saves, auto-save and Save As share one conflict and commit path.

use super::{ConflictState, NotificationLevel, TabContent, VsrAppState};
use std::path::{Path, PathBuf};
use vsr_core::LanguageId;
use vsr_workspace::EditorWrite;

#[cfg(test)]
mod tests;

impl VsrAppState {
    /// Save a named editor, checking its original disk revision under the write lock.
    pub fn save_tab(&mut self, tab_id: u64) -> bool {
        self.save_tab_inner(tab_id, true)
    }

    pub(crate) fn save_tab_inner(&mut self, tab_id: u64, announce: bool) -> bool {
        self.save_editor(tab_id, None, announce)
    }

    /// Save to a user-selected path, retaining the original editor on failure.
    pub fn save_tab_as(&mut self, tab_id: u64, dest: PathBuf) -> bool {
        // Resolve the parent only. Replacing a symlink and writing its target
        // are different operations.
        let dest = dest
            .parent()
            .zip(dest.file_name())
            .and_then(|(parent, name)| {
                let parent = if parent.as_os_str().is_empty() { Path::new(".") } else { parent };
                parent.canonicalize().ok().map(|dir| dir.join(name))
            })
            .unwrap_or(dest);
        self.save_editor(tab_id, Some(dest), true)
    }

    fn save_editor(&mut self, tab_id: u64, dest: Option<PathBuf>, announce: bool) -> bool {
        let Some(index) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        let TabContent::Editor(doc) = &self.tabs[index].content else { return false };
        let path = if let Some(dest) = dest {
            // A canonical alias may be a Windows short name or an alternate
            // spelling of an existing file. Never give two editors one baseline.
            let canonical = dest.canonicalize().ok();
            if self.tabs.iter().any(|tab| {
                let TabContent::Editor(other) = &tab.content else { return false };
                let Some(other_path) = &other.path else { return false };
                tab.id != tab_id && (other_path == &dest || Some(other_path) == canonical.as_ref())
            }) {
                self.toast(
                    NotificationLevel::Error,
                    format!(
                        "{} is already open in another tab. Close it before saving here.",
                        dest.display()
                    ),
                );
                return false;
            }
            if dest.is_symlink() {
                dest
            } else {
                canonical.unwrap_or(dest)
            }
        } else if let Some(path) = &doc.path {
            path.clone()
        } else {
            return false;
        };
        if let Err(err) = self.remote.check_write(&path) {
            self.toast(NotificationLevel::Error, err);
            return false;
        }
        let moving = doc.path.as_ref() != Some(&path);
        let name = doc.display_name();
        let writer = match EditorWrite::try_begin(&path) {
            Ok(writer) => writer,
            Err(err) => {
                self.toast(NotificationLevel::Error, format!("Save failed: {err}"));
                return false;
            }
        };
        if !moving && self.check_file_conflict(&path) {
            let message = match self.conflict_states.get(&path) {
                Some(ConflictState::Modified(_)) => {
                    format!("{name} was modified externally. Reload or confirm overwrite.")
                }
                Some(ConflictState::Deleted) => {
                    format!("{name} was deleted externally. Cannot save over a deleted file.")
                }
                Some(ConflictState::Error(e)) => format!("{name}: conflict check failed: {e}"),
                None => format!("{name}: external modification detected."),
            };
            self.toast(NotificationLevel::Error, message);
            return false;
        }
        let options = self.resource_options(&path);
        let (trim, newline) = options.save_rules();
        crate::history::record(self, &path);
        let TabContent::Editor(doc) = &mut self.tabs[index].content else { return false };
        let snapshot = match doc.write_with_save_rules(trim, newline, |bytes| writer.commit(bytes))
        {
            Ok(snapshot) => snapshot,
            Err(err) => {
                self.toast(NotificationLevel::Error, format!("Save failed: {err}"));
                return false;
            }
        };
        doc.mark_saved();
        self.file_snapshots.insert(path.clone(), snapshot);
        self.conflict_states.remove(&path);
        if moving {
            self.debug.breakpoints.catalog.forget(&path);
            if let Some(previous) = doc.path.replace(path.clone()) {
                self.debug.breakpoints.catalog.forget(&previous);
                doc.breakpoints.require_review();
                doc.history.review_hidden_breakpoints();
                self.lsp_host.did_close(&previous, doc.language);
                self.pending_lsp_requests.retain(|_, request| {
                    request.path != previous && !request.expected_versions.contains_key(&previous)
                });
                if self.completion_popup.path.as_ref() == Some(&previous) {
                    self.completion_popup = Default::default();
                }
                if self.hover_popup.as_ref().is_some_and(|popup| popup.path == previous) {
                    self.hover_popup = None;
                }
                if self.signature_help.as_ref().is_some_and(|popup| popup.path == previous) {
                    self.signature_help = None;
                }
                self.file_snapshots.remove(&previous);
                self.conflict_states.remove(&previous);
            }
            doc.language = LanguageId::from_path(&path);
            options.apply(doc);
            doc.set_diagnostics(self.workspace_diagnostics.get(&path).cloned().unwrap_or_default());
            self.lsp_host.ensure_for(&path, doc.language);
            self.lsp_host.open_document(doc);
        } else {
            self.lsp_host.did_save(&path, doc.language);
        }
        if announce {
            let name = doc.display_name();
            self.toast(NotificationLevel::Info, format!("Saved {name}"));
        }
        self.sync_breakpoints_for_file(&path);
        crate::keybindings::reload_if_needed(self, &path);
        self.spawn_git_status();
        self.spawn_git_gutter(&path);
        true
    }
}
