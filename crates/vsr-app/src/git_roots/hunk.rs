//! A displayed diff owns the only snapshot that can authorize a hunk change.
mod index;
#[cfg(test)]
mod tests;

use super::stash::git;
use crate::state::{AsyncMessage, Overlay, TabContent, VsrAppState};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::path::{Component, Path};
use std::sync::{Arc, Weak};
use vsr_core::NotificationLevel;
use vsr_git::FileDiff;

#[derive(Debug)]
pub struct Preview {
    diff: FileDiff,
    session: Weak<()>,
    review: Result<index::Snapshot, String>,
}

impl std::ops::Deref for Preview {
    type Target = FileDiff;
    fn deref(&self) -> &FileDiff {
        &self.diff
    }
}

impl From<FileDiff> for Preview {
    fn from(diff: FileDiff) -> Self {
        Self {
            diff,
            session: Weak::new(),
            review: Err("Reopen the diff from Source Control.".into()),
        }
    }
}

fn validate(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 4096
            && git::visible(name, 4096) == name
            && !name.contains(['\\', ':', '\u{fffd}'])
            && !name.split('/').any(|s| s.is_empty() || s.ends_with([' ', '.']))
            && Path::new(name)
                .components()
                .all(|c| matches!(c, Component::Normal(s) if !s.eq_ignore_ascii_case(".git"))),
        "Unsupported Git path."
    );
    Ok(())
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Attributes {
    digest: [u8; 32],
    unsupported: bool,
    text: bool,
    crlf: Option<bool>,
}

async fn attributes(root: &Path, name: &str) -> Result<Attributes> {
    let mut rules = Attributes::default();
    let mut digest = Sha256::new();
    for cached in [false, true] {
        let mut args = vec!["check-attr", "-z", "--all"];
        if cached {
            args.push("--cached");
        }
        args.extend(["--", name]);
        let data = git::read(root, &args).await?;
        digest.update(Sha256::digest(&data));
        let mut fields = std::str::from_utf8(&data)?.split_terminator('\0');
        while let Some(file) = fields.next() {
            let key = fields.next().context("Incomplete Git attributes.")?;
            let value = fields.next().context("Incomplete Git attributes.")?;
            ensure!(file == name, "Unexpected Git attributes.");
            ensure!(key != "filter", "Open filtered files with Git directly.");
            match (key, value) {
                ("text", "set" | "auto") => rules.text |= !cached,
                ("eol", "lf" | "crlf") => {
                    if !cached {
                        rules.crlf = Some(value == "crlf");
                    }
                }
                ("diff" | "text" | "eol" | "crlf" | "ident" | "working-tree-encoding", _) => {
                    rules.unsupported = true
                }
                _ => {}
            }
        }
    }
    rules.digest = digest.finalize().into();
    Ok(rules)
}

pub(crate) async fn load(
    root: &Path,
    name: &str,
    staged: bool,
    session: Weak<()>,
) -> Result<Preview> {
    validate(name)?;
    // A literal pathspec that now names a directory still selects every
    // descendant, including files with their own clean filters.
    let path = root.join(name);
    match path.symlink_metadata() {
        Ok(meta) => ensure!(!meta.is_dir(), "A directory now occupies this path."),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let rules = attributes(root, name).await?;
    let review = index::review(root, name, staged, rules).await;
    match review {
        Ok((diff, snapshot)) => Ok(Preview { diff, session, review: Ok(snapshot) }),
        Err(error) => {
            // Preserve read-only previews for new/deleted paths and other
            // unsupported layouts. Never invoke a textconv or diff driver.
            let entries = git::read(root, &["ls-files", "-z", "--", name]).await?;
            ensure!(
                std::str::from_utf8(&entries)?.split_terminator('\0').all(|path| path == name),
                "The index contains other paths here."
            );
            let mut args = vec![
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--ignore-submodules=all",
            ];
            if staged {
                args.push("--cached");
            }
            args.extend(["--", name]);
            let raw = git::read(root, &args).await?;
            let diff = vsr_git::parse_unified_diff(&String::from_utf8_lossy(&raw), name, staged);
            Ok(Preview { diff, session, review: Err(git::visible(&error.to_string(), 240)) })
        }
    }
}

pub struct Reply {
    preview: Arc<Preview>,
    tab: u64,
    ctx: egui::Context,
    _write: tokio::sync::OwnedMutexGuard<()>,
    result: Result<index::Prepared>,
}

impl Preview {
    pub(crate) fn problem(&self) -> Option<&str> {
        self.review.as_ref().err().map(String::as_str)
    }

    fn check(
        &self,
        state: &VsrAppState,
        ctx: &egui::Context,
        tab: u64,
    ) -> Result<&index::Snapshot> {
        let source = self.review.as_ref().map_err(|why| anyhow::anyhow!("{why}"))?;
        let root = &source.tree.root;
        let file = root.join(&self.path);
        ensure!(
            state.git.valid(&self.session)
                && state.git.current.root.as_ref() == Some(root)
                && state.git.for_path(&file).is_some_and(|(owner, _)| owner == root)
                && !state.remote.contains_path(root)
                && !state.should_quit
                && state.overlay == Overlay::None
                && !state.search.replace_apply_running
                && state.active_tab == Some(tab)
                && state.tabs.iter().any(|t| t.id == tab
                    && matches!(&t.content, TabContent::Diff { path, rel_path, staged, diff }
                    if path == &file && rel_path == &self.path && *staged == self.staged
                    && std::ptr::eq(diff.as_ref(), self))),
            "Select the original local repository and active diff, then refresh."
        );
        ensure!(
            !state.tabs.iter().any(|t| t.is_dirty() && t.file_path() == Some(&file))
                && !crate::ui::settings_view::drafts::pending(state, ctx)
                    .iter()
                    .any(|(path, _)| *path == file),
            "Save or revert the unsaved file before changing the index."
        );
        Ok(source)
    }
}

pub(crate) fn start(
    state: &mut VsrAppState,
    ctx: &egui::Context,
    tab: u64,
    preview: Arc<Preview>,
    n: usize,
) {
    if let Err(error) = preview.check(state, ctx, tab) {
        state.toast(NotificationLevel::Warning, error.to_string());
        return;
    }
    let Ok(write) = state.git.current.mutation.clone().try_lock_owned() else {
        state.toast(NotificationLevel::Warning, "Wait for the current Git operation.");
        return;
    };
    let tx = state.async_tx.clone();
    let ctx = ctx.clone();
    state.runtime.spawn(async move {
        let Ok(source) = &preview.review else { return };
        let result = source.prepare(&preview, n).await;
        let _ = tx.send(AsyncMessage::GitHunk(Box::new(Reply {
            preview,
            tab,
            ctx: ctx.clone(),
            _write: write,
            result,
        })));
        ctx.request_repaint();
    });
}

pub(crate) fn deliver(state: &mut VsrAppState, reply: Reply) {
    let Reply { preview, tab, ctx, result, _write } = reply;
    if !state.git.valid(&preview.session) {
        return;
    }
    let result = result.and_then(|prepared| {
        let snapshot = preview.check(state, &ctx, tab)?;
        ensure!(!state.git.current.busy, "Wait for Source Control to finish refreshing.");
        let status = (prepared.staged, prepared.unstaged);
        snapshot.commit(&preview.path, prepared)?;
        Ok((snapshot, status))
    });
    match result {
        Ok((snapshot, (staged, unstaged))) => {
            state.toast(
                NotificationLevel::Info,
                if preview.staged { "Hunk unstaged" } else { "Hunk staged" },
            );
            // A repository-wide status can invoke clean filters on unrelated
            // paths. Both comparisons for this ordinary file are already known.
            let current = &mut state.git.current.snapshot;
            let status = &mut current.status;
            for (bucket, changed) in
                [(&mut status.staged, staged), (&mut status.unstaged, unstaged)]
            {
                bucket.retain(|entry| entry.path != preview.path);
                if changed {
                    let at = bucket.partition_point(|entry| entry.path < preview.path);
                    bucket.insert(
                        at,
                        vsr_git::GitFileChange {
                            path: preview.path.clone(),
                            orig_path: None,
                            state: vsr_git::GitFileState::Modified,
                        },
                    );
                }
            }
            if staged || unstaged {
                current.files.insert(preview.path.clone(), vsr_git::GitFileState::Modified);
            } else {
                current.files.remove(&preview.path);
            }
            let files = current
                .files
                .iter()
                .map(|(path, status)| (path, status.short_label()))
                .collect::<Vec<_>>();
            current.directories =
                vsr_workspace::propagate_git_status_dirs(&snapshot.tree.root, &files);
            let file = snapshot.tree.root.join(&preview.path);
            for other in &state.tabs {
                if let TabContent::Diff { path, diff, staged, rel_path } = &other.content {
                    if path == &file {
                        crate::actions::request_diff(
                            state,
                            rel_path.clone(),
                            *staged,
                            Some(Arc::downgrade(diff)),
                        );
                    }
                }
            }
        }
        Err(error) => state.toast(
            NotificationLevel::Error,
            format!("Hunk not applied: {}", git::visible(&error.to_string(), 240)),
        ),
    }
}
