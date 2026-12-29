//! Normal frames take a copy-on-write snapshot. At most one write can own the
//! recovery file. Only explicit saves, discard or lock handoff wait for it.
use super::{capture, current_owner, requested, VsrAppState};
use anyhow::{ensure, Context, Result};
use std::sync::{mpsc, Mutex, MutexGuard};
use tokio::runtime::Runtime;
use vsr_workspace::FileLockGuard;

#[cfg(test)]
mod tests;

pub(crate) enum Progress {
    Idle,
    Writing,
    Saved(u64),
}

struct Pending {
    fingerprint: u64,
    completion: mpsc::Receiver<Result<()>>,
}

pub(crate) struct Owner {
    pub(super) lock: FileLockGuard,
    pending: Mutex<Option<Pending>>,
}

impl Owner {
    pub(super) fn new(lock: FileLockGuard) -> Self {
        Self { lock, pending: Mutex::default() }
    }

    fn pending(&self) -> MutexGuard<'_, Option<Pending>> {
        self.pending.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn start(
        &self,
        runtime: &Runtime,
        ctx: &egui::Context,
        fingerprint: u64,
        write: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let mut slot = self.pending();
        ensure!(slot.is_none(), "Another checkpoint is pending");
        let (tx, completion) = mpsc::channel();
        *slot = Some(Pending { fingerprint, completion });
        let ctx = ctx.clone();
        runtime.spawn_blocking(move || {
            let result = write();
            // The UI may be waiting here on exit. Signal before touching egui.
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        Ok(())
    }

    pub(crate) fn poll(&self) -> Result<Progress> {
        let mut slot = self.pending();
        let Some(job) = &*slot else { return Ok(Progress::Idle) };
        let fingerprint = job.fingerprint;
        let result = match job.completion.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return Ok(Progress::Writing),
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Recovery worker stopped"))
            }
            Ok(result) => result,
        };
        *slot = None;
        result.map(|()| Progress::Saved(fingerprint))
    }

    pub(super) fn finish(&self) -> Result<()> {
        let mut slot = self.pending();
        if let Some(job) = slot.take() {
            job.completion.recv().context("Recovery worker stopped")??;
        }
        Ok(())
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // Keep the owner lock alive through the final atomic rename, including
        // workspace switches that release local recovery for a remote session.
        if let Err(err) = self.finish() {
            tracing::warn!("Could not complete the previous recovery checkpoint: {err}");
        }
    }
}

pub(crate) fn start(state: &VsrAppState, ctx: &egui::Context, key: u64) -> Result<()> {
    ensure!(requested(state), "Hot exit is disabled");
    let (owner, path) = current_owner(state)?;
    let snapshot = capture(state, true);
    let history = state.recovery_history.clone();
    owner.start(&state.runtime, ctx, key, move || snapshot.write(&path, &history))
}
