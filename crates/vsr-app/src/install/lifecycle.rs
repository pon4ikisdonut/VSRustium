//! Serialize package mutations with explicitly trusted Node sessions, including other windows.
use super::{read_manifest, regular_dir, valid_id, workspace, workspace::Scope};
use anyhow::{bail, ensure, Context, Result};
use semver::Version;
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};
use vsr_lsp::{
    extensions::DISABLED_MARKER, ExtensionManifest, ExtensionRegistry, ExtensionSource,
    InstalledExtension,
};

#[derive(Debug)]
pub(crate) struct Change {
    pub id: String,
    pub package: Option<InstalledExtension>,
    pub message: String,
    pub cleanup_warning: Option<PathBuf>,
}

/// Never infer ownership from a manifest ID alone. The scanner can also find
/// unpacked development folders and optional read-only VS Code installations.
pub(crate) fn managed(data: &Path, ext: &InstalledExtension) -> bool {
    ext.source == ExtensionSource::VsRustium
        && ext.path.parent() == Some(data.join("extensions").as_path())
        && ext
            .path
            .file_name()
            .and_then(|p| p.to_str())
            .is_some_and(|dir| dir.eq_ignore_ascii_case(&ext.id))
        && valid_id(&ext.id)
}

pub(crate) fn newer(candidate: &str, current: &str) -> bool {
    match (Version::parse(candidate), Version::parse(current)) {
        (Ok(next), Ok(old)) => next.cmp_precedence(&old).is_gt(),
        _ => false,
    }
}

fn lock_file(data: &Path, id: &str, scope: Option<&Scope>) -> Result<File> {
    ensure!(valid_id(id), "Invalid package identifier");
    let locks = data.join(".extension-locks");
    super::create_profile_dir(&locks)?;
    let name = match scope {
        Some(scope) => scope.lock_name(id),
        None => format!("{}.lock", id.to_ascii_lowercase()),
    };
    let path = locks.join(&name);
    let check = |meta: &fs::Metadata| -> Result<()> {
        ensure!(crate::file_access::regular(meta, false), "Invalid extension lock");
        crate::file_access::private(meta)?;
        Ok(())
    };
    match path.symlink_metadata() {
        Ok(meta) => check(&meta)?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => (),
        Err(err) => return Err(err.into()),
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{open, openat, Mode, OFlags};
        let flags = OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let dir =
            File::from(open(&locks, OFlags::RDONLY | OFlags::DIRECTORY | flags, Mode::empty())?);
        crate::file_access::private(&dir.metadata()?)
            .with_context(|| format!("Expected private lock directory {}", locks.display()))?;
        File::from(openat(
            &dir,
            name.as_str(),
            flags | OFlags::RDWR | OFlags::CREATE,
            Mode::RUSR | Mode::WUSR,
        )?)
    };
    #[cfg(not(unix))]
    let file = {
        let mut options = File::options();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        options.read(true).write(true).create(true).truncate(false).open(path)?
    };
    check(&file.metadata()?)?;
    Ok(file)
}

/// Closing a file descriptor may leave a Unix lock alive while another thread
/// is spawning a child with a duplicate descriptor. End the critical section
/// explicitly, including on early returns from package validation.
#[derive(Debug)]
struct Guard(File);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            tracing::warn!(%error, "Could not unlock extension package");
        }
    }
}

fn exclusive(data: &Path, id: &str) -> Result<Guard> {
    let file = lock_file(data, id, None)?;
    file.try_lock().with_context(|| {
        format!("{id} is busy. Stop its extension host in all windows and try again.")
    })?;
    Ok(Guard(file))
}

fn shared(data: &Path, id: &str) -> Result<Guard> {
    let file = lock_file(data, id, None)?;
    file.try_lock_shared().context("Extension is being changed. Try again shortly.")?;
    Ok(Guard(file))
}

#[derive(Debug)]
pub(crate) struct PackageLock {
    pub(crate) id: String,
    workspace: Option<Guard>,
    _package: Guard,
}

impl PackageLock {
    pub(super) fn bind_workspace(&mut self, data: &Path, scope: &Scope) -> Result<()> {
        let file = lock_file(data, &self.id, Some(scope))?;
        file.try_lock_shared().context("Workspace enablement is changing. Try again shortly.")?;
        self.workspace = Some(Guard(file));
        Ok(())
    }
}

pub(crate) fn lock_for_host(data: &Path, folder: &Path) -> Result<Option<PackageLock>> {
    let registry = data.join("extensions");
    if !registry.try_exists()? {
        return Ok(None);
    }
    let root = registry.canonicalize()?;
    let folder = folder.canonicalize()?;
    let Ok(relative) = folder.strip_prefix(&root) else { return Ok(None) };
    let Some(id) = relative.iter().next().and_then(|s| s.to_str()).filter(|s| valid_id(s)) else {
        return Ok(None);
    };
    regular_dir(&registry)?;
    let guard = shared(data, id)?;
    let package = root.join(id);
    regular_dir(&package)?;
    ensure!(
        matches!(package.join(DISABLED_MARKER).symlink_metadata(), Err(err) if err.kind() == io::ErrorKind::NotFound),
        "Enable {id} in Extensions before running it"
    );
    Ok(Some(PackageLock { id: id.to_ascii_lowercase(), workspace: None, _package: guard }))
}

/// Recheck both the selected version and its enablement after acquiring the
/// lock. The user may have spent some time reviewing the confirmation dialog.
pub(super) fn selected(
    data: &Path,
    current: &InstalledExtension,
    scope: Option<&Scope>,
) -> Result<PackageLock> {
    ensure!(managed(data, current), "Only installed VSRustium packages can be changed");
    regular_dir(&data.join("extensions"))?;
    // Workspace edits can coexist with a host in another workspace. A package
    // replacement, uninstall or profile-wide change still excludes every host.
    let (package, workspace) = if let Some(scope) = scope {
        let guard = shared(data, &current.id)?;
        let file = lock_file(data, &current.id, Some(scope))?;
        file.try_lock().with_context(|| {
            format!(
                "{} is busy in this workspace. Stop its extension host in other windows and retry.",
                current.id
            )
        })?;
        (guard, Some(Guard(file)))
    } else {
        (exclusive(data, &current.id)?, None)
    };
    regular_dir(&current.path)?;
    let actual = read_manifest(&current.path)?;
    let enabled = match current.path.join(DISABLED_MARKER).symlink_metadata() {
        Ok(meta) => {
            ensure!(
                crate::file_access::regular(&meta, false) && meta.len() == 0,
                "Invalid disabled marker"
            );
            false
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => true,
        Err(err) => return Err(err.into()),
    };
    ensure!(
        actual.id() == current.id && actual == current.manifest && enabled == current.enabled,
        "Extension changed on disk. Refresh Extensions and try again."
    );
    Ok(PackageLock { id: current.id.to_ascii_lowercase(), workspace, _package: package })
}

pub(crate) fn toggle(data: &Path, mut current: InstalledExtension) -> Result<Change> {
    let _guard = selected(data, &current, None)?;
    let marker = current.path.join(DISABLED_MARKER);
    let verb = if current.enabled {
        File::create_new(marker)?;
        "Disabled"
    } else {
        fs::remove_file(marker)?;
        "Enabled"
    };
    current.enabled = !current.enabled;
    Ok(Change {
        id: current.id.clone(),
        message: format!("{verb} {}", current.id),
        package: Some(current),
        cleanup_warning: None,
    })
}

pub(crate) fn uninstall(data: &Path, current: &InstalledExtension) -> Result<Change> {
    let _guard = selected(data, current, None)?;
    let cleanup_warning = replace(data, &current.path, None)?;
    Ok(Change {
        id: current.id.clone(),
        message: format!("Uninstalled {} {}", current.id, current.manifest.version),
        package: None,
        cleanup_warning,
    })
}

/// The old directory stays outside the registry until the new package is in
/// place. Never recursively delete a path supplied by a manifest or the UI.
fn replace(data: &Path, dest: &Path, replacement: Option<&Path>) -> Result<Option<PathBuf>> {
    let backup = data.join(format!(
        ".extension-backup-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    fs::create_dir(&backup)?;
    let previous = backup.join("previous");
    if let Err(error) = fs::rename(dest, &previous) {
        let _ = fs::remove_dir(&backup);
        return Err(error).context("Cannot move existing package to backup");
    }
    let commit = match replacement {
        Some(stage) => fs::rename(stage, dest).map_err(anyhow::Error::from),
        None => workspace::forget(data, dest),
    };
    if let Err(error) = commit {
        let action = if replacement.is_some() { "Update" } else { "Uninstall" };
        if !matches!(dest.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
            || fs::rename(&previous, dest).is_err()
        {
            bail!(
                "{action} failed ({error}). Restore the previous package from {}",
                previous.display()
            );
        }
        let _ = fs::remove_dir(&backup);
        return Err(error).with_context(|| format!("{action} failed. Previous version restored"));
    }
    // A locked file may prevent cleanup even after a successful swap. Report
    // that separately so the UI reflects what is actually installed.
    Ok(fs::remove_dir_all(&backup).err().map(|_| backup))
}

pub(super) fn commit(
    data: &Path,
    stage: &Path,
    manifest: ExtensionManifest,
    current: Option<&InstalledExtension>,
) -> Result<Change> {
    let id = manifest.id();
    let registry = data.join("extensions");
    regular_dir(&registry)?;
    let (path, enabled, message, cleanup_warning) = if let Some(old) = current {
        ensure!(old.id.eq_ignore_ascii_case(&id), "Selected extension does not match package");
        ensure!(newer(&manifest.version, &old.manifest.version), "Choose a newer version of {id}");
        let _guard = selected(data, old, None)?;
        if !old.enabled {
            File::create_new(stage.join(DISABLED_MARKER))?;
        }
        let warning = replace(data, &old.path, Some(stage))?;
        (
            old.path.clone(),
            old.enabled,
            format!("Updated {id} from {} to {}", old.manifest.version, manifest.version),
            warning,
        )
    } else {
        let _guard = exclusive(data, &id)?;
        let dest = registry.join(&id);
        let mut existing = ExtensionRegistry::new();
        existing.scan_dir(&registry, ExtensionSource::VsRustium)?;
        ensure!(
            matches!(dest.symlink_metadata(), Err(e) if e.kind()==io::ErrorKind::NotFound)
                && existing.local(&id).is_none(),
            "{id} already exists. Refresh Extensions to check for updates."
        );
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::fs::{open, renameat_with, Mode, OFlags, RenameFlags};
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let source = open(data, flags, Mode::empty())?;
            let target = open(&registry, flags, Mode::empty())?;
            let name = stage.file_name().context("Invalid extension stage")?;
            renameat_with(&source, name, &target, id.as_str(), RenameFlags::NOREPLACE)?;
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        fs::rename(stage, &dest)?;
        (dest, true, format!("Installed {id} {}", manifest.version), None)
    };
    Ok(Change {
        id: id.clone(),
        package: Some(InstalledExtension {
            id,
            path,
            enabled,
            manifest,
            source: ExtensionSource::VsRustium,
        }),
        message,
        cleanup_warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn extension_lock_requires_private_directory_and_single_regular_file() -> Result<()> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let data = tempfile::tempdir()?;
        let open = || lock_file(data.path(), "demo.node", None);
        let locks = data.path().join(".extension-locks");
        let path = locks.join("demo.node.lock");
        assert_eq!(open()?.metadata()?.mode() & 0o777, 0o600);
        assert_eq!(locks.metadata()?.mode() & 0o777, 0o700);
        fs::set_permissions(&locks, fs::Permissions::from_mode(0o755))?;
        assert!(open().is_err());
        fs::set_permissions(&locks, fs::Permissions::from_mode(0o700))?;
        let other = locks.join("other");
        fs::hard_link(&path, &other)?;
        assert!(open().is_err());
        fs::remove_file(&path)?;
        std::os::unix::fs::symlink(other, &path)?;
        assert!(open().is_err());
        fs::remove_file(&path)?;
        rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR)?;
        assert!(open().is_err());
        Ok(())
    }

    #[test]
    fn shared_and_exclusive_guards_unlock_even_with_duplicated_handles() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().join("extensions/demo.node");
        fs::create_dir_all(&path).unwrap();
        let writer = exclusive(data.path(), "demo.node").unwrap();
        let open_writer = writer.0.try_clone().unwrap();
        assert!(lock_for_host(data.path(), &path).is_err());
        drop(writer);
        let reader = lock_for_host(data.path(), &path).unwrap().unwrap();
        let open_reader = reader._package.0.try_clone().unwrap();
        let another = lock_for_host(data.path(), &path).unwrap().unwrap();
        drop(reader);
        assert!(exclusive(data.path(), "demo.node").is_err());
        drop(another);
        let _writer = exclusive(data.path(), "demo.node").unwrap();
        drop((open_writer, open_reader));
    }

    #[test]
    fn failed_swap_restores_previous_version() {
        let data = tempfile::tempdir().unwrap();
        let package = data.path().join("demo.node");
        fs::create_dir(&package).unwrap();
        fs::write(package.join("index.js"), "old code").unwrap();
        let error = replace(data.path(), &package, Some(&data.path().join("missing"))).unwrap_err();
        assert!(error.to_string().contains("Previous version restored"));
        assert_eq!(fs::read_to_string(package.join("index.js")).unwrap(), "old code");
        assert_eq!(fs::read_dir(data.path()).unwrap().count(), 1);
    }

    #[test]
    fn extension_updates_use_semantic_precedence() {
        assert!(newer("0.1.10", "0.1.9"));
        assert!(newer("1.0.0", "1.0.0-rc.3"));
        for version in ["1.0.0", "1.0.0+build", "1.0.0-pre", "0.9.9", "invalid"] {
            assert!(!newer(version, "1.0.0"));
        }
    }
}
