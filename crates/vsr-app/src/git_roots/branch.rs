//! New local branches start at the reviewed HEAD. Keep input separate from
//! Quick Input and commit drafts. A stale review cannot follow a selection.
mod plan;
mod tracking;
pub(crate) use tracking::{checkout, refresh as refresh_editors, track, Candidate};
#[cfg(test)]
mod tests;

use super::stash::visible;
use crate::state::{AsyncMessage, Overlay, VsrAppState};
use egui::{Context, Id, Key};
use plan::Plan;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use vsr_core::NotificationLevel;

const BUSY: &str = "Wait for the current Git operation to finish.";

#[derive(Default)]
pub(crate) struct Draft {
    name: String,
    root: Option<PathBuf>,
    ticket: Option<Arc<()>>,
    checking: bool,
    review: Option<Plan>,
    remote: Option<Candidate>,
    switching: bool,
    error: Option<String>,
}

impl Draft {
    pub(crate) fn leave(&mut self) {
        *self = Self { name: std::mem::take(&mut self.name), ..Default::default() };
    }
}

pub(crate) fn open(state: &mut VsrAppState) {
    let Some(root) = state.git.current.root.clone() else {
        state.spawn_git_discover();
        state.toast(NotificationLevel::Warning, "Choose a Git repository in Source Control first.");
        return;
    };
    if state.remote.contains_path(&root) {
        state.toast(NotificationLevel::Warning, "Create Branch requires a local worktree.");
        return;
    }
    if state.git.current.mutation.try_lock().is_err() {
        state.toast(NotificationLevel::Warning, BUSY);
        return;
    }
    let draft = &mut state.git.current.branch;
    draft.leave();
    draft.root = Some(root);
    crate::actions::open_overlay(state, Overlay::CreateBranch);
}

fn selected(state: &VsrAppState) -> bool {
    let repo = &state.git.current;
    state.overlay == Overlay::CreateBranch
        && repo.root.is_some()
        && repo.root == repo.branch.root
        && !repo.root.as_ref().is_some_and(|p| state.remote.contains_path(p))
}

pub struct Reply {
    session: Weak<()>,
    ticket: Weak<()>,
    result: anyhow::Result<Plan>,
    created: bool,
    ready: Option<(Context, tokio::sync::OwnedMutexGuard<()>)>,
}

impl Reply {
    pub(crate) fn deliver(self, state: &mut VsrAppState) {
        if !state.git.valid(&self.session) || (!self.created && !selected(state)) {
            return;
        }
        let draft = &mut state.git.current.branch;
        if !draft.ticket.as_ref().is_some_and(|t| self.ticket.ptr_eq(&Arc::downgrade(t))) {
            return;
        }
        draft.checking = false;
        if draft.remote.is_some() {
            return tracking::deliver(state, self);
        }
        match self.result {
            Ok(plan) if self.created && plan.name == draft.name => {
                *draft = Draft::default();
                return;
            }
            Ok(plan) if plan.name == draft.name => draft.review = Some(plan),
            Ok(_) => draft.error = Some("Branch name changed. Review again.".into()),
            Err(error) => draft.error = Some(visible(&error.to_string(), 512)),
        }
        state.overlay_focus_requested = draft.review.is_none();
    }
}

fn review(state: &mut VsrAppState, ctx: &Context) {
    if !selected(state) {
        return;
    }
    let Some(root) = state.git.current.root.clone() else { return };
    let session = state.git.session();
    let draft = &mut state.git.current.branch;
    if draft.checking || draft.review.is_some() {
        return;
    }
    if state.git.current.mutation.try_lock().is_err() {
        draft.error = Some(BUSY.into());
        return;
    }
    draft.error = None;
    draft.checking = true;
    let ticket = Arc::downgrade(draft.ticket.insert(Arc::new(())));
    let name = draft.name.clone();
    let tx = state.async_tx.clone();
    let ctx = ctx.clone();
    state.runtime.spawn(async move {
        let result = Plan::read(&root, &name).await;
        let _ = tx.send(AsyncMessage::GitBranch(Box::new(Reply {
            session,
            ticket,
            result,
            created: false,
            ready: None,
        })));
        ctx.request_repaint();
    });
}

fn confirm(state: &mut VsrAppState, ctx: &Context) {
    if !selected(state) {
        return;
    }
    let session = state.git.session();
    let draft = &mut state.git.current.branch;
    let Some(plan) = draft.review.take() else { return };
    let Some(ticket) = draft.ticket.as_ref().map(Arc::downgrade) else { return };
    if draft.name != plan.name || draft.root.as_ref() != Some(&plan.tree.root) {
        draft.error = Some("Git selection changed. Review again.".into());
        return;
    }
    let Ok(write) = state.git.current.mutation.clone().try_lock_owned() else {
        draft.error = Some(BUSY.into());
        return;
    };
    state.overlay = Overlay::None;
    let ctx = ctx.clone();
    let tx = state.async_tx.clone();
    state.runtime.spawn(async move {
        let write_guard = write;
        let result = plan.create(|| session.strong_count() > 0 && ticket.strong_count() > 0).await;
        let ok = result.is_ok();
        let message = match result {
            Ok(()) => format!("Created and switched to {}.", plan.name),
            Err(error) => format!("Create branch: {}", visible(&error.to_string(), 512)),
        };
        let root = plan.tree.root.clone();
        if ok {
            let _ = tx.send(AsyncMessage::GitBranch(Box::new(Reply {
                session: session.clone(),
                ticket,
                result: Ok(plan),
                created: true,
                ready: None,
            })));
        }
        drop(write_guard);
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

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    if !selected(state) {
        state.overlay = Overlay::None;
        state.toast(NotificationLevel::Warning, "Git selection changed. Review the branch again.");
        return;
    }
    if state.git.current.branch.remote.is_some() {
        return tracking::show(state, ctx);
    }
    let repo = &mut state.git.current;
    let draft = &mut repo.branch;
    let mut cancel = false;
    let mut inspect = false;
    let mut create = false;
    let input_id = Id::new("new-local-branch");
    let modal = egui::Modal::new(Id::new("create-local-branch")).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 48.).clamp(170., 490.));
        ui.heading("Create New Branch");
        // Enter only advances from the name field to review. A key held
        // during the asynchronous check must never activate the new button.
        if draft.checking || draft.review.is_some() {
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
        }
        egui::ScrollArea::vertical()
            .max_height((ctx.screen_rect().height() - 120.).max(60.))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if let Some(root) = &draft.root {
                    ui.add(egui::Label::new(visible(&root.to_string_lossy(), 4096)).wrap());
                }
                if let Some(plan) = &draft.review {
                    let source = plan.source.as_deref().unwrap_or("detached HEAD");
                    ui.add(
                        egui::Label::new(format!("From {source} · {}", &plan.tree.head[..12]))
                            .wrap(),
                    );
                    ui.label("Create and switch to this local branch?");
                    ui.add(egui::Label::new(egui::RichText::new(&plan.name).strong()).wrap());
                    ui.small("Staged and unstaged changes stay in this worktree.");
                } else if draft.checking {
                    ui.label("Checking branch and HEAD…");
                } else {
                    if state.overlay_focus_requested {
                        egui::text_edit::TextEditState::default().store(ctx, input_id);
                        ui.memory_mut(|mem| mem.request_focus(input_id));
                    }
                    if ui.is_enabled() && ui.memory(|mem| mem.has_focus(input_id)) {
                        inspect =
                            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
                    }
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut draft.name)
                            .id(input_id)
                            .desired_width(f32::INFINITY)
                            .hint_text("New branch name"),
                    );
                    // The initial modal sizing pass disables input. It can
                    // relinquish focus before the first interactive frame.
                    if state.overlay_focus_requested {
                        state.overlay_focus_requested = ui.is_sizing_pass() || !field.has_focus();
                        if state.overlay_focus_requested {
                            ctx.request_repaint();
                        }
                    }
                    if field.changed() {
                        draft.error = None;
                    }
                    if let Some(message) = &draft.error {
                        ui.colored_label(ui.visuals().error_fg_color, message);
                    }
                }
            });
        ui.horizontal_wrapped(|ui| {
            if draft.review.is_some() {
                create = ui.button("Create and Switch").clicked();
                if ui.button("Back").clicked() {
                    draft.review = None;
                    state.overlay_focus_requested = true;
                }
            } else if !draft.checking {
                inspect |= ui.button("Review Branch").clicked();
            }
            cancel = ui.button("Cancel").clicked();
        });
    });
    if modal.should_close() || cancel || ctx.input(|i| i.key_pressed(Key::Escape)) {
        draft.leave();
        state.overlay = Overlay::None;
        ctx.memory_mut(|mem| mem.surrender_focus(input_id));
    } else if inspect {
        ctx.memory_mut(|mem| mem.surrender_focus(input_id));
        review(state, ctx);
    } else if create {
        confirm(state, ctx);
    }
}
