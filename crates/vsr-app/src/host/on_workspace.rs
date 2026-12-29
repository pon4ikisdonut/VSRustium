//! Manual workspaceContains for one exact local file. Rendering reads only
//! registered manifests. No project scan, editor snapshot or watcher is used.
use super::{
    begin, node_path, review_path,
    selection::{eligible, Selection, Trigger},
    workspace_payload, EditTarget, Pending, Scope, VsrAppState, Workspace,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Path, PathBuf},
    sync::Weak,
    time::{Instant, SystemTime},
};
use vsr_core::NotificationLevel;
use vsr_lsp::InstalledExtension;

#[cfg(test)]
mod tests;

fn vcs(part: &str) -> bool {
    matches!(
        part.to_ascii_lowercase().as_str(),
        ".git" | ".hg" | ".svn" | ".bzr" | ".jj" | ".pijul" | "_darcs" | "cvs" | "sccs" | "rcs"
    )
}

fn literal(text: &str) -> bool {
    if text.is_empty() || text.len() > 240 || text.split('/').count() > 8 {
        return false;
    }
    text.split('/').all(|part| {
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || part.starts_with(' ')
            || !part.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ' '))
        {
            return false;
        }
        let lower = part.to_ascii_lowercase();
        let base = lower.split('.').next().unwrap_or("").trim_end();
        !vcs(part)
            && !matches!(base, "con" | "nul" | "prn" | "aux")
            && !["com", "lpt"].into_iter().any(|prefix| {
                base.strip_prefix(prefix).is_some_and(|suffix| {
                    suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit()
                        || matches!(suffix, "¹" | "²" | "³")
                })
            })
    })
}

fn folder(state: &VsrAppState) -> Option<&Path> {
    let [(root, _)] = state.folders.as_slice() else { return None };
    if state.remote.is_mounted()
        || state.container_shell.is_some()
        || state.workspace_file.is_some()
        || Scope::target(state).ok()? != root
        || !root.is_absolute()
        || root.to_str()?.starts_with("//")
        || root.iter().any(|p| p.to_str().is_some_and(vcs))
    {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(root.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return None;
        }
    }
    Some(root)
}

fn events(ext: &InstalledExtension) -> BTreeSet<&str> {
    let mut paths = BTreeSet::new();
    if let Some(events) = ext.manifest.extra.get("activationEvents").and_then(Value::as_array) {
        for event in events {
            if let Some(file) = event
                .as_str()
                .and_then(|e| e.strip_prefix("workspaceContains:"))
                .filter(|p| literal(p))
            {
                paths.insert(file);
                if paths.len() == 8 {
                    break;
                }
            }
        }
    }
    paths
}

pub(crate) fn offers(state: &VsrAppState) -> BTreeMap<&Path, BTreeSet<&str>> {
    if folder(state).is_none() {
        return BTreeMap::new();
    }
    eligible(state)
        .filter_map(|ext| {
            let paths = events(ext);
            (!paths.is_empty()).then_some((ext.path.as_path(), paths))
        })
        .collect()
}

pub(crate) fn check(state: &mut VsrAppState, package: &str, relative: &str) {
    let selected = eligible(state).find(|ext| ext.id == package && events(ext).contains(relative));
    let (Some(root), Some(ext)) = (folder(state), selected) else {
        state.toast(NotificationLevel::Warning, "Folder or extension changed. Refresh Extensions.");
        return;
    };
    let marker = Marker {
        relative: relative.to_owned(),
        root: root.to_owned(),
        workspace: Workspace::capture(state),
        session: state.git.session(),
        stamp: None,
    };
    let selection = Selection {
        extension: ext.clone(),
        trigger: Trigger::Workspace(Box::new(marker)),
        target: EditTarget::capture(state),
    };
    begin(state, selection.extension.path.clone(), Some(selection));
}

#[derive(PartialEq, Eq)]
struct Stamp {
    identities: Vec<String>,
    size: u64,
    modified: SystemTime,
}

// Match Node's bigint stats without rounding 64-bit identifiers through JSON.
// Directory timestamps can change when an unrelated sibling is saved.
fn identity(path: &Path, meta: &std::fs::Metadata, directory: bool) -> Result<String> {
    ensure!(
        crate::file_access::regular(meta, directory)
            && node_path(&path.canonicalize()?)? == node_path(path)?,
        "Expected an exact local path without links."
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let id = format!("{}/{}", meta.dev(), meta.ino());
        if directory {
            return Ok(id);
        }
        ensure!(meta.nlink() == 1, "Hard links are unsupported.");
        let changed = i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec());
        Ok(format!("{id}/{changed}"))
    }
    #[cfg(not(unix))]
    {
        let birth = meta.created()?.duration_since(SystemTime::UNIX_EPOCH)?.as_nanos();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Stable Metadata lacks the file index. Request attributes only,
            // including for directories, without following a reparse point.
            let handle = std::fs::OpenOptions::new()
                .access_mode(0x80) // FILE_READ_ATTRIBUTES
                .custom_flags(0x0200_0000 | 0x0020_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
                .open(path)?;
            let info = winapi_util::file::information(&handle)?;
            Ok(format!("{}/{birth}", info.file_index()))
        }
        #[cfg(not(windows))]
        Ok(birth.to_string())
    }
}

pub(super) struct Marker {
    relative: String,
    root: PathBuf,
    workspace: Workspace,
    session: Weak<()>,
    stamp: Option<Stamp>,
}

impl fmt::Debug for Marker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Workspace file").field(&self.relative).finish()
    }
}

impl Marker {
    fn metadata(&self) -> Result<Stamp> {
        ensure!(literal(&self.relative), "Expected a literal relative workspace file.");
        let mut path = self.root.clone();
        let mut identities = Vec::new();
        for part in self.relative.split('/') {
            identities.push(identity(&path, &path.symlink_metadata()?, true)?);
            path.push(part);
        }
        let meta = path.symlink_metadata()?;
        identities.push(identity(&path, &meta, false)?);
        Ok(Stamp { identities, size: meta.len(), modified: meta.modified()? })
    }

    pub(super) fn verify(&mut self) -> Result<()> {
        let stamp = self.metadata().with_context(|| {
            format!(
                "Cannot match {}. Check that the exact file exists without links.",
                self.relative
            )
        })?;
        ensure!(
            self.stamp.as_ref().is_none_or(|old| *old == stamp),
            "Workspace file changed. Check again."
        );
        self.stamp = Some(stamp);
        Ok(())
    }

    pub(super) fn check_current(
        &self,
        state: &VsrAppState,
        ext: &InstalledExtension,
    ) -> Result<()> {
        ensure!(
            self.workspace.matches(state)
                && state.git.valid(&self.session)
                && folder(state) == Some(self.root.as_path())
                && !state.host.busy()
                && eligible(state)
                    .any(|current| current == ext
                        && events(current).contains(self.relative.as_str())),
            "Folder, extension or activation event changed. Check again."
        );
        Ok(())
    }

    pub(super) fn description(&self) -> String {
        format!("Event: workspaceContains:{}\nMatched file: {}\nProfile: {}\nActivation only. No command will be dispatched.",
            self.relative, review_path(&self.root.join(&self.relative)), self.workspace.paths.profile_name().escape_debug())
    }

    pub(super) fn activate(
        &self,
        state: &VsrAppState,
        mut request: Value,
    ) -> Result<(Value, Pending)> {
        let stamp = self.stamp.as_ref().context("Review the workspace file first.")?;
        workspace_payload(state, &mut request)?;
        request["activateOnly"] = Value::Bool(true);
        request["workspaceMarker"] = json!({"file":self.relative,"identities":stamp.identities,
            "size":stamp.size.to_string(),
            "modified":stamp.modified.duration_since(SystemTime::UNIX_EPOCH)?.as_nanos().to_string()});
        Ok((
            request,
            Pending {
                started: Instant::now(),
                activation: true,
                target: None,
                after_activation: None,
                test: None,
                tree: None,
            },
        ))
    }
}
