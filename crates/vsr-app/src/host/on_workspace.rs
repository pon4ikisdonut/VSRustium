//! Manual workspaceContains for one exact local file. Rendering reads only
//! registered manifests. No project scan, editor snapshot or watcher is used.
use super::{
    begin, node_path, review_path,
    selection::{eligible, Selection, Trigger},
    EditTarget, Pending, Scope, VsrAppState, Workspace,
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

mod scoped;
pub(super) use scoped::Bound;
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

fn local(root: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(root.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return false;
        }
    }
    root.is_absolute()
        && root.to_str().is_some_and(|s| !s.starts_with("//"))
        && !root.components().any(|c| matches!(c, std::path::Component::ParentDir))
        && !root.iter().any(|p| p.to_str().is_some_and(vcs))
}

fn folder(state: &VsrAppState) -> Option<&(PathBuf, String)> {
    if state.remote.is_mounted() || state.container_shell.is_some() {
        return None;
    }
    let target = Scope::target(state).ok()?;
    if let [only] = state.folders.as_slice() {
        return (state.workspace_file.is_none() && target == only.0 && local(target))
            .then_some(only);
    }
    scoped::selected(state, target)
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

pub(crate) fn location(state: &VsrAppState) -> Option<(String, String)> {
    let (path, name) = folder(state)?;
    (state.folders.len() > 1)
        .then(|| (format!("Folder: {}", name.escape_debug()), review_path(path)))
}

pub(crate) fn check(state: &mut VsrAppState, package: &str, relative: &str) {
    let selected = eligible(state).find(|ext| ext.id == package && events(ext).contains(relative));
    let (Some((root, name)), Some(ext)) = (folder(state), selected) else {
        state.toast(NotificationLevel::Warning, "Folder or extension changed. Refresh Extensions.");
        return;
    };
    let marker = Marker {
        relative: relative.to_owned(),
        root: root.to_owned(),
        name: name.clone(),
        files: scoped::Files::capture(state),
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
    package: [[u8; 32]; 2],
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
            ensure!(directory || info.number_of_links() == 1, "Hard links are unsupported.");
            Ok(format!("{}/{birth}", info.file_index()))
        }
        #[cfg(not(windows))]
        Ok(birth.to_string())
    }
}

pub(super) struct Marker {
    relative: String,
    root: PathBuf,
    name: String,
    files: Option<scoped::Files>,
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
    fn metadata(&self, package: [[u8; 32]; 2]) -> Result<Stamp> {
        ensure!(literal(&self.relative), "Expected a literal relative workspace file.");
        let mut path = self.root.clone();
        let mut identities = Vec::new();
        for part in self.relative.split('/') {
            identities.push(identity(&path, &path.symlink_metadata()?, true)?);
            path.push(part);
        }
        let meta = path.symlink_metadata()?;
        identities.push(identity(&path, &meta, false)?);
        Ok(Stamp { identities, size: meta.len(), modified: meta.modified()?, package })
    }

    pub(super) fn verify(&mut self, source: &super::review::Source, request: &Value) -> Result<()> {
        if let Some(files) = &mut self.files {
            let index = self
                .workspace
                .folders
                .iter()
                .position(|path| path == &self.root)
                .context("Missing selected folder")?;
            files.verify(&self.root, index)?;
        }
        // Reuse the two digests from the locked installation scan. Node
        // checks them again after spawning, before loading either file.
        let super::review::Source::Managed(files) = source else {
            anyhow::bail!("Expected a managed workspace extension.");
        };
        let manifest = Path::new(request["manifest"].as_str().context("Missing manifest")?);
        let root = manifest.parent().context("Missing extension folder")?;
        let entry = Path::new(request["entry"].as_str().context("Missing entry")?);
        let package = [
            files.file_digest(manifest.strip_prefix(root)?).context("Unreviewed manifest")?,
            files.file_digest(entry.strip_prefix(root)?).context("Unreviewed extension entry")?,
        ];
        let stamp = self.metadata(package).with_context(|| {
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
                && folder(state)
                    .is_some_and(|(path, name)| path.as_os_str() == self.root.as_os_str()
                        && *name == self.name)
                && !state.host.busy()
                && eligible(state)
                    .any(|current| current == ext
                        && events(current).contains(self.relative.as_str())),
            "Folder, extension or activation event changed. Check again."
        );
        Ok(())
    }

    pub(super) fn description(&self) -> String {
        format!("Event: workspaceContains:{}\nFolder: \"{}\"\n{}\nMatched file: {}\nProfile: {}\nActivation only. No command will be dispatched.",
            self.relative, self.name.escape_debug(), review_path(&self.root), review_path(&self.root.join(&self.relative)), self.workspace.paths.profile_name().escape_debug())
    }

    pub(super) fn restricted(&self) -> bool {
        self.files.is_some()
    }

    pub(super) fn bound(&self) -> Option<Bound> {
        self.restricted().then(|| Bound {
            root: self.root.clone(),
            name: self.name.clone(),
            session: self.session.clone(),
        })
    }

    pub(super) fn activate(
        &self,
        state: &VsrAppState,
        mut request: Value,
    ) -> Result<(Value, Pending)> {
        let stamp = self.stamp.as_ref().context("Review the workspace file first.")?;
        ensure!(
            self.workspace.matches(state)
                && state.git.valid(&self.session)
                && folder(state)
                    .is_some_and(|(path, name)| path == &self.root && name == &self.name),
            "Workspace folder changed. Check again."
        );
        let root = node_path(&self.root)?;
        request["root"] = json!(root);
        request["folders"] = json!([[root, self.name]]);
        request["activateOnly"] = Value::Bool(true);
        request["workspaceMarker"] = json!({"file":self.relative,"identities":stamp.identities,
            "package":stamp.package,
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
