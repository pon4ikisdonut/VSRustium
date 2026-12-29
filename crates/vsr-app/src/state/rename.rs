//! Explorer creates and deletes check the selected folder and remote mount.
//! Renames move a disk entry and rebind its open editors in place.
//! Keep the original disk baselines. A rename never saves a dirty document.

use super::{TabContent, VsrAppState};
use anyhow::{bail, ensure, Context, Result};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use vsr_core::LanguageId;
use vsr_workspace::{EditorWrite, FileSnapshot};

#[cfg(test)]
mod tests;

struct EditorMove {
    index: usize,
    old: PathBuf,
    new: PathBuf,
    baseline: FileSnapshot,
}

pub(super) fn valid_name(name: &str) -> bool {
    if name.trim().is_empty()
        || name.ends_with(['.', ' '])
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
        || !matches!(Path::new(name).components().next(), Some(Component::Normal(_)))
    {
        return false;
    }
    let device = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    !matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        && !device.strip_prefix("COM").or_else(|| device.strip_prefix("LPT")).is_some_and(|n| {
            matches!(n, "¹" | "²" | "³") || (n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        })
}

fn check_source(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_file() || meta.is_dir(), "Choose a regular file or folder");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, "Cannot rename a reparse point");
    }
    // The tree and open tabs use canonical roots. A changed ancestor may now
    // redirect the same row to a different directory outside the workspace.
    ensure!(path.canonicalize()? == path, "The path changed or contains a link. Refresh Explorer");
    Ok(())
}

fn check_destination(path: &Path) -> Result<()> {
    // exists() misses broken symlinks and turns access errors into false.
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
        Ok(_) => bail!("{} already exists. Choose another name", path.display()),
    }
}

fn overlaps(path: &Path, target: &Path) -> bool {
    // Deleted files may still have an editor with unsaved changes. There is
    // no canonical destination to look up in that case.
    path.starts_with(target)
        || (cfg!(any(windows, target_os = "macos")) && {
            let target = target.to_string_lossy().to_uppercase();
            path.ancestors().any(|p| p.to_string_lossy().to_uppercase() == target)
        })
}

pub(super) fn remap(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    let suffix = path.strip_prefix(from).ok()?;
    Some(if suffix.as_os_str().is_empty() { to.to_owned() } else { to.join(suffix) })
}

impl VsrAppState {
    fn check_explorer_write(&self, parent: &Path, target: &Path) -> Result<()> {
        ensure!(
            parent.is_absolute() && self.roots().iter().any(|root| parent.starts_with(root)),
            "Choose an entry inside an open workspace folder"
        );
        self.remote.check_write(target).map_err(anyhow::Error::msg)?;
        ensure!(
            parent.is_dir() && parent.canonicalize()? == parent,
            "The folder changed. Refresh Explorer"
        );
        Ok(())
    }

    fn refresh_explorer_parent(&mut self, parent: &Path) {
        if let Some(tree) = &mut self.file_tree {
            let _ = tree.refresh_dir(parent);
        }
        self.spawn_file_index_if_root();
    }

    pub(crate) fn create_explorer_entry(
        &mut self,
        parent: &Path,
        name: &str,
        is_dir: bool,
    ) -> Result<PathBuf> {
        ensure!(valid_name(name), "Enter one valid file or folder name without a path");
        let target = parent.join(name);
        self.check_explorer_write(parent, &target)?;
        if is_dir {
            fs::create_dir(&target)?;
        } else {
            vsr_workspace::create_file(&target, b"")?;
        }
        self.refresh_explorer_parent(parent);
        Ok(target)
    }

    pub(crate) fn delete_explorer_entry(&mut self, path: &Path, is_dir: bool) -> Result<()> {
        let parent = path.parent().context("Choose a workspace entry")?;
        ensure!(path.file_name().is_some(), "Choose a workspace entry");
        self.check_explorer_write(parent, path)?;
        ensure!(
            !self.roots().iter().any(|root| root.starts_with(path)),
            "Remove the open folder from the workspace before deleting it or a parent"
        );
        ensure!(
            !self.workspace_file.as_ref().is_some_and(|p| overlaps(p, path)),
            "Close the active workspace before deleting its workspace file or parent"
        );
        ensure!(!self.search.replace_apply_running, "Wait for Replace All to finish");
        vsr_workspace::lock::delete_entry_kind(
            path,
            is_dir,
            vsr_workspace::DeleteConfirmation::Confirmed,
        )?;
        self.refresh_explorer_parent(parent);
        Ok(())
    }

    pub(crate) fn rename_explorer_entry(&mut self, from: &Path, name: &str) -> Result<()> {
        ensure!(valid_name(name), "Enter one valid file or folder name without a path");
        ensure!(
            from.file_name().is_some_and(|leaf| leaf.to_str().is_some()),
            "Explorer cannot edit this filename without losing characters"
        );
        let parent = from.parent().context("Choose a workspace entry")?;
        ensure!(
            from.is_absolute() && self.roots().iter().any(|root| parent.starts_with(root)),
            "Choose an entry inside an open workspace folder"
        );
        let to = parent.join(name);
        if from == to {
            return Ok(());
        }
        ensure!(
            !self.workspace_file.as_ref().is_some_and(|p| overlaps(p, from) || overlaps(p, &to)),
            "Close the active workspace before renaming its workspace file or parent folder"
        );
        ensure!(!self.search.replace_apply_running, "Wait for Replace All to finish");
        self.remote.check_write(from).map_err(anyhow::Error::msg)?;
        self.remote.check_write(&to).map_err(anyhow::Error::msg)?;
        check_source(from)?;
        check_destination(&to)?;
        let mut moves = Vec::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            let TabContent::Editor(doc) = &tab.content else { continue };
            let Some(old) = &doc.path else { continue };
            ensure!(!overlaps(old, &to), "{} is already open in an editor", old.display());
            let Some(new) = remap(old, from, &to) else {
                ensure!(
                    !overlaps(old, from),
                    "An editor uses a different spelling of this path. Review {} first",
                    old.display()
                );
                continue;
            };
            let baseline = *self
                .file_snapshots
                .get(old)
                .context("Missing file baseline. Reopen the file first")?;
            moves.push(EditorMove { index, old: old.clone(), new, baseline });
        }

        // Use the same nonblocking coordination locks as editor saves, including
        // every open child of a folder. A busy child cancels the entire move.
        let mut locks = vec![EditorWrite::try_begin(from)?, EditorWrite::try_begin(&to)?];
        for item in &moves {
            if item.old != from {
                locks.push(EditorWrite::try_begin(&item.old)?);
                locks.push(EditorWrite::try_begin(&item.new)?);
                check_source(&item.old).with_context(|| {
                    format!("Review the missing or redirected editor at {}", item.old.display())
                })?;
            }
            ensure!(
                !self.check_file_conflict(&item.old),
                "{} changed on disk. Review that change before renaming",
                item.old.display()
            );
        }
        check_source(from)?;
        // Other applications do not participate in our locks. Check the leaf
        // immediately before rename. Rust has no portable no-replace flag.
        check_destination(&to)?;
        fs::rename(from, &to)?;
        for item in &moves {
            self.rebind_editor(item);
        }
        drop(locks);
        self.refresh_renamed_paths(from, &to);
        Ok(())
    }

    fn rebind_editor(&mut self, item: &EditorMove) {
        let TabContent::Editor(doc) = &mut self.tabs[item.index].content else { unreachable!() };
        self.file_snapshots.remove(&item.old);
        self.file_snapshots.insert(item.new.clone(), item.baseline);
        self.conflict_states.remove(&item.old);
        self.conflict_states.remove(&item.new);
        self.lsp_host.did_close(&item.old, doc.language);
        doc.path = Some(item.new.clone());
        let language = LanguageId::from_path(&item.new);
        let language_changed = LanguageId::from_path(&item.old) != language;
        if language_changed {
            self.highlighter.remove_document(doc.id);
            doc.language = language;
            doc.breakpoints.require_review();
            doc.history.review_hidden_breakpoints();
        }
        doc.set_diagnostics(Vec::new());
        doc.git_markers.clear();
        if let Some(draft) = self.debug.breakpoints.draft.as_mut().filter(|d| d.id == doc.id) {
            draft.path = doc.path.clone();
            draft.name = doc.display_name();
        }
        self.lsp_host.ensure_for(&item.new, doc.language);
        self.lsp_host.open_document(doc);
        if language_changed && self.active_tab == Some(self.tabs[item.index].id) {
            self.invalidate_snippet_session();
        }
        self.spawn_git_gutter(&item.new);
    }

    fn refresh_renamed_paths(&mut self, from: &Path, to: &Path) {
        let affected = |path: &Path| path.starts_with(from) || path.starts_with(to);
        self.workspace_diagnostics.retain(|p, _| !affected(p));
        self.git_blame_cache.retain(|p, _| !affected(p));
        self.pending_lsp_requests.retain(|_, req| {
            !affected(&req.path) && !req.expected_versions.keys().any(|p| affected(p))
        });
        if self.completion_popup.path.as_deref().is_some_and(affected) {
            self.completion_popup = Default::default();
        }
        if self.hover_popup.as_ref().is_some_and(|p| affected(&p.path)) {
            self.hover_popup = None;
        }
        if self.signature_help.as_ref().is_some_and(|p| affected(&p.path)) {
            self.signature_help = None;
        }
        for (path, ..) in &mut self.closed_files {
            if let Some(new) = remap(path, from, to) {
                *path = new;
            }
        }
        self.rename_breakpoints(from, to);
        self.invalidate_folder_results();
        if let (Some(tree), Some(parent)) = (&mut self.file_tree, from.parent()) {
            // Expanded rows are ordered parent before child.
            let expanded = tree.find_node(from).filter(|entry| entry.expanded).map(|_| {
                tree.visible_rows()
                    .into_iter()
                    .filter(|row| row.expanded)
                    .filter_map(|row| remap(&row.path, from, to))
                    .collect::<Vec<_>>()
            });
            let _ = tree.refresh_dir(parent);
            if let Some(paths) = expanded {
                for path in paths {
                    let _ = tree.expand(&path);
                }
            }
        }
        self.spawn_file_index_if_root();
        self.spawn_git_status();
    }
}
