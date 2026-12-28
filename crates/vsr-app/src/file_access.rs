//! Shared checks for local package files and profile storage.
use std::fs::Metadata;
use std::io;

pub(crate) use vsr_workspace::snapshot::{
    open_regular_nofollow as open_regular, regular_metadata as regular,
};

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
