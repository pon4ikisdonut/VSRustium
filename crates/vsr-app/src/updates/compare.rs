//! Optional comparison with GitHub release metadata, separate from publisher
//! authentication. Never download, extract, execute or retain the chosen path.
use super::{manifest, Action, VsrAppState};
use egui::{Context, Ui};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tokio::sync::oneshot;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Expected {
    pub name: String,
    pub size: u64,
    pub digest: String,
}

#[derive(Default)]
pub(super) enum Comparison {
    #[default]
    Idle,
    Reading {
        read: Arc<AtomicU64>,
        result: oneshot::Receiver<Verdict>,
    },
    Complete(Verdict),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    Matched,
    Mismatch,
    WrongFile,
    Unreadable,
    Cancelled,
}

impl Verdict {
    fn message(self) -> &'static str {
        match self {
            Self::Matched => "The bytes read match GitHub’s SHA-256. Publisher unverified.",
            Self::Mismatch => "Size or SHA-256 differs from GitHub. Do not use this download.",
            Self::WrongFile => "Choose the file with the exact release name above.",
            Self::Unreadable => "Cannot read this file. Select an ordinary local file.",
            Self::Cancelled => "File comparison cancelled.",
        }
    }
}

impl Expected {
    /// Compare a bounded stream from the selected file. Only a fixed release
    /// basename can be opened. Check cancellation between reads and before EOF.
    pub(super) fn check(&self, path: &Path, mut progress: impl FnMut(u64) -> bool) -> Verdict {
        if !path.is_absolute()
            || path.file_name() != Some(self.name.as_ref())
            || Path::new(&self.name).file_name() != Some(self.name.as_ref())
        {
            return Verdict::WrongFile;
        }
        #[cfg(windows)]
        if !matches!(path.components().next(), Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
        {
            return Verdict::Unreadable;
        }
        let Some(dir) = path.parent() else {
            return Verdict::WrongFile;
        };
        if !progress(0) {
            return Verdict::Cancelled;
        }
        let Ok((mut file, size)) = manifest::open_file(dir, &self.name, manifest::MAX_ASSET) else {
            return Verdict::Unreadable;
        };
        if size != self.size {
            return Verdict::Mismatch;
        }
        let mut bytes = vec![0; 64 * 1024];
        let mut hash = Sha256::new();
        let mut total = 0;
        loop {
            let count = match file.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return Verdict::Unreadable,
            };
            total += count as u64;
            if total > size {
                return Verdict::Mismatch;
            }
            hash.update(&bytes[..count]);
            if !progress(total) {
                return Verdict::Cancelled;
            }
        }
        if total == size && format!("{:x}", hash.finalize()) == self.digest {
            Verdict::Matched
        } else {
            Verdict::Mismatch
        }
    }
}

impl Comparison {
    pub(super) fn choose(&mut self, state: &VsrAppState, ctx: &Context, expected: Expected) {
        let path = rfd::FileDialog::new()
            .set_title(format!("Compare {} with GitHub SHA-256", expected.name))
            .pick_file();
        let Some(path) = path else {
            *self = Self::Idle;
            return;
        };
        let (tx, result) = oneshot::channel();
        let read = Arc::new(AtomicU64::default());
        *self = Self::Reading { read: read.clone(), result };
        let repaint = ctx.clone();
        state.runtime.spawn_blocking(move || {
            let verdict = expected.check(&path, |count| {
                read.store(count, Ordering::Relaxed);
                !tx.is_closed()
            });
            if tx.send(verdict).is_ok() {
                repaint.request_repaint();
            }
        });
    }

    pub(super) fn poll(&mut self) {
        use oneshot::error::TryRecvError;
        if let Self::Reading { result, .. } = self {
            match result.try_recv() {
                Ok(verdict) => *self = Self::Complete(verdict),
                Err(TryRecvError::Closed) => *self = Self::Complete(Verdict::Unreadable),
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        expected: &Expected,
        enabled: bool,
        action: &mut Action,
    ) {
        ui.add(egui::Label::new(&expected.name).wrap().selectable(true));
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal_wrapped(|ui| {
                if let Self::Reading { read, .. } = self {
                    let done = read.load(Ordering::Relaxed) as f32 / expected.size as f32;
                    ui.add(egui::ProgressBar::new(done).desired_width(100.).show_percentage());
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                    if ui.button("Cancel").clicked() {
                        *action = Action::CancelComparison;
                    }
                } else if ui
                    .button("Compare File…")
                    .on_hover_text("Check a file against GitHub metadata. Publisher unverified.")
                    .clicked()
                {
                    *action = Action::Compare(expected.clone());
                }
                if ui.button("Copy SHA-256").on_hover_text(&expected.digest).clicked() {
                    ui.ctx().copy_text(expected.digest.clone());
                }
            });
        });
        if let Self::Complete(verdict) = self {
            ui.label(verdict.message());
        }
    }
}
