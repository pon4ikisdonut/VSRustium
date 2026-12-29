use std::{
    io::{self, Read},
    path::Path,
};

/// Maximum size of a settings or keybindings document, including comments.
pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Read a settings or keybindings document without following a final symlink.
pub fn read_config(path: &Path) -> io::Result<String> {
    read_limited(path, MAX_CONFIG_BYTES)
}

pub(crate) fn read_limited(path: &Path, limit: u64) -> io::Result<String> {
    let file = vsr_workspace::snapshot::open_regular_nofollow(path)?;
    let too_large = || {
        io::Error::new(io::ErrorKind::InvalidData, format!("Configuration exceeds {limit} bytes"))
    };
    if file.metadata()?.len() > limit {
        return Err(too_large());
    }
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(too_large());
    }
    Ok(text)
}

pub(crate) fn optional(path: &Path) -> vsr_core::Result<Option<String>> {
    match read_config(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(vsr_core::VsrError::io_path(path, err)),
    }
}
