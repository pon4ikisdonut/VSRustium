//! Navigate errors, warnings and information across the current editor or
//! project. Open buffers win over cached workspace reports. Task locations
//! and closed files are rechecked on a worker before changing editors.
mod targets;
#[cfg(test)]
mod tests;

use super::{local_text, TabContent, VsrAppState};
use crate::tasks::problems;
use egui::{Context, Event};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use vsr_core::{Diagnostic, DocumentId, NotificationLevel};
use vsr_editor::Cursor;

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct Markers {
    visible: Option<Visible>,
    unavailable: Option<(Spot, Choice)>,
    pending: Option<Pending>,
}

struct Spot {
    tab: u64,
    document: DocumentId,
    version: u64,
    caret: Cursor,
}

impl Spot {
    fn new(state: &VsrAppState) -> Option<Self> {
        let doc = state.active_doc()?;
        let [caret] = doc.cursors.as_slice() else { return None };
        Some(Self { tab: state.active_tab?, document: doc.id, version: doc.version, caret: *caret })
    }

    fn current(&self, state: &VsrAppState) -> bool {
        state.active_tab == Some(self.tab)
            && state.active_doc().is_some_and(|doc| {
                doc.id == self.document
                    && doc.version == self.version
                    && doc.cursors.as_slice() == [self.caret]
            })
    }
}

struct Pending {
    start: Instant,
    origin: Spot,
    root: PathBuf,
    task: Option<problems::Jump>,
    choice: Choice,
    rx: oneshot::Receiver<Option<local_text::Loaded>>,
}

struct Choice {
    path: Option<PathBuf>,
    tab: Option<u64>,
    index: usize,
    report: Diagnostic,
    count: (usize, usize),
    all_files: bool,
}

impl Choice {
    fn current(&self, state: &VsrAppState) -> bool {
        let list = if let Some(id) = self.tab {
            let Some(tab) = state.tabs.iter().find(|t| t.id == id) else { return false };
            let TabContent::Editor(doc) = &tab.content else { return false };
            if doc.path != self.path {
                return false;
            }
            &doc.diagnostics
        } else {
            let Some(path) = &self.path else { return false };
            if state.tabs.iter().any(
                |t| matches!(&t.content,TabContent::Editor(doc) if doc.path.as_ref()==Some(path)),
            ) {
                return false;
            }
            let Some(list) = state.workspace_diagnostics.get(path) else { return false };
            list
        };
        list.get(self.index) == Some(&self.report)
    }
}

struct Visible {
    target: Spot,
    choice: Choice,
}

fn visible(state: &VsrAppState) -> Option<&Choice> {
    let v = state.markers.visible.as_ref()?;
    (v.target.current(state)
        && state.active_doc()?.diagnostics.get(v.choice.index) == Some(&v.choice.report))
    .then_some(&v.choice)
}

pub(crate) fn details(state: &VsrAppState) -> Option<(&Diagnostic, usize, usize, bool)> {
    let spot = visible(state)?;
    Some((&spot.report, spot.count.0, spot.count.1, spot.all_files))
}

pub(crate) fn dismiss(state: &mut VsrAppState) {
    state.markers = Markers::default();
}

pub(crate) fn navigate(state: &mut VsrAppState, ctx: &Context, forward: bool, all_files: bool) {
    if state.markers.pending.is_some() {
        return;
    }
    let Some(origin) = Spot::new(state) else {
        state
            .toast(NotificationLevel::Info, "Place one cursor in a text editor to visit problems.");
        return;
    };
    let choice = match targets::choose(state, forward, all_files) {
        Ok(choice) => choice,
        Err(message) => {
            dismiss(state);
            state.toast(NotificationLevel::Info, message);
            return;
        }
    };
    dismiss(state);
    ctx.memory_mut(|m| m.stop_text_input());
    state.activate_tab(origin.tab);
    state.find_bar.open = false;
    state.find_bar.request_focus = false;
    state.completion_popup.open = false;
    state.hover_popup = None;
    state.signature_help = None;
    if choice.tab.is_some() && !problems::owns(&choice.report) {
        reveal(state, origin, choice);
        return;
    }
    let Some(path) = choice.path.clone() else { return };
    let Some(root) = targets::root(state, &path).map(ToOwned::to_owned) else { return };
    let task = if problems::owns(&choice.report) {
        let Some(jump) = problems::Jump::prepare(state, &path) else {
            problems::stale(state, &path);
            return;
        };
        Some(jump)
    } else {
        None
    };
    let task_check = task.clone();
    let (tx, rx) = oneshot::channel();
    state.markers.pending = Some(Pending { start: Instant::now(), origin, root, task, choice, rx });
    ctx.request_repaint_after(TIMEOUT);
    let ctx = ctx.clone();
    state.runtime.spawn_blocking(move || {
        if tx.is_closed() {
            return;
        }
        let result = local_text::read(&path).filter(|(_, snapshot)| {
            task_check.as_ref().is_none_or(|jump| jump.current(&path, snapshot))
        });
        if tx.send(result).is_ok() {
            ctx.request_repaint();
        }
    });
}

fn reveal(state: &mut VsrAppState, origin: Spot, choice: Choice) {
    let Some(tab) = choice.tab else { return };
    state.select_tab(tab);
    state.jump_to(Some(origin.tab), choice.report.range.start);
    if let Some(target) = Spot::new(state) {
        state.markers.visible = Some(Visible { target, choice });
    }
}

pub(crate) fn poll(state: &mut VsrAppState, ctx: &Context) {
    if state.markers.unavailable.as_ref().is_some_and(|(origin, _)| !origin.current(state)) {
        state.markers.unavailable = None;
    }
    if state.markers.visible.is_some() && visible(state).is_none() {
        state.markers.visible = None;
    }
    let Some(mut pending) = state.markers.pending.take() else { return };
    if !pending.origin.current(state)
        || !state.editor_focused
        || state.terminal_focused
        || state.find_bar.open
        || crate::app::editing_text_field(ctx)
        || crate::app::modal_input_active(state, ctx)
        || ctx.input(|i| {
            !i.focused
                || i.pointer.any_pressed()
                || i.events.iter().any(|e| {
                    matches!(
                        e,
                        Event::Key { pressed: true, .. }
                            | Event::PointerButton { .. }
                            | Event::Text(_)
                            | Event::Paste(_)
                            | Event::Ime(_)
                            | Event::Cut
                    )
                })
        })
    {
        return;
    }
    let result = match pending.rx.try_recv() {
        Ok(result) => result,
        Err(oneshot::error::TryRecvError::Empty) if pending.start.elapsed() < TIMEOUT => {
            state.markers.pending = Some(pending);
            return;
        }
        _ => {
            state.toast(NotificationLevel::Warning, "Could not read the problem location in time.");
            state.markers.unavailable = Some((pending.origin, pending.choice));
            return;
        }
    };
    let Some(path) = pending.choice.path.as_ref() else { return };
    if !pending.choice.current(state)
        || targets::root(state, path) != Some(pending.root.as_path())
        || pending.task.as_ref().is_some_and(|jump| !jump.valid(state, path))
    {
        return;
    }
    let Some((bytes, snapshot)) = result else {
        if pending.task.is_some() {
            problems::stale(state, path);
        } else {
            state.toast(
                NotificationLevel::Warning,
                "Cannot open this problem. Use F8 to continue. Only regular UTF-8 files up to 2 MiB can open.",
            );
            state.markers.unavailable = Some((pending.origin, pending.choice));
        }
        return;
    };
    if pending.choice.tab.is_none() {
        pending.choice.tab = Some(state.register_file(path.to_owned(), &bytes, snapshot));
    }
    reveal(state, pending.origin, pending.choice);
}
