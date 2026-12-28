//! Only the profile owns this data. A launch configuration, workspace setting
//! or project-side file can never supply breakpoint expressions.
use super::{
    catalog::{Entry, Recovery},
    Breakpoint, Breakpoints, Mode, VsrAppState,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use tempfile::NamedTempFile;
use vsr_workspace::{FileLockGuard, FileSnapshot};

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_FILES: usize = 256;
const MAX_ROWS: usize = 4096;
pub(super) const MAX_SOURCE: u64 = 8 * 1024 * 1024;
type Loaded = (BTreeMap<PathBuf, Entry>, Option<[u8; 32]>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Scope {
    roots: Vec<PathBuf>,
    profile: PathBuf,
    key: String,
}

impl Scope {
    pub fn capture(state: &VsrAppState) -> Result<Option<Self>> {
        let mut roots = state.roots();
        if roots.is_empty() || roots.iter().any(|p| state.remote.contains_path(p)) {
            return Ok(None);
        }
        roots.sort();
        let workspace = state.workspace_file.as_ref();
        let mut hash = Sha256::new();
        hash.update([u8::from(workspace.is_some())]);
        for path in workspace.into_iter().chain(&roots) {
            ensure!(path.is_absolute() && path.canonicalize()? == *path, "Workspace path changed");
            let bytes = path.as_os_str().as_encoded_bytes();
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
        let data = &state.paths.data_dir;
        ensure!(
            data.is_absolute() && regular(&fs::symlink_metadata(data)?, true),
            "Invalid profile"
        );
        let profile = data.canonicalize()?.join("breakpoints-v1");
        ensure!(
            !roots.iter().any(|r| profile.starts_with(r) || r.starts_with(&profile)),
            "Keep the profile outside project folders"
        );
        Ok(Some(Self { roots, profile, key: format!("{:x}", hash.finalize()) }))
    }

    pub fn file(&self) -> PathBuf {
        self.profile.join(format!("{}.json", self.key))
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path != root && path.starts_with(root))
    }

    fn directory(&self, create: bool) -> Result<bool> {
        let parent = self.profile.parent().context("Missing profile")?;
        ensure!(parent.canonicalize()? == parent, "Profile directory changed");
        if create {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            if let Err(err) = builder.create(&self.profile) {
                if err.kind() != ErrorKind::AlreadyExists {
                    return Err(err.into());
                }
            }
        }
        let meta = match fs::symlink_metadata(&self.profile) {
            Err(err) if err.kind() == ErrorKind::NotFound && !create => return Ok(false),
            other => other?,
        };
        ensure!(
            regular(&meta, true) && self.profile.canonicalize()? == self.profile,
            "Linked breakpoint directory"
        );
        private(&meta)?;
        Ok(true)
    }

    fn read(&self) -> Result<Option<Vec<u8>>> {
        if !self.directory(false)? {
            return Ok(None);
        }
        let path = self.file();
        let meta = match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        private(&meta)?;
        ensure!(
            regular(&meta, false) && meta.len() <= MAX_BYTES && path.canonicalize()? == path,
            "Invalid breakpoint file"
        );
        let mut bytes = Vec::new();
        File::open(&path)?.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 == meta.len(), "Breakpoint file changed");
        Ok(Some(bytes))
    }

    pub fn load(&self) -> Result<Loaded> {
        let Some(bytes) = self.read()? else { return Ok((BTreeMap::new(), None)) };
        let saved: Saved = serde_json::from_slice(&bytes)?;
        ensure!(
            saved.version == 1 && saved.scope == self.key && saved.files.len() <= MAX_FILES,
            "Unknown breakpoint data"
        );
        let mut files = BTreeMap::new();
        let mut total = 0;
        for item in saved.files {
            let root = self.roots.get(item.root).context("Unknown folder")?;
            ensure!(relative(&item.path) && item.snapshot.size <= MAX_SOURCE, "Invalid source");
            let path = item.path.split('/').fold(root.clone(), |base, part| base.join(part));
            total += item.points.len() + item.recovery.as_ref().map_or(0, |r| r.points.len());
            ensure!(
                total <= MAX_ROWS && (!item.points.is_empty() || item.recovery.is_some()),
                "Invalid row count"
            );
            let mut entry = Entry::loaded(item.snapshot, unpack(item.points)?);
            if let Some(draft) = item.recovery {
                let points = unpack(draft.points)?;
                let mut live = BTreeSet::new();
                let mut disk = BTreeSet::new();
                ensure!(draft.links.len() <= points.len(), "Invalid row links");
                for &(from, to) in &draft.links {
                    ensure!(
                        live.insert(from)
                            && disk.insert(to)
                            && points.contains(&from)
                            && points.get(from) == entry.points.get(to),
                        "Invalid row link"
                    );
                }
                entry.recovery =
                    Some(Recovery { digest: draft.digest, points, links: draft.links });
            }
            ensure!(files.insert(path, entry).is_none(), "Duplicate source");
        }
        Ok((files, Some(Sha256::digest(bytes).into())))
    }

    pub fn save(
        &self,
        files: &BTreeMap<PathBuf, Entry>,
        expected: Option<[u8; 32]>,
    ) -> Result<[u8; 32]> {
        ensure!(files.len() <= MAX_FILES, "Too many files");
        let mut saved = Saved { version: 1, scope: self.key.clone(), files: Vec::new() };
        let mut total = 0;
        for (path, entry) in files {
            let (root, name) = self
                .roots
                .iter()
                .enumerate()
                .find_map(|(i, r)| path.strip_prefix(r).ok().and_then(Path::to_str).map(|s| (i, s)))
                .context("Unknown source")?;
            #[cfg(windows)]
            let name = name.replace('\\', "/");
            #[cfg(not(windows))]
            let name = name.to_owned();
            ensure!(relative(&name), "Invalid source");
            total += entry.points.len() + entry.recovery.as_ref().map_or(0, |r| r.points.len());
            ensure!(total <= MAX_ROWS, "Too many breakpoints");
            let recovery = entry.recovery.as_ref().map(|r| SavedDraft {
                digest: r.digest,
                points: pack(&r.points),
                links: r.links.clone(),
            });
            saved.files.push(SavedFile {
                root,
                path: name,
                snapshot: entry.snapshot,
                points: pack(&entry.points),
                recovery,
            });
        }
        let bytes = serde_json::to_vec(&saved)?;
        ensure!(bytes.len() as u64 <= MAX_BYTES, "Breakpoint data exceeds 1 MiB");
        self.directory(true)?;
        let path = self.file();
        let lock = path.with_extension("lock");
        match fs::symlink_metadata(&lock) {
            Ok(meta) => ensure!(regular(&meta, false), "Invalid breakpoint lock"),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        let _lock = FileLockGuard::try_lock_exclusive(&lock)?;
        let actual = self.read()?.map(|data| <[u8; 32]>::from(Sha256::digest(data)));
        ensure!(actual == expected, "Another window changed the saved breakpoints");
        let revision = Sha256::digest(&bytes).into();
        if Some(revision) != actual {
            let mut file = NamedTempFile::new_in(&self.profile)?;
            file.write_all(&bytes)?;
            file.as_file().sync_all()?;
            if actual.is_some() {
                file.persist(path).map_err(|e| e.error)?;
            } else {
                file.persist_noclobber(path).map_err(|e| e.error)?;
            }
        }
        Ok(revision)
    }
}

fn private(_meta: &Metadata) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            _meta.mode() & 0o077 == 0 && (_meta.is_dir() || _meta.nlink() == 1),
            "Breakpoint data must be private"
        );
    }
    Ok(())
}

pub(super) fn regular(meta: &Metadata, dir: bool) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if dir {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

fn relative(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['\\', ':'])
        && !name.chars().any(char::is_control)
        && name.split('/').all(|s| !matches!(s, "" | "." | ".."))
        && Path::new(name).components().all(|c| matches!(c, Component::Normal(_)))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    version: u8,
    scope: String,
    files: Vec<SavedFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedFile {
    root: usize,
    path: String,
    snapshot: FileSnapshot,
    points: Vec<Row>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery: Option<SavedDraft>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedDraft {
    digest: [u8; 32],
    points: Vec<Row>,
    // Internal offsets in the editor's zero-based undo history.
    links: Vec<(usize, usize)>,
}

#[derive(Serialize, Deserialize)]
enum Kind {
    Line,
    Condition(String),
    Log(String),
    Hit(u32),
}

type Row = (usize, Kind);

fn pack(points: &Breakpoints) -> Vec<Row> {
    points
        .entries()
        .map(|(line, point)| {
            let value = match point {
                Breakpoint::Line => Kind::Line,
                Breakpoint::HitCount(n) => Kind::Hit(n.get()),
                Breakpoint::Condition(text) | Breakpoint::PendingCondition(text) => {
                    Kind::Condition(text.clone())
                }
                Breakpoint::Log(text) | Breakpoint::PendingLog(text) => Kind::Log(text.clone()),
            };
            (line + 1, value)
        })
        .collect()
}

fn unpack(rows: Vec<Row>) -> Result<Breakpoints> {
    ensure!(rows.len() <= MAX_ROWS, "Too many breakpoints");
    let mut points = Breakpoints::default();
    for (line, kind) in rows {
        ensure!(
            (1..=MAX_SOURCE as usize + 1).contains(&line) && !points.contains(&(line - 1)),
            "Invalid breakpoint line"
        );
        let point = match kind {
            Kind::Line => Breakpoint::Line,
            Kind::Hit(n) => Mode::HitCount.validate(&n.to_string()).map_err(anyhow::Error::msg)?,
            Kind::Condition(text) => {
                Mode::Expression.validate(&text).map_err(anyhow::Error::msg)?;
                Breakpoint::PendingCondition(text)
            }
            Kind::Log(text) => {
                Mode::Log.validate(&text).map_err(anyhow::Error::msg)?;
                Breakpoint::PendingLog(text)
            }
        };
        points.set(line - 1, point);
    }
    Ok(points)
}
