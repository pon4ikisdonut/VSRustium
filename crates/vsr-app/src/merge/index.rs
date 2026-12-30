//! The Git index is consulted only on request. The result is a snapshot for
//! this merge session. Closing the editor drops the reader and any subprocess.
pub(super) mod read;
#[cfg(test)]
mod tests;

use super::{session::Session, source::Source};
use crate::{git_roots::stash::visible, state::VsrAppState};
use egui::Context;
use std::{path::PathBuf, sync::Weak, time::Duration};
use tokio::sync::oneshot::{self, error::TryRecvError};

struct Snapshot {
    oid: String,
    values: Vec<String>,
}

struct Pending {
    root: PathBuf,
    workspace: Weak<()>,
    receiver: oneshot::Receiver<Result<Snapshot, String>>,
}

#[derive(Default)]
pub(super) struct Lookup {
    pending: Option<Pending>,
    snapshot: Option<Snapshot>,
    pub error: Option<String>,
}

impl Lookup {
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }

    pub fn label(&self) -> Option<&str> {
        self.snapshot.as_ref().map(|snapshot| &snapshot.oid[..12])
    }

    pub fn remove(&mut self, index: usize) -> Option<String> {
        self.pending = None;
        self.error = None;
        self.snapshot.as_mut().map(|snapshot| snapshot.values.remove(index))
    }

    pub fn restore(&mut self, index: usize, value: Option<String>) {
        if let (Some(snapshot), Some(value)) = (&mut self.snapshot, value) {
            snapshot.values.insert(index, value);
        }
    }

    pub fn reattach(&self, source: &mut Source) -> bool {
        self.snapshot
            .as_ref()
            .is_none_or(|snapshot| source.add_index_rows(&snapshot.oid, &snapshot.values))
    }
}

impl Session {
    pub fn can_fetch_base(&self, state: &VsrAppState) -> bool {
        self.current(state)
            && !self.can_undo()
            && !self.lookup.loading()
            && self.lookup.snapshot.is_none()
            && !self.source.hunks.is_empty()
            && self.source.hunks.len() <= read::MAX_CONFLICTS
            && self.source.hunks.iter().all(|h| h.base.is_none())
            && self.source.rows.document_lines <= read::MAX_LINES
            && self.source.text.len() <= read::MAX_VIEW
            && state.active_doc().is_some_and(|doc| {
                !doc.is_dirty()
                    && doc
                        .path
                        .as_ref()
                        .and_then(|path| state.git.for_path(path))
                        .is_some_and(|(_, repo)| !repo.busy)
            })
    }

    pub fn fetch_base(&mut self, state: &VsrAppState, ctx: &Context) {
        if !self.can_fetch_base(state) || !self.verify(state) {
            return;
        }
        let doc = state.active_doc().unwrap();
        let buffer = doc.buffer.clone();
        let marker_size = self.source.marker_size;
        let bom = doc.encoding == vsr_editor::EncodingInfo::Utf8Bom;
        let path = doc.path.clone().unwrap();
        let root = state.git.for_path(&path).unwrap().0.clone();
        let (mut sender, receiver) = oneshot::channel();
        self.lookup.error = None;
        self.lookup.pending =
            Some(Pending { root: root.clone(), workspace: state.git.session(), receiver });
        let ctx = ctx.clone();
        state.runtime.spawn(async move {
            let work = async {
                let mut text = buffer.text();
                // The editor stores a leading UTF-8 BOM separately from the rope.
                if bom {
                    text.insert(0, '\u{feff}');
                }
                read::load(&root, &path, &text, marker_size).await
            };
            let result = tokio::select! {
                _ = sender.closed() => return,
                outcome = tokio::time::timeout(Duration::from_secs(20),work) => match outcome {
                    Ok(result) => result.map_err(|error| visible(&error.to_string(), 240)),
                    Err(_) => Err("Git comparison timed out.".to_owned()),
                }
            };
            if sender.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub fn poll_base(&mut self, state: &VsrAppState) {
        let Some(mut pending) = self.lookup.pending.take() else { return };
        let valid = self.current(state)
            && state.git.valid(&pending.workspace)
            && state.active_doc().is_some_and(|doc| {
                !doc.is_dirty()
                    && doc
                        .path
                        .as_ref()
                        .and_then(|path| state.git.for_path(path))
                        .is_some_and(|(root, repo)| *root == pending.root && !repo.busy)
            });
        if !valid {
            self.lookup.error =
                Some("The document or Git selection changed. Review it again.".into());
            return;
        }
        match pending.receiver.try_recv() {
            Err(TryRecvError::Empty) => self.lookup.pending = Some(pending),
            Err(TryRecvError::Closed) => {
                self.lookup.error = Some("The Git comparison stopped.".into())
            }
            Ok(Err(message)) => self.lookup.error = Some(message),
            Ok(Ok(snapshot)) => {
                if self.verify(state) && self.source.add_index_rows(&snapshot.oid, &snapshot.values)
                {
                    self.lookup.snapshot = Some(snapshot);
                } else {
                    self.lookup.error = Some("The conflict changed during comparison.".into());
                }
            }
        }
    }
}
