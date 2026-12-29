//! Shared checks for local package files and profile storage.
use anyhow::ensure;
use std::fs::{File, Metadata};
use std::io;
use std::path::Path;

pub(crate) use vsr_workspace::snapshot::{
    open_regular_nofollow as open_regular, regular_metadata as regular,
};

// A rename can preserve the canonical path and byte length while the worker
// keeps reading the old file. Check both the handle and the current name.
pub(crate) fn verify_file(path: &Path, before: &Metadata, file: &File) -> anyhow::Result<()> {
    const CHANGED: &str = "File changed during validation";
    for meta in [file.metadata()?, path.symlink_metadata()?] {
        ensure!(
            regular(&meta, false)
                && meta.len() == before.len()
                && meta.modified()? == before.modified()?,
            CHANGED
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(meta.dev() == before.dev() && meta.ino() == before.ino(), CHANGED);
        }
        #[cfg(windows)]
        ensure!(meta.created()? == before.created()?, CHANGED);
    }
    #[cfg(windows)]
    {
        // Stable Metadata lacks the volume and file index exposed by handles.
        let id = |file: &File| -> std::io::Result<_> {
            let info = winapi_util::file::information(file)?;
            Ok((info.volume_serial_number(), info.file_index()))
        };
        ensure!(id(file)? == id(&open_regular(path)?)?, CHANGED);
    }
    ensure!(path.canonicalize()? == path, CHANGED);
    Ok(())
}

pub(crate) fn private(_meta: &Metadata) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if _meta.uid() != rustix::process::geteuid().as_raw()
            || _meta.mode() & 0o077 != 0
            || (!_meta.is_dir() && _meta.nlink() != 1)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Profile data must be private",
            ));
        }
    }
    Ok(())
}
