//! Workspace exclusions are profile data. Project settings, manifests and recommendations
//! never supply this list. Entries can only narrow the profile-wide package permission.
use super::{lifecycle, managed, regular_dir, valid_id, PackageLock};
use crate::VsrAppState;
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read},
    path::Path,
};
use vsr_core::NotificationLevel;
use vsr_lsp::{ExtensionRegistry, InstalledExtension};
use vsr_workspace::EditorWrite;

const FILE: &str = "extension-workspaces-v1.json";
const MAX_BYTES: u64 = 1024 * 1024;
type Exclusions = BTreeSet<(String, String)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Scope(String);

impl Scope {
    pub(crate) fn target(state: &VsrAppState) -> Result<&Path, &'static str> {
        let path = match (&state.workspace_file, &state.workspace_root) {
            (Some(file), _) => file,
            (None, Some(root)) if state.folders.len() == 1 => root,
            (None, Some(_)) => return Err("Save this workspace before changing its extensions."),
            _ => return Err("Open a folder or a saved workspace first."),
        };
        if !path.is_absolute() || state.remote.contains_path(path) {
            return Err("This setting requires a local folder or a saved local workspace.");
        }
        Ok(path)
    }

    pub(crate) fn capture(state: &VsrAppState) -> Result<Self, &'static str> {
        // Opening a folder and opening or saving a workspace canonicalize these paths.
        // Never derive an identity from display labels or a multi-root project's first folder.
        let path = Self::target(state)?;
        let mut hash = Sha256::new();
        hash.update([u8::from(state.workspace_file.is_some())]);
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            for unit in path.as_os_str().encode_wide() {
                hash.update(unit.to_le_bytes());
            }
        }
        #[cfg(not(windows))]
        hash.update(path.as_os_str().as_encoded_bytes());
        Ok(Self(format!("{:x}", hash.finalize())))
    }

    pub(super) fn lock_name(&self, id: &str) -> String {
        // A valid package ID can already occupy 201 bytes of a filename.
        let digest = Sha256::new().chain_update(&self.0).chain_update(id.to_ascii_lowercase());
        format!(".workspace-{:x}.lock", digest.finalize())
    }

    fn disabled(&self, data: &Path) -> Result<BTreeSet<String>> {
        Ok(read(data)?.into_iter().filter_map(|(key, id)| (key == self.0).then_some(id)).collect())
    }

    /// A package and all transitive requirements stay protected through the trust dialog
    /// and until the process exits. Read once after acquiring every workspace lock.
    pub(crate) fn check_host(&self, data: &Path, locks: &mut [PackageLock]) -> Result<()> {
        if locks.is_empty() {
            return Ok(());
        }
        for lock in locks.iter_mut() {
            lock.bind_workspace(data, self)?;
        }
        let disabled = self.disabled(data)?;
        for lock in locks {
            ensure!(
                !disabled.contains(&lock.id),
                "{} is disabled in this workspace. Review it in Extensions.",
                lock.id
            );
        }
        Ok(())
    }

    pub(crate) fn toggle(
        &self,
        data: &Path,
        ext: &InstalledExtension,
        was_disabled: bool,
    ) -> Result<String> {
        let _guard = lifecycle::selected(data, ext, Some(self))?;
        let entry = (self.0.clone(), ext.id.to_ascii_lowercase());
        edit(data, |entries| {
            ensure!(
                entries.contains(&entry) == was_disabled,
                "Workspace enablement changed. Refresh Extensions and try again."
            );
            if was_disabled {
                entries.remove(&entry);
            } else {
                entries.insert(entry);
            }
            Ok(true)
        })?;
        Ok(match (was_disabled, ext.enabled) {
            (false, _) => format!("Disabled {} in this workspace", ext.id),
            (true, false) => {
                format!("Removed workspace block for {}. Still disabled in this profile.", ext.id)
            }
            (true, true) => format!("Enabled {} in this workspace", ext.id),
        })
    }
}

fn check_file(meta: &fs::Metadata) -> Result<()> {
    ensure!(meta.is_file() && meta.len() <= MAX_BYTES, "Invalid {FILE}");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, "Unexpected reparse point for {FILE}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(meta.nlink() == 1, "Unexpected link for {FILE}");
    }
    Ok(())
}

fn read(data: &Path) -> Result<Exclusions> {
    ensure!(data.is_absolute(), "Extension settings require an absolute profile directory");
    regular_dir(data)?;
    let path = data.join(FILE);
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Exclusions::new()),
        Err(err) => return Err(err.into()),
    };
    check_file(&meta)?;
    let input = match fs::File::open(path) {
        Ok(file) => file,
        // A concurrent writer may have just cleared the last exclusion.
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Exclusions::new()),
        Err(err) => return Err(err.into()),
    };
    check_file(&input.metadata()?)?;
    let mut bytes = Vec::new();
    input.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_BYTES, "{FILE} exceeds 1 MiB");
    let entries: Exclusions = serde_json::from_slice(&bytes).context(FILE)?;
    ensure!(
        entries.iter().all(|(key, id)| {
            key.len() == 64
                && key.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                && valid_id(id)
                && !id.bytes().any(|b| b.is_ascii_uppercase())
        }),
        "Invalid entry in {FILE}"
    );
    Ok(entries)
}

fn edit(data: &Path, change: impl FnOnce(&mut Exclusions) -> Result<bool>) -> Result<()> {
    let path = data.join(FILE);
    // Serialize writers across IDs and windows. Always merge with the current disk copy.
    let writer =
        EditorWrite::try_begin(&path).context("Cannot lock workspace extension settings")?;
    let mut entries = read(data)?;
    if change(&mut entries)? {
        if entries.is_empty() {
            fs::remove_file(&path)?;
        } else {
            let bytes = serde_json::to_vec(&entries)?;
            ensure!(bytes.len() as u64 <= MAX_BYTES, "{FILE} exceeds 1 MiB");
            writer.commit(&bytes)?;
        }
    }
    Ok(())
}

/// Called under the package's exclusive lock. An edit failure rolls back the uninstall.
pub(super) fn forget(data: &Path, package: &Path) -> Result<()> {
    // The exclusive package lock rules out a new exclusion for this ID.
    if matches!(data.join(FILE).symlink_metadata(), Err(err) if err.kind() == io::ErrorKind::NotFound)
    {
        return Ok(());
    }
    let id = package.file_name().and_then(|s| s.to_str()).context("Missing package ID")?;
    edit(data, |entries| {
        let count = entries.len();
        entries.retain(|(_, stored)| !stored.eq_ignore_ascii_case(id));
        Ok(entries.len() != count)
    })
}

pub(crate) fn disabled_label(
    registry: &ExtensionRegistry,
    ext: &InstalledExtension,
) -> Option<&'static str> {
    match (ext.enabled, registry.workspace_disabled(ext)) {
        (true, false) => None,
        (true, true) => Some("Disabled (Workspace)"),
        (false, false) => Some("Disabled (Profile)"),
        (false, true) => Some("Disabled (Profile and Workspace)"),
    }
}

impl VsrAppState {
    /// Rebuild the overlay on a workspace switch, refresh or completed package edit.
    /// Never apply the scope captured by a background task to a different project.
    pub(crate) fn reload_extension_scope(&mut self) {
        let disabled =
            Scope::capture(self).ok().map(|scope| scope.disabled(&self.paths.data_dir)).transpose();
        // Fail closed on unreadable settings, without affecting read-only installations.
        let blocked = self
            .extensions
            .extensions()
            .iter()
            .filter(|ext| managed(&self.paths.data_dir, ext))
            .filter(|ext| match &disabled {
                Ok(Some(ids)) => ids.contains(&ext.id.to_ascii_lowercase()),
                Ok(None) => false,
                Err(_) => true,
            })
            .map(|ext| ext.path.clone())
            .collect();
        self.extensions.set_workspace_disabled(blocked);
        self.extension_scope_error = disabled
            .err()
            .map(|error| format!("Cannot read {FILE}. Managed extensions are blocked. {error:#}"));
        crate::host::refresh_workspace(self);
        if let Some(message) = &self.extension_scope_error {
            self.toast(NotificationLevel::Error, message.clone());
        }
    }
}

#[cfg(test)]
mod tests;
