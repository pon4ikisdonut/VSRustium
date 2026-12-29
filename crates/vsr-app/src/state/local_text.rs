//! Read a local text target without following links. The caller first validates
//! its path relative to the project folder. Use the same handle for the load
//! and the baseline used for conflict checks on Save.
use std::io::Read;
use std::path::Path;
use std::time::UNIX_EPOCH;
use vsr_workspace::FileSnapshot;

pub(super) const LIMIT: u64 = 2 * 1024 * 1024;
pub(super) type Loaded = (Vec<u8>, FileSnapshot);

#[cfg(unix)]
fn open(path: &Path) -> Option<std::fs::File> {
    use rustix::fs::{open, openat, statat, AtFlags, FileType, Mode, OFlags};
    use std::path::Component;
    // Pin each directory separately, including the workspace root. Never
    // follow a link swapped in between checking a name and opening the leaf.
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let directory = flags | OFlags::DIRECTORY;
    let mut dir = open("/", directory, Mode::empty()).ok()?;
    for component in path.parent()?.strip_prefix("/").ok()?.components() {
        let Component::Normal(name) = component else { return None };
        dir = openat(&dir, name, directory, Mode::empty()).ok()?;
    }
    let leaf = path.file_name()?;
    let stat = statat(&dir, leaf, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return None;
    }
    let file = openat(dir, leaf, flags | OFlags::NOCTTY, Mode::empty()).ok()?;
    Some(file.into())
}

#[cfg(not(unix))]
fn open(path: &Path) -> Option<std::fs::File> {
    use vsr_workspace::snapshot::{open_regular_nofollow, regular_metadata};
    for p in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if !regular_metadata(&p.symlink_metadata().ok()?, p != path) {
            return None;
        }
    }
    let file = open_regular_nofollow(path).ok()?;
    (path.canonicalize().ok()? == path).then_some(file)
}

pub(super) fn read(path: &Path) -> Option<Loaded> {
    let file = open(path)?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != meta.len()
        || bytes.contains(&0)
        || std::str::from_utf8(&bytes).is_err()
    {
        return None;
    }
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    let snapshot = FileSnapshot::from_bytes(&bytes, mtime);
    Some((bytes, snapshot))
}
