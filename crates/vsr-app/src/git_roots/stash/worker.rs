//! The worker owns the editor locks. Ask the UI to revalidate the active
//! repository and drafts after inspection, immediately before dispatching Git.
use super::{
    git::{self, Inventory},
    panel_for, validate_selection, Intent, Notice, Pending, Review,
};
use crate::state::{AsyncMessage, ConflictState, TabContent, VsrAppState};
use anyhow::{ensure, Context as _, Result};
use egui::Context;
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::{oneshot, OwnedMutexGuard};
use tokio::time::timeout;
use vsr_core::NotificationLevel;

const INSPECT: Duration = Duration::from_secs(30);
const EXPIRED: &str = "Stash inspection expired. Review a smaller change set.";

pub(super) enum Request {
    Load,
    Preview(Arc<Inventory>, Intent),
    Reserve(Arc<Review>, OwnedMutexGuard<()>),
}

enum Update {
    Book(Arc<Inventory>),
    Review(Arc<Review>),
    Recheck(Arc<Review>, oneshot::Sender<Result<()>>),
    Finished { review: Arc<Review>, notice: Notice, book: Option<Arc<Inventory>> },
}

pub struct Reply {
    ctx: Context,
    session: Weak<()>,
    ticket: Weak<()>,
    root: PathBuf,
    result: Result<Update>,
}

pub(super) fn start(state: &mut VsrAppState, ctx: &Context, request: Request) {
    let Some(root) = state.git.current.root.clone() else { return };
    let progress = match &request {
        Request::Load => "Reading stashes…",
        Request::Preview(..) => "Checking changes…",
        Request::Reserve(..) => "Verifying reviewed changes…",
    };
    let pending = Pending { ticket: Arc::new(()), progress, writing: false };
    let ticket = Arc::downgrade(&pending.ticket);
    state.git.current.stash.pending = Some(pending);
    let session = state.git.session();
    let tx = state.async_tx.clone();
    let ctx = ctx.clone();
    state.runtime.spawn(async move {
        let valid = || session.strong_count() > 0 && ticket.strong_count() > 0;
        if !valid() {
            return;
        }
        let deliver = |result| {
            if !valid() {
                return;
            }
            let reply = Reply {
                ctx: ctx.clone(),
                session: session.clone(),
                ticket: ticket.clone(),
                root: root.clone(),
                result,
            };
            let _ = tx.send(AsyncMessage::GitStash(Box::new(reply)));
            ctx.request_repaint();
        };
        let result = request.perform(&root, valid, &deliver).await;
        deliver(result);
    });
}

impl Request {
    async fn perform(
        self,
        root: &std::path::Path,
        valid: impl Fn() -> bool,
        deliver: &impl Fn(Result<Update>),
    ) -> Result<Update> {
        match self {
            Self::Load => {
                let book = timeout(INSPECT, Inventory::read(root)).await.context(EXPIRED)??;
                Ok(Update::Book(Arc::new(book)))
            }
            Self::Preview(book, intent) => {
                let plan =
                    timeout(INSPECT, Review::prepare(book, intent)).await.context(EXPIRED)??;
                Ok(Update::Review(Arc::new(plan)))
            }
            Self::Reserve(review, _write) => {
                let _locks = timeout(INSPECT, async {
                    let plan = review.clone();
                    let locks = tokio::task::spawn_blocking(move || plan.lock()).await??;
                    review.verify(&valid).await?;
                    Ok::<_, anyhow::Error>(locks)
                })
                .await
                .context(EXPIRED)??;
                // Do not park an editor lock in an unread UI message. A blocked
                // or closed window cancels this request and releases all locks.
                let (tx, rx) = oneshot::channel();
                deliver(Ok(Update::Recheck(review.clone(), tx)));
                let approval = timeout(Duration::from_secs(2), rx)
                    .await
                    .context("Stash approval expired. Review again.")?
                    .context("Stash request cancelled.")?;
                approval?;
                review.book.check_location()?;
                ensure!(valid(), "Stash request cancelled.");
                // Never terminate a process that may be updating the worktree.
                let result = review.run().await;
                let (book, notice) = timeout(INSPECT, async {
                    let book = Inventory::read(root).await.ok().map(Arc::new);
                    let notice = report(&review, result, book.as_deref()).await;
                    (book, notice)
                })
                .await
                .unwrap_or_else(|_| (None, Notice {
                    error: true,
                    text: "Git finished. Verification timed out. Check the stash list and files before retrying.".into(),
                }));
                Ok(Update::Finished { review, notice, book })
            }
        }
    }
}

async fn report(review: &Review, result: Result<()>, after: Option<&Inventory>) -> Notice {
    if review.book.check_identity().is_err() {
        return Notice {
            error: true,
            text: "Repository replaced during the operation. Review the files in Git.".into(),
        };
    }
    let mut error = true;
    let text = match (&review.intent, result) {
        (Intent::Save { .. }, Ok(())) => {
            if let Some(new) = after
                .filter(|book| book.entries != review.book.entries)
                .and_then(|book| book.entries.first())
            {
                let short = &new.oid[..12];
                match review.verify_saved(&new.oid).await {
                    Ok(()) => {
                        error = false;
                        let count = review.files.len();
                        let unit = if count == 1 { "file" } else { "files" };
                        format!("Saved {count} {unit} in stash {short}.")
                    }
                    Err(err) => {
                        format!("Check stash {short} and working files before retrying. {err:#}")
                    }
                }
            } else {
                "Git finished, but a new stash could not be verified. Refresh before retrying."
                    .into()
            }
        }
        (Intent::Save { .. }, Err(err)) => {
            format!("Stash failed. Check the list and working files before retrying. {err:#}")
        }
        (Intent::Apply(index), outcome) => {
            let entry = &review.book.entries[*index];
            let short = &entry.oid[..12];
            let kept = if after.is_some_and(|book| book.entries.iter().any(|e| e.oid == entry.oid))
            {
                "Stash kept."
            } else {
                "Refresh to check the stash list."
            };
            match outcome {
                Ok(()) => {
                    error = false;
                    format!("Applied {short}. {kept}")
                }
                Err(err) => {
                    let conflicts = git::read(&review.book.root, &["ls-files", "--unmerged", "-z"])
                        .await
                        .is_ok_and(|rows| !rows.is_empty());
                    let message = if conflicts {
                        "Resolve conflicts under Changes → Merge Changes."
                    } else {
                        "Apply failed. Some files may have changed."
                    };
                    format!("{message} {kept} {err:#}")
                }
            }
        }
    };
    Notice { error, text }
}

impl Reply {
    pub(crate) fn deliver(self, state: &mut VsrAppState) {
        let Self { ctx, session, ticket, root, result } = self;
        if !state.git.valid(&session) {
            return;
        }
        let Some(repo) = panel_for(state, &root) else { return };
        let panel = &mut repo.stash;
        if !panel.pending.as_ref().is_some_and(|p| ticket.ptr_eq(&Arc::downgrade(&p.ticket))) {
            return;
        }
        if !matches!(result, Ok(Update::Recheck(..))) {
            panel.pending = None;
        }
        match result {
            Err(err) => {
                panel.error(format!("{err:#}"));
                state.refresh_git(Some(&root));
            }
            Ok(Update::Book(book)) => panel.book = Some(book),
            Ok(Update::Review(review)) => match validate_selection(state, &ctx, &review) {
                Ok(()) => state.git.current.stash.review = Some(review),
                Err(err) => {
                    if let Some(repo) = panel_for(state, &root) {
                        repo.stash.error(err.to_string());
                    }
                }
            },
            Ok(Update::Recheck(review, tx)) => {
                let approved = validate_selection(state, &ctx, &review);
                if approved.is_ok() {
                    if let Some(job) = &mut state.git.current.stash.pending {
                        job.writing = true;
                        job.progress = "Updating the worktree…";
                    }
                }
                let _ = tx.send(approved);
            }
            Ok(Update::Finished { review, notice, book }) => {
                if !notice.error && matches!(review.intent, Intent::Save { .. }) {
                    if let Intent::Save { message, .. } = &review.intent {
                        if panel.message == *message {
                            panel.message.clear();
                        }
                    }
                    panel.untracked = false;
                    panel.compose = false;
                }
                panel.book = book;
                let level =
                    if notice.error { NotificationLevel::Error } else { NotificationLevel::Info };
                let message = format!("{}: {}", repo.label, git::visible(&notice.text, 160));
                panel.notice = Some(notice);
                state.toast(level, message);
                refresh_documents(state, &review);
                state.refresh_git(Some(&root));
            }
        }
    }
}

fn refresh_documents(state: &mut VsrAppState, review: &Review) {
    let root = &review.book.root;
    if review.book.check_identity().is_err() {
        return;
    }
    let paths =
        review.files.keys().map(|name| root.join(name)).collect::<std::collections::BTreeSet<_>>();
    let open = state
        .tabs
        .iter()
        .filter_map(|tab| {
            let TabContent::Editor(doc) = &tab.content else { return None };
            let path = doc.path.as_ref()?;
            paths.contains(path).then(|| (path.clone(), doc.is_dirty()))
        })
        .collect::<Vec<_>>();
    for (path, dirty) in open {
        state.git_blame_cache.remove(&path);
        if state.check_file_conflict(&path)
            && !dirty
            && matches!(state.conflict_state(&path), Some(ConflictState::Modified(_)))
            && path.canonicalize().as_ref().ok() == Some(&path)
        {
            state.reload_clean_buffer(&path);
        }
        state.spawn_git_gutter(&path);
    }
}
