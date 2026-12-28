//! Keep the exact local folder order and aliases across a temporary SSHFS session.
use crate::VsrAppState;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Workspace {
    file: Option<PathBuf>,
    folders: Vec<(PathBuf, String)>,
}

fn default_label(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy()
}

impl Workspace {
    pub(super) fn can_leave(state: &VsrAppState) -> Result<(), &'static str> {
        if state.has_dirty_tabs() {
            return Err("Save edits before switching workspace.");
        }
        let unsaved_label = state.workspace_file.is_none()
            && state.folders.first().is_some_and(|(path, name)| default_label(path) != *name);
        if state.workspace_folders_changed() || unsaved_label {
            return Err("Save the workspace folder list and labels before switching.");
        }
        Ok(())
    }

    pub(super) fn capture(state: &VsrAppState) -> Result<Self, String> {
        Self::can_leave(state)?;
        Ok(Self { file: state.workspace_file.clone(), folders: state.folders.clone() })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.folders.is_empty()
    }

    // Read the same JSONC rules as Open Workspace. Changes outside the folder
    // list are fine; a retargeted link or a new root needs explicit review.
    pub(super) fn validate(&self) -> Result<Vec<(PathBuf, serde_json::Value)>, String> {
        if let Some(file) = &self.file {
            if file.canonicalize().as_ref().ok() != Some(file) {
                return Err("The previous workspace file moved. Open a local project first.".into());
            }
            let (folders, originals) = crate::multi::read(file).map_err(|err| {
                format!("Cannot read {}: {err}. Open a local project first.", file.display())
            })?;
            if folders != self.folders {
                return Err(
                    "The local workspace folders changed on disk. Review and reopen it first."
                        .into(),
                );
            }
            return Ok(originals);
        }
        if let Some((dir, _)) = self.folders.first() {
            if !dir.is_dir() || dir.canonicalize().as_ref().ok() != Some(dir) {
                return Err("The previous folder moved. Open a local project first.".into());
            }
        }
        Ok(Vec::new())
    }

    pub(super) fn restore(self, state: &mut VsrAppState) -> Result<(), String> {
        if self.is_empty() {
            return Err("Open a local folder before disconnecting.".into());
        }
        let originals = self.validate()?;
        // Reuse the validated roots instead of rereading the workspace file
        // and potentially opening a different, unreviewed set of folders.
        state.activate_folders(self.folders.clone(), self.file.clone());
        if state.workspace_file != self.file || state.folders != self.folders {
            return Err("Could not reopen the previous workspace.".into());
        }
        state.saved_folders = originals;
        Ok(())
    }
}
