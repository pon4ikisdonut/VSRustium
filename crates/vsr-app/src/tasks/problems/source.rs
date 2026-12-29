//! Terminal output is untrusted input. Validate the lexical boundary before
//! filesystem lookups, reject links, and recheck identity on navigation.
use super::super::{variables, Plan};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use vsr_editor::TextBuffer;
use vsr_workspace::{task_matcher::FileLocation, FileSnapshot};

const MAX_FILE: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity(u64, u64);

fn identity(meta: &fs::Metadata) -> Identity {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Identity(meta.dev(), meta.ino())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Identity(0, meta.creation_time())
    }
    #[cfg(not(any(windows, unix)))]
    {
        Identity(
            0,
            meta.created()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs()),
        )
    }
}

fn metadata(path: &Path) -> Option<fs::Metadata> {
    let meta = path.symlink_metadata().ok()?;
    if meta.is_symlink() {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return None;
        }
    }
    Some(meta)
}

#[derive(Clone)]
struct Folder {
    root: PathBuf,
    identity: Identity,
    source: PathBuf,
    saved: PathBuf,
    modified: SystemTime,
}

impl Folder {
    fn valid(&self) -> bool {
        metadata(&self.root).is_some_and(|m| m.is_dir() && identity(&m) == self.identity)
            && self.root.canonicalize().is_ok_and(|real| real == self.root)
            && self.source.canonicalize().is_ok_and(|real| real == self.saved)
            && metadata(&self.saved)
                .is_some_and(|m| m.is_file() && m.modified().ok() == Some(self.modified))
    }
}

pub(super) struct Scope {
    folder: Arc<Folder>,
    cwd: PathBuf,
    started: SystemTime,
}

impl Scope {
    pub fn new(plan: &Plan, step: usize) -> Option<Self> {
        let root = &plan.source.canonical_root;
        #[cfg(windows)]
        if variables::command_path(root).ok()?.starts_with(r"\\") {
            return None;
        }
        let folder = Arc::new(Folder {
            root: root.clone(),
            identity: identity(&metadata(root)?),
            source: plan.source.path.clone(),
            saved: plan.source.canonical_path.clone(),
            modified: metadata(&plan.source.canonical_path)?.modified().ok()?,
        });
        let task = plan.steps.get(step)?;
        let cwd = task.cwd.canonicalize().ok()?;
        if task.container.is_some() || !cwd.starts_with(root) || !folder.valid() {
            return None;
        }
        Some(Self { folder, cwd, started: SystemTime::now() })
    }

    pub fn current(&self, plan: &Plan, step: usize) -> bool {
        self.folder.valid()
            && plan.root.canonicalize().is_ok_and(|root| root == self.folder.root)
            && plan.steps[step].cwd.canonicalize().is_ok_and(|cwd| cwd == self.cwd)
            && plan.steps[step].validate(&plan.source).is_ok()
    }

    pub fn resolve(&self, name: &str, location: FileLocation) -> Option<PathBuf> {
        if name.is_empty() || name.len() > 4096 || name.contains(char::is_control) {
            return None;
        }
        let root = &self.folder.root;
        let file = Path::new(name);
        let (mut path, rest) = if file.is_absolute() {
            if !matches!(location, FileLocation::Auto | FileLocation::Absolute) {
                return None;
            }
            let host = variables::command_path(root).ok()?;
            let rest =
                file.strip_prefix(root).or_else(|_| file.strip_prefix(host.as_ref())).ok()?;
            (root.clone(), rest)
        } else {
            let base = match location {
                FileLocation::Absolute => return None,
                FileLocation::Workspace => root,
                FileLocation::Auto | FileLocation::WorkingDirectory => &self.cwd,
            };
            (base.clone(), file)
        };
        for (index, component) in rest.components().enumerate() {
            if index >= 64 {
                return None;
            }
            match component {
                Component::CurDir => continue,
                Component::ParentDir if path != *root => {
                    path.pop();
                }
                Component::Normal(text) => {
                    let text = text.to_str()?;
                    if text.contains([':', '\\']) || text.eq_ignore_ascii_case(".git") {
                        return None;
                    }
                    #[cfg(windows)]
                    if text.ends_with(['.', ' ']) || reserved(text) {
                        return None;
                    }
                    path.push(text);
                    metadata(&path)?;
                }
                _ => return None,
            }
        }
        if path == *root || !path.starts_with(root) || path.canonicalize().ok()? != path {
            return None;
        }
        Some(path)
    }

    pub fn load(&self, path: &Path, budget: &mut u64) -> Option<(Stamp, TextBuffer)> {
        let meta = metadata(path)?;
        if !meta.is_file() || meta.len() > MAX_FILE || meta.modified().ok()? > self.started {
            return None;
        }
        *budget = budget.checked_sub(meta.len())?;
        let mut data = Vec::with_capacity(meta.len() as usize);
        let file = fs::File::open(path).ok()?;
        if identity(&file.metadata().ok()?) != identity(&meta) {
            return None;
        }
        file.take(meta.len() + 1).read_to_end(&mut data).ok()?;
        if data.len() as u64 != meta.len() || data.contains(&0) {
            return None;
        }
        let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
        let stamp = Stamp {
            folder: self.folder.clone(),
            identity: identity(&meta),
            snapshot: FileSnapshot::from_bytes(&data, mtime),
        };
        let text = std::str::from_utf8(&data).ok()?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        stamp.current(path).then(|| (stamp, TextBuffer::from_text(text)))
    }
}

#[cfg(windows)]
fn reserved(name: &str) -> bool {
    let base = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|prefix| {
            base.strip_prefix(prefix)
                .is_some_and(|number| number.len() == 1 && number.as_bytes()[0].is_ascii_digit())
        })
}

#[derive(Clone)]
pub(super) struct Stamp {
    folder: Arc<Folder>,
    identity: Identity,
    pub snapshot: FileSnapshot,
}

impl Stamp {
    pub(super) fn same_capture(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.folder, &other.folder)
            && self.identity == other.identity
            && self.snapshot == other.snapshot
    }

    pub fn root(&self) -> &Path {
        &self.folder.root
    }

    pub fn source(&self) -> &Path {
        &self.folder.source
    }

    pub fn current(&self, path: &Path) -> bool {
        self.folder.valid()
            && path.starts_with(&self.folder.root)
            && path.canonicalize().is_ok_and(|real| real == path)
            && metadata(path).is_some_and(|meta| {
                meta.is_file()
                    && identity(&meta) == self.identity
                    && meta.len() == self.snapshot.size
                    && meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .is_some_and(|time| time.as_nanos() == self.snapshot.mtime_unix_nanos)
            })
    }
}
