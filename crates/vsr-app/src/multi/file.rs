//! Bind the JSONC source to the roots opened by this window before editing it.

use super::{add, layout::Layout, Folders, SavedFolders};
use crate::folder_settings::{read_workspace, validate_workspace_size};
use crate::tasks::variables::{command_path, relative};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

const FOLDERS_CHANGED: &str = "Workspace folders changed on disk. Reopen the workspace first.";
const NEW_WORKSPACE: &str = "{\n    \"folders\": []\n}";

fn parse(source: &str) -> Result<(Value, Vec<Value>, Layout<'_>)> {
    let mut document = vsr_config::parse_jsonc_value(source)?;
    let member = document.get_mut("folders").context("Missing workspace folders")?;
    let Value::Array(entries) = member.take() else {
        anyhow::bail!("Expected folders array");
    };
    let layout = Layout::parse(source, entries.len())?;
    Ok((document, entries, layout))
}

fn local_path(path: &str) -> bool {
    if path.trim().is_empty() || path.contains('\0') {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let local = Path::new(path);
        if let Some(Component::Prefix(prefix)) = local.components().next() {
            return local.is_absolute()
                && matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_));
        }
    }
    if path.starts_with("//") || path.starts_with(r"\\") {
        return false;
    }
    // Reject URI schemes before trying to resolve a remote path as a directory.
    !path.split_once(':').is_some_and(|(scheme, _)| {
        scheme.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    })
}

fn resolve(base: &Path, entries: &[Value]) -> Result<Folders> {
    ensure!(!entries.is_empty(), "Workspace has no folders");
    let mut folders = Vec::with_capacity(entries.len());
    for entry in entries {
        let dir = entry["path"]
            .as_str()
            .filter(|path| local_path(path) && entry.get("uri").is_none())
            .context("Only local folder paths are supported")?;
        let name = entry
            .get("name")
            .map(|v| v.as_str().context("Expected a workspace folder name"))
            .transpose()?;
        add(&mut folders, &base.join(dir), name)?;
    }
    Ok(folders)
}

pub(crate) fn read(path: &Path) -> Result<(Folders, SavedFolders)> {
    // Reject links before canonicalization would hide the final component.
    let source = read_workspace(path)?;
    let path = path.canonicalize()?;
    let (_, entries, _) = parse(&source)?;
    let folders = resolve(path.parent().context("Missing workspace directory")?, &entries)?;
    let originals = folders.iter().map(|(root, _)| root.clone()).zip(entries).collect();
    Ok((folders, originals))
}

fn folder_path(base: &Path, folder: &Path) -> Result<String> {
    let rel = relative(base, folder);
    let path = command_path(&rel).map_err(anyhow::Error::msg)?.into_owned();
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    // On Unix a literal first component can contain a colon. Make the relative
    // spelling unambiguous even for a directory named e.g. "test:fixtures".
    if rel.is_relative() && !local_path(&path) {
        return Ok(format!("./{path}"));
    }
    Ok(path)
}

fn prepare(
    source: &str,
    original_base: Option<&Path>,
    base: &Path,
    saved: &[(PathBuf, Value)],
    active: &[(PathBuf, String)],
) -> Result<(String, Vec<Value>)> {
    let (other, old, layout) = parse(source)?;
    // Reject semantic changes before resolving any newly supplied path. Allow
    // formatting changes and edits to settings, tasks and other top-level keys.
    ensure!(old.iter().eq(saved.iter().map(|(_, value)| value)), FOLDERS_CHANGED);
    let roots = match original_base {
        Some(dir) => resolve(dir, &old)?,
        None => Vec::new(),
    };
    ensure!(
        roots.iter().map(|(path, _)| path).eq(saved.iter().map(|(path, _)| path)),
        FOLDERS_CHANGED
    );
    let mut indices: HashMap<_, _> =
        roots.iter().enumerate().map(|(i, (path, _))| (path.as_path(), i)).collect();
    let mut next = Vec::with_capacity(active.len());
    let mut origins = Vec::with_capacity(active.len());
    for (path, name) in active {
        let origin = indices.remove(path.as_path());
        let mut entry = origin.map(|i| old[i].clone()).unwrap_or_else(|| json!({}));
        if origin.is_none()
            || (original_base != Some(base)
                && entry["path"].as_str().is_some_and(|s| Path::new(s).is_relative()))
        {
            entry["path"] = Value::String(folder_path(base, path)?);
        }
        if origin.is_none_or(|i| &roots[i].1 != name) {
            entry["name"] = Value::String(name.clone());
        }
        origins.push(origin);
        next.push(entry);
    }

    let text = layout.render(&old, &next, &origins)?;
    let (outer, actual, _) = parse(&text)?;
    ensure!(outer == other && actual == next, "Cannot safely edit workspace folders");
    Ok((text, next))
}

// Canonicalize the parent to match the text editor's path and lock, but
// do not follow a final symlink introduced by a Save As destination.
pub(super) fn destination_path(path: &Path) -> Result<PathBuf> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = path.file_name().context("Choose a workspace filename.")?;
    let target = parent.canonicalize()?.join(name);
    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            ensure!(meta.is_file(), "Choose a regular workspace file.");
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(meta.file_attributes() & 0x400 == 0, "Choose a regular workspace file.");
            }
            Ok(target.canonicalize()?)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(target),
        Err(err) => Err(err.into()),
    }
}

fn destination(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

pub(super) fn save(
    path: &Path,
    file: Option<&Path>,
    saved: &[(PathBuf, Value)],
    active: &[(PathBuf, String)],
) -> Result<SavedFolders> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let base = parent.canonicalize()?;
    let target = destination_path(path)?;
    let source = match file {
        Some(file) => {
            ensure!(file.canonicalize()? == file, "Workspace file moved. Reopen it first.");
            read_workspace(file)?
        }
        None => NEW_WORKSPACE.to_owned(),
    };
    let same = file == Some(path);
    let expected = if same { None } else { destination(path)? };
    let (text, entries) = prepare(&source, file.and_then(Path::parent), &base, saved, active)?;

    validate_workspace_size(&text)?;

    // Validate the generated paths against the requested order and identity,
    // including cases where a directory disappeared or a link was retargeted.
    let write = vsr_workspace::EditorWrite::try_begin(&target)?;
    ensure!(destination_path(path)? == target, "Workspace destination changed on disk");
    ensure!(resolve(&base, &entries)?.as_slice() == active, "Workspace folder paths changed");
    // Recheck the exact source and destination under the destination lock.
    // A newly created empty file also counts as a conflicting Save As.
    if let Some(file) = file {
        ensure!(
            file.canonicalize()? == file && read_workspace(file)? == source,
            "Workspace changed on disk"
        );
    }
    if !same {
        ensure!(
            parent.canonicalize()? == base && destination(path)? == expected,
            "Workspace destination changed on disk"
        );
    }
    write.commit(text.as_bytes())?;
    Ok(active.iter().map(|(root, _)| root.clone()).zip(entries).collect())
}
