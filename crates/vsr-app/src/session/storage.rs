//! A checkpoint is sensitive user data. Only read from private regular files,
//! and never create a checkpoint too large for the next launch to restore.
use crate::file_access::{open_regular, private, regular};
use anyhow::{ensure, Result};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

pub(super) const MAX_SESSION_BYTES: u64 = 64 * 1024 * 1024;

pub(super) fn directory(path: &Path) -> Result<()> {
    let dir = path.parent().expect("session directory");
    let data = dir.parent().expect("profile data");
    let meta = fs::symlink_metadata(dir)?;
    ensure!(
        regular(&fs::symlink_metadata(data)?, true)
            && regular(&meta, true)
            && dir.canonicalize()? == data.canonicalize()?.join("sessions-v1"),
        "Invalid session directory"
    );
    private(&meta)?;
    Ok(())
}

pub(super) fn validate(path: &Path) -> Result<bool> {
    directory(path)?;
    let meta = match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        other => other?,
    };
    ensure!(regular(&meta, false), "Invalid session file");
    private(&meta)?;
    ensure!(meta.len() <= MAX_SESSION_BYTES, "Session exceeds 64 MiB");
    Ok(true)
}

pub(super) fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    if !validate(path)? {
        return Ok(None);
    }
    let file = open_regular(path)?;
    let meta = file.metadata()?;
    private(&meta)?;
    ensure!(meta.len() <= MAX_SESSION_BYTES, "Session exceeds 64 MiB");
    let mut bytes = Vec::new();
    file.take(MAX_SESSION_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == meta.len(), "Session changed while reading");
    Ok(Some(bytes))
}

// Preserve the validated bytes, not a second path lookup or a hard link
// that would invalidate the live checkpoint's single-owner check.
pub(super) fn preserve(path: &Path, bytes: &[u8], suffix: &str) -> Result<PathBuf> {
    directory(path)?;
    let mut copy = tempfile::Builder::new()
        .prefix(path.file_stem().unwrap())
        .suffix(suffix)
        .tempfile_in(path.parent().unwrap())?;
    copy.write_all(bytes)?;
    copy.as_file().sync_all()?;
    Ok(copy.keep()?.1)
}
