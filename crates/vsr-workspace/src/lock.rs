use crate::error::{Result, WorkspaceError};
use fs2::FileExt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[cfg(windows)]
fn is_lock_contention(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock || matches!(error.raw_os_error(), Some(32) | Some(33))
}

#[cfg(not(windows))]
fn is_lock_contention(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
}

/// RAII exclusive lock guard that retains the locked `File` handle for the entire critical section.
///
/// Dropping this guard releases the OS lock automatically; calling [`FileLockGuard::unlock`]
/// releases it explicitly and surfaces any OS unlock error.
#[derive(Debug)]
pub struct FileLockGuard {
    file: Option<File>,
    lock_path: PathBuf,
}

impl FileLockGuard {
    /// Acquire a blocking exclusive lock on `lock_path`, creating it if needed.
    pub fn lock_exclusive(lock_path: &Path) -> Result<Self> {
        let file = open_lock_file(lock_path)?;
        file.lock_exclusive()
            .map_err(|source| WorkspaceError::IoPath { path: lock_path.to_path_buf(), source })?;
        Ok(Self { file: Some(file), lock_path: lock_path.to_path_buf() })
    }

    /// Attempt a non-blocking exclusive lock on `lock_path`.
    ///
    /// Returns [`WorkspaceError::FileLocked`] specifically when another handle or process already
    /// holds the lock (`ErrorKind::WouldBlock`), distinguishing normal contention from I/O errors.
    pub fn try_lock_exclusive(lock_path: &Path) -> Result<Self> {
        let file = open_lock_file(lock_path)?;
        match file.try_lock_exclusive() {
            Ok(()) => Ok(Self { file: Some(file), lock_path: lock_path.to_path_buf() }),
            Err(err) if is_lock_contention(&err) => {
                Err(WorkspaceError::FileLocked(lock_path.to_path_buf()))
            }
            Err(source) => Err(WorkspaceError::IoPath { path: lock_path.to_path_buf(), source }),
        }
    }

    /// Path to the coordination lock file held by this guard.
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// Explicitly release the lock and propagate any OS error.
    pub fn unlock(mut self) -> Result<()> {
        if let Some(file) = self.file.take() {
            FileExt::unlock(&file).map_err(|source| WorkspaceError::IoPath {
                path: self.lock_path.clone(),
                source,
            })?;
        }
        Ok(())
    }
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = FileExt::unlock(&file);
        }
    }
}

fn open_lock_file(lock_path: &Path) -> Result<File> {
    open_lock(lock_path)
        .map_err(|source| WorkspaceError::IoPath { path: lock_path.to_path_buf(), source })
}

#[cfg(unix)]
fn open_sidecar(dir: &rustix::fd::OwnedFd, name: &std::ffi::OsStr) -> io::Result<File> {
    use rustix::fs::{openat, Mode, OFlags};
    use rustix::io::Errno;

    // Two windows can encounter the same new lock. Establish one creator
    // atomically and open the winner's file relative to the *same* directory
    // handle. Never remove a lock, follow a symlink, or retry flock here.
    let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let existing = || openat(dir, name, flags, Mode::empty());
    let fd = match existing() {
        Err(Errno::NOENT) => {
            let create = flags | OFlags::CREATE | OFlags::EXCL;
            match openat(dir, name, create, Mode::RUSR | Mode::WUSR) {
                // A competing creation has also surfaced as ENOENT on the
                // macOS runner. A missing file on the final open is an error.
                Err(Errno::EXIST | Errno::NOENT) => existing()?,
                result => result?,
            }
        }
        result => result?,
    };
    Ok(fd.into())
}

#[cfg(unix)]
fn open_lock(lock_path: &Path) -> io::Result<File> {
    use rustix::fs::{self as sys, Mode, OFlags};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let flags =
        OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let private = lock_path.parent().filter(|parent| *parent == coordination_dir());
    let file = if let Some(dir) = private {
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)?;
        }
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
        let handle = sys::open(
            dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let metadata = sys::fstat(&handle)?;
        if metadata.st_uid != rustix::process::geteuid().as_raw() || metadata.st_mode & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Lock directory is not private",
            ));
        }
        let name = lock_path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        open_sidecar(&handle, name)?
    } else {
        create_lock_parent(lock_path)?;
        File::from(sys::open(lock_path, flags, Mode::RUSR | Mode::WUSR)?)
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || (private.is_some()
            && (metadata.uid() != rustix::process::geteuid().as_raw() || metadata.nlink() != 1))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Expected a regular lock file"));
    }
    Ok(file)
}

#[cfg(not(unix))]
fn open_lock(lock_path: &Path) -> io::Result<File> {
    create_lock_parent(lock_path)?;
    let file =
        OpenOptions::new().read(true).write(true).create(true).truncate(false).open(lock_path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Expected a regular lock file"));
    }
    Ok(file)
}

fn create_lock_parent(lock_path: &Path) -> io::Result<()> {
    if let Some(parent) = lock_path.parent().filter(|path| !path.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

#[cfg(unix)]
fn coordination_dir() -> PathBuf {
    // These locks coordinate access to the same file even across profiles with
    // different config, data or cache locations.
    let base =
        std::env::home_dir().filter(|home| home.is_absolute()).unwrap_or_else(std::env::temp_dir);
    let uid = rustix::process::geteuid().as_raw();
    base.join(format!(".vsrustium-locks-{uid}"))
}

#[cfg(not(unix))]
fn coordination_dir() -> PathBuf {
    std::env::temp_dir().join("vsrustium-locks")
}

/// Compute a stable sidecar lock-file path for `target`.
///
/// Keeping the coordination lock file separate from `target` ensures atomic temp-file renames
/// replace only the payload file while the lock file inode stays stable across writers.
pub fn coordination_lock_path(target: &Path) -> PathBuf {
    let canonical = fs::canonicalize(target).unwrap_or_else(|_| {
        let abs = if target.is_absolute() {
            target.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(target))
                .unwrap_or_else(|_| target.to_path_buf())
        };
        if let (Some(parent), Some(name)) = (abs.parent(), abs.file_name()) {
            fs::canonicalize(parent).map(|p| p.join(name)).unwrap_or(abs)
        } else {
            abs
        }
    });

    let digest = fnv1a_64_path(&canonical);
    coordination_dir().join(format!("{digest:016x}.lock"))
}

fn fnv1a_64_path(path: &Path) -> u64 {
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes()
    };
    #[cfg(not(unix))]
    let owned = path.to_string_lossy().into_owned();
    #[cfg(not(unix))]
    let bytes = owned.as_bytes();

    crate::snapshot::fnv1a_64_bytes(bytes)
}

/// Atomically write `content` to `path` while holding an exclusive coordination lock for the
/// entire write, sync, permission-copy, and rename cycle.
///
/// If writing or syncing fails, the temporary file is removed and the original target file is left
/// completely intact.
pub fn atomic_write(path: &Path, content: &[u8]) -> Result<()> {
    let lock_path = coordination_lock_path(path);
    let _guard = FileLockGuard::lock_exclusive(&lock_path)?;
    atomic_write_while_locked(path, content)
}

/// Reserves one destination across the editor's conflict check, history capture
/// and atomic replacement. The editor must never wait on another window's lock.
#[derive(Debug)]
pub struct EditorWrite<'a> {
    path: &'a Path,
    _guard: FileLockGuard,
}

impl<'a> EditorWrite<'a> {
    pub fn try_begin(path: &'a Path) -> Result<Self> {
        let guard =
            FileLockGuard::try_lock_exclusive(&coordination_lock_path(path)).map_err(|err| {
                match err {
                    WorkspaceError::FileLocked(_) => WorkspaceError::FileLocked(path.to_owned()),
                    other => other,
                }
            })?;
        Ok(Self { path, _guard: guard })
    }

    /// Bind the new baseline to the bytes we wrote. Reopening the file here
    /// could accidentally accept a newer external edit as our own.
    pub fn commit(self, bytes: &[u8]) -> Result<crate::FileSnapshot> {
        atomic_write_while_locked(self.path, bytes)?;
        Ok(crate::FileSnapshot::written(self.path, bytes))
    }
}

fn create_write_temp(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.write(true).create_new(true).open(path)
}

/// Atomically write `content` to `path`, assuming the caller already holds the appropriate lock.
pub(crate) fn atomic_write_while_locked(path: &Path, content: &[u8]) -> Result<()> {
    let parent =
        path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));

    fs::create_dir_all(parent)
        .map_err(|source| WorkspaceError::IoPath { path: parent.to_path_buf(), source })?;

    let existing_perms = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Some(meta.permissions()),
        Ok(_) => None,
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(source) => return Err(WorkspaceError::IoPath { path: path.to_owned(), source }),
    };
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp_path = parent.join(format!(".{file_name}.{}.vsrtmp", Uuid::new_v4()));

    let temp_error = |source| WorkspaceError::IoPath { path: tmp_path.clone(), source };
    // Only clean up a file we successfully created. Keep it private until
    // all content is written, then restore the destination mode before sync.
    let mut tmp = create_write_temp(&tmp_path).map_err(temp_error)?;
    let write_res = (|| -> Result<()> {
        tmp.write_all(content).map_err(temp_error)?;
        if let Some(perms) = existing_perms {
            tmp.set_permissions(perms).map_err(temp_error)?;
        }
        tmp.sync_all().map_err(temp_error)?;
        drop(tmp);

        fs::rename(&tmp_path, path)
            .map_err(|source| WorkspaceError::IoPath { path: path.to_path_buf(), source })?;

        // Best-effort directory fsync for durability on POSIX filesystems.
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }

    write_res
}

/// Read a file while holding its coordination lock.
pub fn read_file_locked(path: &Path) -> Result<Vec<u8>> {
    let lock_path = coordination_lock_path(path);
    let _guard = FileLockGuard::lock_exclusive(&lock_path)?;
    crate::snapshot::read_regular(path, crate::snapshot::MAX_DOCUMENT_BYTES)
        .map_err(|source| WorkspaceError::IoPath { path: path.to_path_buf(), source })
}

/// Perform a read-modify-write cycle under a single uninterrupted exclusive file lock.
pub fn read_modify_write_locked<F>(path: &Path, mutate: F) -> Result<()>
where
    F: FnOnce(&[u8]) -> Result<Vec<u8>>,
{
    read_modify_write_if_some_locked(path, |existing| mutate(existing).map(Some)).map(|_| ())
}

/// Like [`read_modify_write_locked`], but skips the atomic write when `mutate` returns `Ok(None)`.
pub(crate) fn read_modify_write_if_some_locked<F>(path: &Path, mutate: F) -> Result<bool>
where
    F: FnOnce(&[u8]) -> Result<Option<Vec<u8>>>,
{
    let lock_path = coordination_lock_path(path);
    let _guard = FileLockGuard::lock_exclusive(&lock_path)?;
    let existing = match crate::snapshot::read_regular(path, crate::snapshot::MAX_DOCUMENT_BYTES) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(source) => {
            return Err(WorkspaceError::IoPath { path: path.to_path_buf(), source });
        }
    };
    match mutate(&existing)? {
        Some(updated) => {
            atomic_write_while_locked(path, &updated)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// Create a new file with `content`, failing with [`WorkspaceError::AlreadyExists`] if it exists.
pub fn create_file(path: &Path, content: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|source| WorkspaceError::IoPath { path: parent.to_path_buf(), source })?;
        }
    }
    let lock_path = coordination_lock_path(path);
    let _guard = FileLockGuard::lock_exclusive(&lock_path)?;

    let mut file =
        OpenOptions::new().write(true).create_new(true).open(path).map_err(|source| {
            if source.kind() == io::ErrorKind::AlreadyExists {
                WorkspaceError::AlreadyExists(path.to_path_buf())
            } else {
                WorkspaceError::IoPath { path: path.to_path_buf(), source }
            }
        })?;
    file.write_all(content)
        .map_err(|source| WorkspaceError::IoPath { path: path.to_path_buf(), source })?;
    file.sync_all()
        .map_err(|source| WorkspaceError::IoPath { path: path.to_path_buf(), source })?;
    Ok(())
}

/// Create a directory (including missing parent directories).
pub fn create_dir(path: &Path) -> Result<()> {
    if entry_exists(path)? {
        return Err(WorkspaceError::AlreadyExists(path.to_path_buf()));
    }
    fs::create_dir_all(path)
        .map_err(|source| WorkspaceError::IoPath { path: path.to_path_buf(), source })
}

/// Safely rename a file or directory, refusing to overwrite an existing destination unless
/// `overwrite` is `true`.
pub fn rename_entry(from: &Path, to: &Path, overwrite: bool) -> Result<()> {
    if !entry_exists(from)? {
        return Err(WorkspaceError::NotFound(from.to_path_buf()));
    }
    if !overwrite && entry_exists(to)? {
        return Err(WorkspaceError::AlreadyExists(to.to_path_buf()));
    }
    if let Some(parent) = to.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|source| WorkspaceError::IoPath { path: parent.to_path_buf(), source })?;
        }
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if !overwrite {
        use rustix::fs::{renameat_with, RenameFlags, CWD};
        return renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(|err| {
            if err == rustix::io::Errno::EXIST {
                WorkspaceError::AlreadyExists(to.to_owned())
            } else {
                WorkspaceError::IoPath { path: to.to_owned(), source: err.into() }
            }
        });
    }
    fs::rename(from, to).map_err(|source| WorkspaceError::IoPath { path: to.to_path_buf(), source })
}

fn entry_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(WorkspaceError::IoPath { path: path.to_path_buf(), source }),
    }
}

/// Publish a completed sibling directory in one step. A concurrent creator wins
/// even if its directory is still empty. Never fall back to replacing it.
pub fn publish_directory(from: &Path, to: &Path) -> io::Result<()> {
    let parent = to.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if from.parent() != Some(parent)
        || !crate::snapshot::regular_metadata(&parent.symlink_metadata()?, true)
        || !crate::snapshot::regular_metadata(&from.symlink_metadata()?, true)
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{open, renameat_with, Mode, OFlags, RenameFlags};
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let dir = open(parent, flags, Mode::empty())?;
        let from = from.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let to = to.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        renameat_with(&dir, from, &dir, to, RenameFlags::NOREPLACE)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        match to.symlink_metadata() {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        // Windows cannot move a directory on top of an existing entry.
        fs::rename(from, to)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Exclusive directory rename unavailable"))
    }
}

/// Explicit confirmation required before deleting filesystem entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteConfirmation {
    /// Safety sentinel: refuses to delete anything.
    Unconfirmed,
    /// User explicitly confirmed deletion.
    Confirmed,
}

/// Delete a file or directory only when [`DeleteConfirmation::Confirmed`] is provided.
pub fn delete_entry(path: &Path, confirmation: DeleteConfirmation) -> Result<()> {
    if confirmation != DeleteConfirmation::Confirmed {
        return Err(WorkspaceError::DeleteNotConfirmed(path.to_path_buf()));
    }
    let meta = fs::symlink_metadata(path).map_err(|source| {
        if source.kind() == io::ErrorKind::NotFound {
            WorkspaceError::NotFound(path.to_path_buf())
        } else {
            WorkspaceError::IoPath { path: path.to_path_buf(), source }
        }
    })?;

    delete_entry_kind(path, meta.is_dir(), confirmation)
}

/// A confirmation for a file can never authorize a recursive operation.
pub fn delete_entry_kind(
    path: &Path,
    directory: bool,
    confirmation: DeleteConfirmation,
) -> Result<()> {
    if confirmation != DeleteConfirmation::Confirmed {
        return Err(WorkspaceError::DeleteNotConfirmed(path.to_owned()));
    }
    let _guard = EditorWrite::try_begin(path)?;
    let remove = || -> io::Result<()> {
        let meta = path.symlink_metadata()?;
        if !crate::snapshot::regular_metadata(&meta, directory) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Entry changed. Refresh Explorer",
            ));
        }
        #[cfg(unix)]
        {
            use rustix::fs::{open, Mode, OFlags};
            let parent =
                path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            let dir = open(
                parent,
                OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY,
                Mode::empty(),
            )?;
            let leaf = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
            remove_at(&dir, leaf, directory, 0)
        }
        #[cfg(not(unix))]
        if directory {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        }
    };
    remove().map_err(|source| WorkspaceError::IoPath { path: path.to_owned(), source })
}

#[cfg(unix)]
fn remove_at(
    parent: &rustix::fd::OwnedFd,
    name: &std::ffi::OsStr,
    directory: bool,
    depth: usize,
) -> io::Result<()> {
    use rustix::fs::{openat, statat, unlinkat, AtFlags, Dir, FileType, Mode, OFlags};
    use std::os::unix::ffi::OsStrExt;
    if !directory {
        unlinkat(parent, name, AtFlags::empty())?;
        return Ok(());
    }
    if depth > 256 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Directory nesting too deep"));
    }
    let dir = openat(
        parent,
        name,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY,
        Mode::empty(),
    )?;
    for entry in Dir::read_from(&dir)? {
        let entry = entry?;
        let leaf = entry.file_name().to_bytes();
        if matches!(leaf, b"." | b"..") {
            continue;
        }
        let leaf = std::ffi::OsStr::from_bytes(leaf);
        let stat = statat(&dir, leaf, AtFlags::SYMLINK_NOFOLLOW)?;
        remove_at(
            &dir,
            leaf,
            FileType::from_raw_mode(stat.st_mode) == FileType::Directory,
            depth + 1,
        )?;
    }
    unlinkat(parent, name, AtFlags::REMOVEDIR)?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn atomic_temp_starts_private_and_preserves_existing_modes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let file = create_write_temp(&path).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
        drop(file);
        for mode in [0o600, 0o750] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            atomic_write_while_locked(&path, b"{}").unwrap();
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, mode);
            assert_eq!(fs::read(&path).unwrap(), b"{}");
        }
    }

    #[test]
    fn atomic_replacement_does_not_inherit_link_target_mode() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let link = dir.path().join("link");
        fs::write(&target, b"original").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&target, &link).unwrap();
        atomic_write_while_locked(&link, b"new").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"original");
        assert_eq!(fs::read(&link).unwrap(), b"new");
        assert_eq!(fs::metadata(&link).unwrap().permissions().mode() & 0o077, 0);
    }
}
