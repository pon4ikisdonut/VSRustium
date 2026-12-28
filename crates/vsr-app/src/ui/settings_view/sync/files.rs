//! Bound all reads and recheck both the selected path and its resolved target.
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use vsr_workspace::EditorWrite;

fn regular(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false; // FILE_ATTRIBUTE_REPARSE_POINT
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return false;
        }
    }
    meta.is_file() && !meta.is_symlink()
}

// Keep incomplete bytes out of the selected path. A sync provider can
// create a file even while this window holds the VSRustium lock.
fn create(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> Result<()> {
    let mut pending = NamedTempFile::new_in(path.parent().context("Choose a folder.")?)?;
    write(pending.as_file_mut())?;
    pending.as_file().sync_all()?;
    pending.persist_noclobber(path).map_err(|err| err.error)?;
    Ok(())
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub requested: PathBuf,
    pub path: PathBuf,
    // Never keep a second copy of the user's full settings in the sync panel.
    digest: Option<[u8; 32]>,
}

impl Snapshot {
    pub fn read(requested: &Path, limit: u64) -> Result<(Self, Option<Vec<u8>>)> {
        ensure!(requested.is_absolute(), "Choose an absolute file path.");
        let dir = requested.parent().context("Choose a folder.")?.canonicalize()?;
        let mut path = dir.join(requested.file_name().context("Choose a file name.")?);
        let bytes = match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            result => {
                let meta = result?;
                ensure!(
                    regular(&meta) && meta.len() <= limit,
                    "Choose a regular local file no larger than {} KiB. Links are unsupported.",
                    limit / 1024
                );
                let file = vsr_workspace::snapshot::open_regular_nofollow(&path)?;
                path = path.canonicalize()?;
                ensure!(path.parent() == Some(dir.as_path()), "The selected folder changed.");
                ensure!(regular(&file.metadata()?), "The selected file changed.");
                let mut data = Vec::new();
                file.take(limit + 1).read_to_end(&mut data)?;
                ensure!(data.len() as u64 == meta.len(), "File changed while reading.");
                Some(data)
            }
        };
        let digest = bytes.as_deref().map(|bytes| Sha256::digest(bytes).into());
        Ok((Self { requested: requested.to_owned(), path, digest }, bytes))
    }

    pub fn new_file(&self) -> bool {
        self.digest.is_none()
    }

    pub fn commit(&self, writer: EditorWrite<'_>, bytes: &[u8]) -> Result<()> {
        if self.new_file() {
            create(&self.path, |file| file.write_all(bytes))?;
        } else {
            writer.commit(bytes)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_files_never_publish_partial_data_or_replace_a_racing_writer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("new.vsrustium-settings.json");
        let failure = create(&path, |pending| {
            pending.write_all(b"partial")?;
            assert!(!path.exists());
            Err(io::Error::other("injected write failure"))
        });
        assert!(failure.is_err());
        assert!(!path.exists());
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        let collision = create(&path, |pending| {
            pending.write_all(b"ours")?;
            fs::write(&path, b"theirs")
        });
        assert!(collision.is_err());
        assert_eq!(fs::read(&path)?, b"theirs");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
