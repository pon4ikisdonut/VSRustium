use crate::error::{Result, WorkspaceError};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::Path;
use std::time::UNIX_EPOCH;

/// Check the file type using metadata from a handle or `symlink_metadata`.
/// On Windows a reparse point can otherwise look like a file or directory.
pub fn regular_metadata(meta: &fs::Metadata, directory: bool) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

/// Open a regular file without following a link in its final component.
/// On Unix also pin the containing directory so a swapped settings directory
/// cannot redirect the open. Nonblocking mode avoids waiting on a FIFO.
pub fn open_regular_nofollow(path: &Path) -> io::Result<fs::File> {
    if !regular_metadata(&path.symlink_metadata()?, false) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Expected a regular file"));
    }
    #[cfg(unix)]
    let file = {
        use rustix::fs::{open, openat, Mode, OFlags};
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let dir = open(parent, flags | OFlags::DIRECTORY, Mode::empty())?;
        fs::File::from(openat(dir, name, flags | OFlags::NONBLOCK, Mode::empty())?)
    };
    #[cfg(not(unix))]
    let file = {
        let mut options = fs::OpenOptions::new();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        options.read(true).open(path)?
    };
    if !regular_metadata(&file.metadata()?, false) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Expected a regular file"));
    }
    Ok(file)
}

/// Files above this size skip content hashing in [`check_external_modification`] and compare
/// `(mtime_unix_nanos, size)` only.
const MAX_HASH_BYTES: u64 = 16 * 1024 * 1024;

/// Fingerprint of a file on disk used to detect external modifications before saving or reloading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSnapshot {
    /// Last modification timestamp as nanoseconds since the Unix epoch (0 if unavailable).
    pub mtime_unix_nanos: u128,
    /// File length in bytes.
    pub size: u64,
    /// Deterministic FNV-1a 64-bit hash of the file bytes (`0` when skipped for huge files).
    pub fnv1a_hash: u64,
}

/// Outcome of comparing the live file on disk against a previously captured [`FileSnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalChangeStatus {
    /// File content matches the captured snapshot.
    Unchanged,
    /// File was modified externally; carries the fresh snapshot.
    Modified(FileSnapshot),
    /// File no longer exists on disk.
    Deleted,
}

impl FileSnapshot {
    /// Compare two baselines taken from the bytes read on the same handles
    /// as their metadata. A timestamp-only touch of a hashed file is harmless.
    pub(crate) fn same_contents(&self, other: &Self) -> bool {
        self.size == other.size
            && if self.size <= MAX_HASH_BYTES {
                self.fnv1a_hash == other.fnv1a_hash
            } else {
                self.mtime_unix_nanos == other.mtime_unix_nanos
            }
    }

    /// Use the same handle and bytes for the editor and its conflict baseline.
    /// A replacement between reading the document and recording the snapshot
    /// must not cause the newer contents to be considered already loaded.
    pub fn read(path: &Path) -> Result<(Vec<u8>, Self)> {
        use std::io::Read;
        let mut file = fs::File::open(path).map_err(|e| map_io_err(path, e))?;
        let meta = file.metadata().map_err(|e| map_io_err(path, e))?;
        let mtime_unix_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let mut bytes = Vec::with_capacity(meta.len().min(MAX_HASH_BYTES) as usize);
        file.read_to_end(&mut bytes).map_err(|e| map_io_err(path, e))?;
        let snapshot = Self::baseline(&bytes, mtime_unix_nanos);
        Ok((bytes, snapshot))
    }

    /// Compute a snapshot from already-loaded bytes and an explicit timestamp.
    pub fn from_bytes(bytes: &[u8], mtime_unix_nanos: u128) -> Self {
        Self { mtime_unix_nanos, size: bytes.len() as u64, fnv1a_hash: fnv1a_64_bytes(bytes) }
    }

    pub(crate) fn written(path: &Path, bytes: &[u8]) -> Self {
        let mtime_unix_nanos = fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        Self::baseline(bytes, mtime_unix_nanos)
    }

    fn baseline(bytes: &[u8], mtime_unix_nanos: u128) -> Self {
        let size = bytes.len() as u64;
        let fnv1a_hash = if size <= MAX_HASH_BYTES { fnv1a_64_bytes(bytes) } else { 0 };
        Self { mtime_unix_nanos, size, fnv1a_hash }
    }

    /// Capture the current snapshot of `path` on disk.
    pub fn capture(path: &Path) -> Result<Self> {
        let meta = fs::metadata(path).map_err(|source| map_io_err(path, source))?;
        let size = meta.len();
        let mtime_unix_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());

        let fnv1a_hash = if size <= MAX_HASH_BYTES {
            let bytes = fs::read(path).map_err(|source| map_io_err(path, source))?;
            fnv1a_64_bytes(&bytes)
        } else {
            0
        };

        Ok(Self { mtime_unix_nanos, size, fnv1a_hash })
    }
}

/// Check whether `path` has been modified or deleted externally relative to `snapshot`.
///
/// For files up to 16 MiB, compares content hashes so:
/// - A `touch` or identical rewrite is accurately reported as [`ExternalChangeStatus::Unchanged`].
/// - Fast same-length edits within the same filesystem mtime tick are never missed.
pub fn check_external_modification(
    path: &Path,
    snapshot: &FileSnapshot,
) -> Result<ExternalChangeStatus> {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(ExternalChangeStatus::Deleted);
        }
        Err(source) => return Err(map_io_err(path, source)),
    };

    let size = meta.len();
    let mtime_unix_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());

    if size <= MAX_HASH_BYTES {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Ok(ExternalChangeStatus::Deleted);
            }
            Err(source) => return Err(map_io_err(path, source)),
        };
        let hash = fnv1a_64_bytes(&bytes);
        if size == snapshot.size && hash == snapshot.fnv1a_hash {
            return Ok(ExternalChangeStatus::Unchanged);
        }
        return Ok(ExternalChangeStatus::Modified(FileSnapshot {
            mtime_unix_nanos,
            size,
            fnv1a_hash: hash,
        }));
    }

    if size == snapshot.size && mtime_unix_nanos == snapshot.mtime_unix_nanos {
        Ok(ExternalChangeStatus::Unchanged)
    } else {
        Ok(ExternalChangeStatus::Modified(FileSnapshot { mtime_unix_nanos, size, fnv1a_hash: 0 }))
    }
}

fn map_io_err(path: &Path, source: io::Error) -> WorkspaceError {
    if source.kind() == io::ErrorKind::NotFound {
        WorkspaceError::NotFound(path.to_path_buf())
    } else {
        WorkspaceError::IoPath { path: path.to_path_buf(), source }
    }
}

/// Deterministic FNV-1a 64-bit hash used for snapshots and lock-file naming.
pub(crate) fn fnv1a_64_bytes(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}
