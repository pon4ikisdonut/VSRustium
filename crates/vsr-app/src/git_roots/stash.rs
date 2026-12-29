//! Per-worktree stash drafts and approvals. A review belongs to the selected
//! repository. Only an already submitted write may finish after switching rows.
pub(crate) mod git;
pub(crate) mod inspect;
mod plan;
#[cfg(test)]
pub(crate) mod tests;
mod worker;

pub(crate) use git::{visible, MAX_STASHES};
pub(crate) use plan::Intent;
pub use worker::Reply;

use super::Repository;
use crate::state::{ActivityView, Overlay, VsrAppState};
use anyhow::{ensure, Context as _, Result};
use egui::Context;
use git::Inventory;
use plan::Review;
use std::path::Path;
use std::sync::Arc;
use vsr_core::NotificationLevel;
use worker::Request;

#[derive(Default)]
pub(crate) struct Panel {
    pub open: bool,
    pub compose: bool,
    pub focus: bool,
    pub message: String,
    pub untracked: bool,
    pub book: Option<Arc<Inventory>>,
    pub review: Option<Arc<Review>>,
    pub notice: Option<Notice>,
    pending: Option<Pending>,
}

pub(crate) struct Notice {
    pub error: bool,
    pub text: String,
}

struct Pending {
    ticket: Arc<()>,
    progress: &'static str,
    writing: bool,
}

impl Panel {
    pub(crate) fn progress(&self) -> Option<&'static str> {
        self.pending.as_ref().map(|job| job.progress)
    }

    pub(crate) fn leave(&mut self) {
        self.open = false;
        self.review = None;
        self.focus = false;
        self.untracked = false;
        if !self.pending.as_ref().is_some_and(|job| job.writing) {
            self.pending = None;
        }
    }

    fn error(&mut self, text: impl Into<String>) {
        self.review = None;
        self.notice = Some(Notice { error: true, text: text.into() });
    }

    pub(crate) fn save_intent(&self) -> Intent {
        Intent::Save { message: self.message.clone(), untracked: self.untracked }
    }

    fn matches(&self, review: &Review) -> bool {
        self.book.as_ref().is_some_and(|snapshot| Arc::ptr_eq(snapshot, &review.book))
            && match review.intent {
                Intent::Save { .. } => self.compose && self.save_intent() == review.intent,
                Intent::Apply(index) => !self.compose && review.book.entries.get(index).is_some(),
            }
    }
}

pub(crate) fn open(state: &mut VsrAppState, ctx: &Context, id: &str) {
    state.sidebar_visible = true;
    state.active_view = ActivityView::SourceControl;
    if state.git.current.root.is_none() {
        state.spawn_git_discover();
        state.toast(NotificationLevel::Info, "Choose a Git repository in Source Control first.");
        return;
    }
    let panel = &mut state.git.current.stash;
    panel.open = true;
    if panel.pending.is_some() {
        return;
    }
    panel.compose = id == "git.stash";
    panel.focus = panel.compose;
    panel.review = None;
    panel.untracked = false;
    refresh(state, ctx);
    if id == "git.stashPop" {
        state.git.current.stash.notice = Some(Notice {
            error: false,
            text: "Choose a stash to apply. Apply keeps the entry in the list.".into(),
        });
    }
    ctx.request_repaint();
}

pub(crate) fn refresh(state: &mut VsrAppState, ctx: &Context) {
    let panel = &mut state.git.current.stash;
    if !panel.open || panel.pending.is_some() {
        return;
    }
    panel.review = None;
    panel.book = None;
    panel.notice = None;
    worker::start(state, ctx, Request::Load);
}

// Never treat dirty buffers in sibling repositories or untitled editors as
// blockers. A subfolder opened on its own still targets the entire worktree.
fn check(state: &VsrAppState, ctx: &Context, root: &Path) -> Result<()> {
    ensure!(
        state.git.current.root.as_deref() == Some(root)
            && state.git.current.stash.open
            && state.sidebar_visible
            && state.active_view == ActivityView::SourceControl
            && state.overlay == Overlay::None,
        "Source Control changed. Review again."
    );
    ensure!(!state.remote.contains_path(root), "Stash requires a local worktree.");
    ensure!(!state.search.replace_apply_running, "Wait for Replace All to finish.");
    ensure!(
        !state.tabs.iter().any(|tab| {
            tab.is_dirty() && tab.file_path().is_some_and(|path| path.starts_with(root))
        }),
        "Save or revert unsaved files in this repository before using Stash."
    );
    ensure!(
        !crate::ui::settings_view::drafts::pending(state, ctx)
            .iter()
            .any(|(path, _)| path.starts_with(root)),
        "Save or discard the settings draft for this repository first."
    );
    Ok(())
}

pub(crate) fn preview(state: &mut VsrAppState, ctx: &Context, intent: Intent) {
    let panel = &state.git.current.stash;
    if panel.pending.is_some() || panel.review.is_some() {
        return;
    }
    let Some(book) = panel.book.clone() else { return };
    if let Err(error) = check(state, ctx, &book.root) {
        state.git.current.stash.error(error.to_string());
        return;
    }
    state.git.current.stash.notice = None;
    worker::start(state, ctx, Request::Preview(book, intent));
}

fn validate_selection(state: &VsrAppState, ctx: &Context, review: &Review) -> Result<()> {
    check(state, ctx, &review.book.root)?;
    ensure!(state.git.current.stash.matches(review), "Stash selection changed. Review again.");
    Ok(())
}

pub(crate) fn confirm(state: &mut VsrAppState, ctx: &Context) {
    let panel = &mut state.git.current.stash;
    if panel.pending.is_some() {
        return;
    }
    let Some(review) = panel.review.take() else { return };
    let reservation = validate_selection(state, ctx, &review).and_then(|()| {
        state
            .git
            .current
            .mutation
            .clone()
            .try_lock_owned()
            .ok()
            .context("Wait for the current Git operation to finish.")
    });
    match reservation {
        Ok(guard) => worker::start(state, ctx, Request::Reserve(review, guard)),
        Err(error) => state.git.current.stash.error(error.to_string()),
    }
}

fn panel_for<'a>(state: &'a mut VsrAppState, root: &Path) -> Option<&'a mut Repository> {
    std::iter::once(&mut state.git.current)
        .chain(&mut state.git.others)
        .find(|repo| repo.root.as_deref() == Some(root))
}
