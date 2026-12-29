//! Scope a saved workspace to the folder containing the active file.
//! Never fall back to the first folder for an untitled or external editor.
use super::{folder, identity, local, node_path, Pending, VsrAppState};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Weak,
    time::SystemTime,
};

pub(super) fn selected<'a>(state: &'a VsrAppState, target: &Path) -> Option<&'a (PathBuf, String)> {
    let active = state.active_doc()?.path.as_deref()?;
    if state.folders.len() < 2
        || state.workspace_root.as_ref() != Some(&state.folders.first()?.0)
        || state.workspace_file.as_deref() != Some(target)
        || !local(target)
        || !local(active)
        || state.workspace_folders_changed()
        || state.conflict_states.contains_key(active)
        || state.folders.iter().any(|(path, _)| !local(path))
    {
        return None;
    }
    let chosen =
        state.folders.iter().find(|(root, _)| active != root && active.starts_with(root))?;
    let (root, name) = chosen;
    if name.len() > 256
        || name.trim().is_empty()
        || state.folders.iter().any(|other| {
            !std::ptr::eq(other, chosen)
                && (other.0.starts_with(root) || root.starts_with(&other.0))
        })
    {
        return None;
    }
    Some(chosen)
}

// Keep these paths in Rust. Compare saved entries without resolving any
// new paths in a possibly modified workspace description.
pub(super) struct Files {
    workspace: PathBuf,
    entries: Vec<Value>,
    active: PathBuf,
    checked: Option<[File; 2]>,
}

#[derive(PartialEq, Eq)]
struct File {
    identity: String,
    size: u64,
    modified: SystemTime,
}

fn inspect(path: &Path) -> Result<File> {
    let meta = path.symlink_metadata()?;
    Ok(File {
        identity: identity(path, &meta, false)?,
        size: meta.len(),
        modified: meta.modified()?,
    })
}

impl Files {
    pub(super) fn capture(state: &VsrAppState) -> Option<Self> {
        Some(Self {
            workspace: state.workspace_file.clone()?,
            entries: state.saved_folders.iter().map(|(_, entry)| entry.clone()).collect(),
            active: state.active_doc()?.path.clone()?,
            checked: None,
        })
    }

    pub(super) fn verify(&mut self, root: &Path, index: usize) -> Result<()> {
        // Opening a workspace canonicalizes its folders. Compare the spelling
        // saved in the project too, so a link hidden by that step cannot grant
        // permission for its target. Never follow a changed declaration.
        let entry = self.entries.get(index).context("Missing selected folder")?;
        let declared = if let Some(path) = entry["path"].as_str() {
            self.workspace.parent().context("Missing workspace directory")?.join(path)
        } else {
            entry["uri"]
                .as_str()
                .and_then(crate::lsp_host::file_uri_to_path)
                .context("Expected a local folder")?
        };
        let mut path = PathBuf::new();
        for component in Path::new(&node_path(&declared)?).components() {
            match component {
                std::path::Component::ParentDir => ensure!(path.pop(), "Invalid parent directory"),
                std::path::Component::CurDir => (),
                part => path.push(part),
            }
        }
        ensure!(
            path == Path::new(&node_path(root)?),
            "The workspace folder is linked or ambiguous."
        );
        let current = [inspect(&self.workspace)?, inspect(&self.active)?];
        let source = crate::folder_settings::read_workspace(&self.workspace)?;
        let parsed = vsr_config::parse_jsonc_value(&source)?;
        ensure!(
            crate::jsonc::member_range(&source, "folders")?.is_some()
                && self.checked.as_ref().is_none_or(|old| *old == current)
                && parsed["folders"].as_array() == Some(&self.entries)
                && inspect(&self.workspace)? == current[0],
            "Workspace or active file changed. Reopen the workspace and check again."
        );
        self.checked = Some(current);
        Ok(())
    }
}

/// Keep the grant on the process, including subsequent tree and command
/// requests. A command in this mode has no editor or settings capability.
pub(in crate::host) struct Bound {
    pub(in crate::host) root: PathBuf,
    pub(super) name: String,
    pub(super) session: Weak<()>,
}

impl Bound {
    pub(in crate::host) fn matches(&self, state: &VsrAppState) -> bool {
        state.git.valid(&self.session)
            && folder(state).is_some_and(|(path, name)| {
                path.as_os_str() == self.root.as_os_str() && *name == self.name
            })
    }

    pub(in crate::host) fn payload(&self, state: &VsrAppState, request: &mut Value) -> Result<()> {
        ensure!(
            self.matches(state) && state.host.workspace.as_ref().is_some_and(|w| w.matches(state)),
            "The approved workspace folder changed."
        );
        let root = node_path(&self.root)?;
        request["root"] = json!(root);
        request["folders"] = json!([[root, self.name]]);
        Ok(())
    }

    pub(in crate::host) fn check_request(&self, request: &Value, pending: &Pending) -> Result<()> {
        let obj = request.as_object().context("Expected an extension request")?;
        let root = node_path(&self.root)?;
        let allowed = if pending.activation {
            obj.len() == 6
                && request["activateOnly"] == true
                && obj.contains_key("entry")
                && obj.contains_key("manifest")
                && obj.contains_key("workspaceMarker")
        } else {
            obj.len() == 3
                && (obj.contains_key("command")
                    || obj.contains_key("treeCommand")
                    || obj.contains_key("tree"))
        };
        ensure!(
            allowed
                && request["root"] == root
                && request["folders"] == json!([[root, self.name]])
                && pending.test.is_none()
                && pending.after_activation.is_none(),
            "Only the reviewed workspace folder can be shared with this extension."
        );
        Ok(())
    }
}
