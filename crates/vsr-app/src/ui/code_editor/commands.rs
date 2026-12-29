//! Defer commands to the primary pane so mouse, paint and keyboard share one scan.

use egui::{Context, Event, Id, Ui};
use vsr_core::{DocumentId, LanguageId, NotificationLevel};
use vsr_editor::{Cursor, EditorDocument};

use super::{bracket, folding};
use crate::state::{TabContent, VsrAppState};

mod smart_select;
pub(crate) use smart_select::discard_stale_selection;

fn version(doc: &EditorDocument) -> (DocumentId, u64, LanguageId) {
    (doc.id, doc.version, doc.language)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Bracket(bool),
    Fold,
    Unfold,
    FoldRecursively,
    UnfoldRecursively,
    FoldLevel(usize),
    FoldAll,
    UnfoldAll,
}

// Multi-stroke folding defaults may also be prefixes of a user's longer binding.
fn fold_chord(id: &str) -> Option<Action> {
    match id {
        "editor.foldAll" => Some(Action::FoldAll),
        "editor.unfoldAll" => Some(Action::UnfoldAll),
        "editor.foldRecursively" => Some(Action::FoldRecursively),
        "editor.unfoldRecursively" => Some(Action::UnfoldRecursively),
        _ => match id.strip_prefix("editor.foldLevel")?.as_bytes() {
            [level @ b'1'..=b'7'] => Some(Action::FoldLevel(usize::from(*level - b'0'))),
            _ => None,
        },
    }
}

pub(crate) fn is_fold_chord(id: &str) -> bool {
    fold_chord(id).is_some()
}

const WAITING: &str = "Finding folding ranges…";

#[derive(Clone, Copy)]
struct Request {
    version: (DocumentId, u64, LanguageId),
    cursor: Cursor,
    action: Action,
    waiting: bool,
    pass: u64,
}

fn slot() -> Id {
    Id::new("editor-range-command")
}

pub(crate) fn request(state: &mut VsrAppState, ctx: &Context, id: &str) {
    let Some(doc) = state.active_doc() else {
        if is_fold_chord(id) {
            state.toast(NotificationLevel::Info, "Open a text editor to fold or unfold blocks.");
        }
        return;
    };
    let action = match id {
        "editor.action.smartSelect.expand" => return smart_select::change(state, ctx, true),
        "editor.action.smartSelect.shrink" => return smart_select::change(state, ctx, false),
        "editor.action.jumpToBracket" => Action::Bracket(false),
        "editor.action.selectToBracket" => Action::Bracket(true),
        "editor.fold" => Action::Fold,
        "editor.unfold" => Action::Unfold,
        _ => {
            let Some(action) = fold_chord(id) else { return };
            action
        }
    };
    if doc.cursors.len() != 1 && action != Action::UnfoldAll {
        if !matches!(action, Action::Bracket(_)) {
            state.toast(NotificationLevel::Info, "Use one cursor to fold or unfold a block.");
        }
        return;
    }
    let request = Request {
        version: version(doc),
        cursor: doc.primary_cursor(),
        action,
        waiting: false,
        pass: ctx.cumulative_pass_nr(),
    };
    ctx.data_mut(|d| d.insert_temp(slot(), Some(request)));
    ctx.request_repaint();
}

pub(super) fn apply(
    state: &mut VsrAppState,
    ui: &Ui,
    pane: Id,
    tab: usize,
    focused: bool,
    rows: usize,
) {
    let Some(mut req) = ui.data_mut(|d| d.remove_temp::<Option<Request>>(slot())).flatten() else {
        return;
    };
    let pass = ui.ctx().cumulative_pass_nr();
    let TabContent::Editor(doc) = &mut state.tabs[tab].content else { return };
    // The palette submits after paint. A background scan may take more passes,
    // but only while this exact editor and caret remain active, uninterrupted.
    if !focused
        || req.version != version(doc)
        || (req.action != Action::UnfoldAll && doc.cursors.as_slice() != [req.cursor])
        || pass.saturating_sub(req.pass) > 1
        || ui.input(|i| {
            !i.focused
                || (pass != req.pass
                    && i.events.iter().any(|e| {
                        matches!(
                            e,
                            Event::Key { pressed: true, .. }
                                | Event::PointerButton { pressed: true, .. }
                                | Event::Text(_)
                                | Event::Paste(_)
                                | Event::Cut
                                | Event::Ime(_)
                                | Event::MouseWheel { .. }
                        )
                    }))
        })
    {
        if req.waiting && state.status_toast.as_ref().is_some_and(|t| t.message == WAITING) {
            state.status_toast = None;
        }
        return;
    }
    let before = doc.primary_cursor();
    match req.action {
        Action::Bracket(select) => {
            let Some(result) = bracket::pair(ui, &state.runtime, pane, doc) else {
                req.pass = pass;
                ui.data_mut(|d| d.insert_temp(slot(), Some(req)));
                return;
            };
            let Some(pair) = *result else { return };
            bracket::navigate(doc, pair, select, rows);
        }
        Action::UnfoldAll => doc.folded_lines.clear(),
        action => {
            let Some(ranges) = folding::ranges(ui, &state.runtime, pane, doc) else {
                if !req.waiting {
                    state.toast(NotificationLevel::Info, WAITING);
                }
                req.waiting = true;
                req.pass = pass;
                ui.data_mut(|d| d.insert_temp(slot(), Some(req)));
                return;
            };
            if let Err(message) = folding::change(doc, action, &ranges) {
                state.toast(NotificationLevel::Info, message);
                return;
            }
        }
    }
    let moved = doc.primary_cursor() != before;
    state.reveal_target = Some((doc.id, doc.version, doc.cursor_position()));
    state.cursor_blink_epoch = std::time::Instant::now();
    if moved {
        state.completion_popup.open = false;
        state.invalidate_snippet_session();
    }
    if state.status_toast.as_ref().is_some_and(|t| t.message == WAITING) {
        state.status_toast = None;
    }
    ui.ctx().request_repaint();
}

#[test]
fn pending_large_fold_waits_for_the_painted_ranges_and_rejects_stale_results() -> anyhow::Result<()>
{
    use std::sync::{Arc, OnceLock};
    use vsr_editor::{FoldKind, FoldRange};
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.new_untitled_tab();
    let doc = state.active_doc_mut().unwrap();
    let text = format!("fn main() {{\n{}\n}}", " ".repeat(super::FULL_SYNTAX_LIMIT));
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::Rust, &text);
    doc.set_cursor_position(vsr_core::Position::new(1, 0));
    let ctx = Context::default();
    let pane = Id::new("fold-test");
    let paint = |state: &mut VsrAppState| {
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| apply(state, ui, pane, 0, true, 30));
        });
    };
    for (command, edit) in [
        ("editor.fold", true),
        ("editor.foldRecursively", true),
        ("editor.foldRecursively", false),
        ("editor.fold", false),
    ] {
        let doc = state.active_doc_mut().unwrap();
        doc.folded_lines.clear();
        doc.set_cursor_position(vsr_core::Position::new(1, 0));
        // Simulate the worker writing to the same cache used by the gutter.
        let key = Id::new(version(state.active_doc().unwrap()));
        let pending = Arc::new(OnceLock::new());
        ctx.data_mut(|d| d.insert_temp(pane.with("folds"), (key, pending.clone())));
        request(&mut state, &ctx, command);
        paint(&mut state);
        assert_eq!(state.status_toast.as_ref().unwrap().message, WAITING);
        let doc = state.active_doc_mut().unwrap();
        assert!(doc.folded_lines.is_empty());
        if edit {
            doc.insert_text("x");
            doc.set_cursor_position(vsr_core::Position::new(1, 0));
        }
        pending
            .set(Arc::new(vec![FoldRange { start_line: 0, end_line: 2, kind: FoldKind::Block }]))
            .unwrap();
        paint(&mut state);
        assert!(state.status_toast.is_none());
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.folded_lines.contains(&0), !edit);
        assert_eq!(doc.cursor_position().line, usize::from(edit));
    }
    Ok(())
}
