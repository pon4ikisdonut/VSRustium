//! Tracking changes worktree files, unlike a new branch at HEAD. Keep the
//! modal open until the UI can recheck editor drafts under the mutation lock.
mod inspect;
#[cfg(test)]
mod tests;
use super::{
    selected, visible, AsyncMessage, Context, Id, Key, NotificationLevel, Overlay, Reply,
    VsrAppState, BUSY,
};
use crate::git_roots::stash::git::oid;
use crate::state::{ConflictState, TabContent};
use anyhow::{ensure, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Candidate {
    root: PathBuf,
    qualified: String,
    oid: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Tracking {
    remote: String,
    target: Candidate,
}

impl Candidate {
    pub(crate) fn from_snapshot(state: &VsrAppState, branch: &vsr_git::BranchInfo) -> Option<Self> {
        let hash = branch.last_commit_hash.as_deref()?;
        let root = state.git.current.root.as_ref()?;
        if !branch.is_remote
            || !oid(hash)
            || state.remote.contains_path(root)
            || branch.name.ends_with("/HEAD")
            || visible(&branch.name, 1024) != branch.name
        {
            return None;
        }
        Some(Self { root: root.clone(), qualified: branch.name.clone(), oid: hash.to_owned() })
    }
}

fn saved(state: &VsrAppState, ctx: &Context, root: &Path) -> Result<()> {
    ensure!(
        state.git.current.root.as_deref() == Some(root) && !state.remote.contains_path(root),
        "Choose the original local repository and try again."
    );
    ensure!(!state.search.replace_apply_running, "Wait for Replace All to finish.");
    ensure!(
        !state
            .tabs
            .iter()
            .any(|tab| tab.is_dirty() && tab.file_path().is_some_and(|p| p.starts_with(root))),
        "Save or revert unsaved files in this repository before switching branches."
    );
    ensure!(
        !crate::ui::settings_view::drafts::pending(state, ctx)
            .iter()
            .any(|(path, _)| path.starts_with(root)),
        "Save or discard settings drafts in this repository first."
    );
    Ok(())
}

/// A local switch can also replace the files backing open editors. The
/// mutation guard protects Git's index, not unsaved editor or settings drafts.
pub(crate) fn checkout(state: &mut VsrAppState, ctx: &Context, name: String) {
    let repo = &state.git.current;
    let Some(root) = repo.root.as_deref() else { return };
    if repo.snapshot.status.branch.as_deref() == Some(&name) {
        return;
    }
    if let Err(error) = saved(state, ctx, root) {
        state.toast(NotificationLevel::Warning, error.to_string());
        return;
    }
    crate::actions::spawn_git_op(state, crate::actions::GitOp::Checkout(name));
}

pub(crate) fn track(state: &mut VsrAppState, ctx: &Context, target: Candidate) {
    if let Err(error) = saved(state, ctx, &target.root) {
        state.toast(NotificationLevel::Warning, error.to_string());
        return;
    }
    super::open(state);
    if !selected(state) {
        return;
    }
    state.git.current.branch.remote = Some(target);
    check(state, ctx, false);
}

fn check(state: &mut VsrAppState, ctx: &Context, confirmed: bool) {
    if !selected(state) {
        return;
    }
    let Some(target) = state.git.current.branch.remote.clone() else { return };
    if let Err(error) = saved(state, ctx, &target.root) {
        let draft = &mut state.git.current.branch;
        draft.review = None;
        draft.error = Some(error.to_string());
        return;
    }
    let session = state.git.session();
    let repo = &mut state.git.current;
    let draft = &mut repo.branch;
    if draft.checking || draft.review.is_some() != confirmed {
        return;
    }
    let Ok(write) = repo.mutation.clone().try_lock_owned() else {
        draft.review = None;
        draft.error = Some(BUSY.into());
        return;
    };
    let ready = confirmed.then_some((ctx.clone(), write));
    let before = draft.review.take();
    draft.error = None;
    draft.checking = true;
    let ticket = Arc::downgrade(draft.ticket.insert(Arc::new(())));
    let tx = state.async_tx.clone();
    let ctx = ctx.clone();
    state.runtime.spawn(async move {
        let result = inspect::inspect(&target).await.and_then(|plan| {
            ensure!(
                before.as_ref().is_none_or(|old| *old == plan),
                "HEAD, repository or remote branch changed. Review again."
            );
            Ok(plan)
        });
        let _ = tx.send(AsyncMessage::GitBranch(Box::new(Reply {
            session,
            ticket,
            result,
            created: false,
            ready,
        })));
        ctx.request_repaint();
    });
}

pub(super) fn deliver(state: &mut VsrAppState, reply: Reply) {
    let draft = &mut state.git.current.branch;
    if reply.created {
        draft.leave();
        if state.overlay == Overlay::CreateBranch {
            state.overlay = Overlay::None;
        }
        if let Ok(plan) = reply.result {
            if plan.tree.check_location().is_ok() {
                refresh(state, &plan.tree.root);
            }
        }
        return;
    }
    let plan = match reply.result {
        Err(error) => {
            draft.error = Some(visible(&error.to_string(), 512));
            return;
        }
        Ok(plan) => plan,
    };
    if plan.tracking.as_ref().map(|t| &t.target) != draft.remote.as_ref() {
        draft.error = Some("Remote branch selection changed. Review again.".into());
        return;
    }
    let Some((ctx, guard)) = reply.ready else {
        draft.review = Some(plan);
        return;
    };
    let root = plan.tree.root.clone();
    if let Err(error) = saved(state, &ctx, &root) {
        state.git.current.branch.error = Some(error.to_string());
        return;
    }
    let session = reply.session;
    let ticket = reply.ticket;
    let tx = state.async_tx.clone();
    // Keep editors behind the modal while Git updates files. Once the write
    // starts, killing Git mid-checkout would leave an indeterminate worktree.
    state.git.current.branch.switching = true;
    state.runtime.spawn(async move {
        let message = format!(
            "Switched to {} tracking {}.",
            plan.name,
            plan.tracking.as_ref().unwrap().target.qualified
        );
        let result =
            inspect::checkout(&plan, || session.strong_count() > 0 && ticket.strong_count() > 0)
                .await;
        let ok = result.is_ok();
        let message = match result {
            Ok(()) => message,
            Err(error) => format!("Track branch: {}", visible(&error.to_string(), 768)),
        };
        drop(guard);
        let _ = tx.send(AsyncMessage::GitBranch(Box::new(Reply {
            session: session.clone(),
            ticket,
            result: Ok(plan),
            created: true,
            ready: None,
        })));
        let _ = tx.send(AsyncMessage::GitActionDone {
            session,
            root,
            submitted: None,
            reload: false,
            ok,
            message,
        });
        ctx.request_repaint();
    });
}

pub(crate) fn refresh(state: &mut VsrAppState, root: &Path) {
    let files = state
        .tabs
        .iter()
        .filter_map(|tab| {
            let TabContent::Editor(doc) = &tab.content else { return None };
            doc.path.as_ref().filter(|p| p.starts_with(root)).map(|p| (p.clone(), doc.is_dirty()))
        })
        .collect::<Vec<_>>();
    for (path, dirty) in files {
        state.git_blame_cache.remove(&path);
        if path.canonicalize().is_ok_and(|current| current != path) {
            continue;
        }
        if state.check_file_conflict(&path)
            && !dirty
            && matches!(state.conflict_state(&path), Some(ConflictState::Modified(_)))
        {
            state.reload_clean_buffer(&path);
        }
    }
}

pub(super) fn show(state: &mut VsrAppState, ctx: &Context) {
    let draft = &mut state.git.current.branch;
    let Some(target) = draft.remote.as_ref() else { return };
    let mut cancel = false;
    let mut confirm = false;
    let modal = egui::Modal::new(Id::new("track-remote-branch")).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 48.).clamp(170., 490.));
        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
        ui.heading("Track Remote Branch");
        egui::ScrollArea::vertical()
            .max_height((ctx.screen_rect().height() - 130.).max(60.))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.add(egui::Label::new(visible(&target.root.to_string_lossy(), 4096)).wrap());
                ui.add(
                    egui::Label::new(format!(
                        "Cached {} · {}",
                        target.qualified,
                        &target.oid[..12]
                    ))
                    .wrap(),
                );
                if let Some(plan) = &draft.review {
                    let source = plan.source.as_deref().unwrap_or("detached HEAD");
                    ui.add(
                        egui::Label::new(format!("Leave {source} · {}", &plan.tree.head[..12]))
                            .wrap(),
                    );
                    ui.label("Create and switch to this local tracking branch?");
                    ui.add(egui::Label::new(egui::RichText::new(&plan.name).strong()).wrap());
                    ui.small("Updates worktree files using the cached commit. No fetch.");
                } else if draft.switching {
                    ui.label("Switching branches and verifying upstream…");
                } else if let Some(error) = &draft.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                } else {
                    ui.label("Checking worktree and remote branch…");
                }
            });
        ui.horizontal_wrapped(|ui| {
            if draft.review.is_some() {
                confirm = ui.button("Track and Switch").clicked();
            }
            if !draft.switching {
                cancel = ui.button("Cancel").clicked();
            }
        });
    });
    if draft.switching {
        return;
    }
    if modal.should_close() || cancel || ctx.input(|i| i.key_pressed(Key::Escape)) {
        draft.leave();
        state.overlay = Overlay::None;
    } else if confirm {
        check(state, ctx, true);
    }
}
