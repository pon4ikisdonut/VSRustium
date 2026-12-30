//! The worker can prepare a private index, but only the live dialog may
//! install it. Dropping the receiver revokes a queued approval as well.
use super::{index::read::relative, Action, Session};
use crate::{
    git_roots::hunk::{Prepared, Resolution},
    state::{Overlay, VsrAppState},
    ui::review::{text, visible},
};
use anyhow::{ensure, Context as _, Result};
use egui::{Context, Ui};
use std::{
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::sync::{
    oneshot::{self, error::TryRecvError},
    OwnedMutexGuard,
};
use vsr_core::NotificationLevel;
use vsr_editor::EncodingInfo;

#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq, Eq)]
struct Target {
    root: PathBuf,
    path: PathBuf,
    bom: bool,
}

enum Outcome {
    Review(Arc<Resolution>),
    Install(Arc<Resolution>, Prepared, OwnedMutexGuard<()>),
}

struct Pending {
    target: Target,
    rx: oneshot::Receiver<Result<Outcome, String>>,
}

pub(super) struct Completion {
    workspace: Weak<()>,
    pending: Option<Pending>,
    review: Option<(Target, Arc<Resolution>)>,
    pub error: Option<String>,
}

impl Completion {
    pub fn new(state: &VsrAppState) -> Self {
        Self { workspace: state.git.session(), pending: None, review: None, error: None }
    }

    pub fn active(&self) -> bool {
        self.pending.is_some() || self.review.is_some()
    }

    pub fn cancel(&mut self) {
        self.pending = None;
        self.review = None;
        self.error = None;
    }

    fn fail(&mut self, message: impl AsRef<str>) {
        self.cancel();
        self.error = Some(visible(message.as_ref(), 260));
    }
}

impl Session {
    pub fn available(&self, state: &VsrAppState) -> Result<()> {
        ensure!(
            state.overlay == Overlay::MergeEditor
                && self.current(state)
                && state.git.valid(&self.completion.workspace)
                && !state.should_quit
                && !state.search.replace_apply_running,
            "The editor or workspace changed. Reopen Merge Editor."
        );
        ensure!(
            self.source.hunks.is_empty() && self.source.problem.is_none() && self.drafts.is_empty(),
            "Resolve every conflict before staging."
        );
        let doc = state.active_doc().unwrap();
        let path = doc.path.as_ref().context("A saved file is required.")?;
        ensure!(!doc.is_dirty(), "Save the result first, then review the saved file.");
        ensure!(
            state.file_snapshots.contains_key(path) && !state.conflict_states.contains_key(path),
            "Check the file on disk and reload it before staging."
        );
        ensure!(
            self.source.original().len() <= 512 * 1024,
            "Complete Merge supports up to 512 KiB."
        );
        ensure!(
            state
                .git
                .for_path(path)
                .is_some_and(|(root, _)| state.git.current.root.as_ref() == Some(root)
                    && !state.remote.contains_path(root)),
            "Select this file's local repository in Source Control."
        );
        Ok(())
    }

    fn target(&mut self, state: &VsrAppState, ctx: &Context) -> Result<Target> {
        self.available(state)?;
        ensure!(self.verify(state), "The editor no longer matches the review.");
        let doc = state.active_doc().unwrap();
        let path = doc.path.as_ref().unwrap();
        ensure!(
            !state.tabs.iter().any(|t| t.is_dirty() && t.file_path() == Some(path))
                && !crate::ui::settings_view::drafts::pending(state, ctx)
                    .iter()
                    .any(|(draft, _)| draft == path),
            "Save or discard the other draft of this file first."
        );
        Ok(Target {
            root: state.git.current.root.clone().unwrap(),
            path: path.clone(),
            bom: doc.encoding == EncodingInfo::Utf8Bom,
        })
    }

    pub fn start_completion(&mut self, state: &VsrAppState, ctx: &Context, approve: bool) {
        if self.completion.pending.is_some() || self.completion.review.is_some() != approve {
            return;
        }
        let target = match self.target(state, ctx) {
            Ok(target) => target,
            Err(error) => return self.completion.fail(error.to_string()),
        };
        let approval = if let Some((reviewed, resolution)) = self.completion.review.take() {
            if target != reviewed {
                return self.completion.fail("The selected file changed. Review it again.");
            }
            let Ok(write) = state.git.current.mutation.clone().try_lock_owned() else {
                return self.completion.fail("Wait for the current Git operation.");
            };
            Some((resolution, write))
        } else {
            None
        };
        let buffer = state.active_doc().unwrap().buffer.clone();
        let (mut tx, rx) = oneshot::channel();
        self.completion.error = None;
        self.completion.pending = Some(Pending { target: target.clone(), rx });
        let ctx = ctx.clone();
        state.runtime.spawn(async move {
            let work = async {
                if let Some((review, lock)) = approval {
                    let prepared = review.prepare().await?;
                    return Ok::<_, anyhow::Error>(Outcome::Install(review, prepared, lock));
                }
                let name = relative(&target.root, &target.path)?;
                let mut editor = buffer.text();
                if target.bom {
                    editor.insert(0, '\u{feff}');
                }
                let review = Resolution::review(&target.root, name, editor.as_bytes()).await?;
                Ok(Outcome::Review(Arc::new(review)))
            };
            let result = tokio::select! {
                _ = tx.closed() => return,
                result = tokio::time::timeout(Duration::from_secs(30), work) => match result {
                    Ok(result) => result.map_err(|error| error.to_string()),
                    Err(_) => Err("Git verification timed out.".into()),
                }
            };
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub fn poll_completion(&mut self, state: &mut VsrAppState, ctx: &Context) -> bool {
        if !self.completion.active() {
            return false;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            self.completion.cancel();
            return false;
        }
        if let Err(error) = self.available(state) {
            self.completion.fail(error.to_string());
            return false;
        }
        let Some(mut pending) = self.completion.pending.take() else { return false };
        let outcome = match pending.rx.try_recv() {
            Err(TryRecvError::Empty) => {
                self.completion.pending = Some(pending);
                ctx.request_repaint_after(Duration::from_millis(250));
                return false;
            }
            Err(TryRecvError::Closed) => Err("Git verification stopped.".to_owned()),
            Ok(result) => result,
        };
        ctx.request_repaint();
        if self.target(state, ctx).as_ref().ok() != Some(&pending.target) {
            self.completion.fail("The editor or repository changed. Nothing was staged.");
            return false;
        }
        match outcome {
            Ok(Outcome::Review(review)) => self.completion.review = Some((pending.target, review)),
            Ok(Outcome::Install(review, prepared, _lock)) => {
                match review.install(prepared, &mut state.git.current) {
                    Ok(()) => {
                        state.toast(
                            NotificationLevel::Info,
                            "Resolution staged. Finish the merge in Source Control.",
                        );
                        return true;
                    }
                    Err(error) => self.completion.fail(error.to_string()),
                }
            }
            Err(error) => self.completion.fail(error),
        }
        false
    }
}

pub(super) fn show(ui: &mut Ui, session: &Session) -> Action {
    let mut action = Action::None;
    if let Some((target, review)) = &session.completion.review {
        ui.strong("Review saved resolution");
        ui.label(format!("Repository: {}", text(&target.root.to_string_lossy())));
        ui.label(format!("File: {}", text(&review.name)));
        let (head, incoming) = review.commits();
        ui.label(format!("HEAD {}  ·  MERGE_HEAD {}", &head[..12], &incoming[..12]));
        let [base, ours, theirs] = &review.ids;
        ui.label(format!(
            "Base {}  ·  Current {}  ·  Incoming {}",
            &base[..12],
            &ours[..12],
            &theirs[..12]
        ));
        let encoding = if target.bom { "UTF-8 with BOM" } else { "UTF-8" };
        let eol = if review.normalized() { "CRLF saved, LF in Git" } else { "LF" };
        let end = if session.source.original().ends_with('\n') {
            "final newline"
        } else {
            "no final newline"
        };
        ui.label(format!("{encoding}  ·  {eol}  ·  {end}"));
        ui.label("Stage only the saved result below and close this editor. No commit or other files will be changed.");
        ui.horizontal_wrapped(|ui| {
            if ui.button("Back").clicked() {
                action = Action::CancelCompletion;
            }
            if ui.button("Stage Resolution").clicked() {
                action = Action::Stage;
            }
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spinner();
            ui.label("Verifying saved file and Git index…");
            if ui.button("Cancel").clicked() {
                action = Action::CancelCompletion;
            }
        });
    }
    action
}
