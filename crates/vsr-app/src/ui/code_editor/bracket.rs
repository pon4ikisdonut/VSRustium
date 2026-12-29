//! Navigate with the same cached pair that the primary editor paints.

use std::sync::Arc;

use egui::{Context, Event, Id, Ui};
use vsr_core::{DocumentId, LanguageId};
use vsr_editor::{BracketMatch, Cursor, EditorDocument};

use crate::state::{TabContent, VsrAppState};

fn version(doc: &EditorDocument) -> (DocumentId, u64, LanguageId) {
    (doc.id, doc.version, doc.language)
}

pub(super) fn pair(
    ui: &Ui,
    runtime: &tokio::runtime::Runtime,
    pane: Id,
    doc: &EditorDocument,
) -> Option<Arc<Option<BracketMatch>>> {
    let caret = doc.primary_cursor().head;
    super::cached_scan(
        ui,
        runtime,
        pane.with("brackets"),
        Id::new(version(doc)).with(caret),
        &doc.buffer,
        move |buffer| vsr_editor::find_matching_bracket(buffer, caret),
    )
}

#[derive(Clone, Copy)]
struct Request {
    version: (DocumentId, u64, LanguageId),
    cursor: Cursor,
    select: bool,
    pass: u64,
}

fn slot() -> Id {
    Id::new("editor-bracket-navigation")
}

pub(crate) fn request(state: &VsrAppState, ctx: &Context, select: bool) {
    let Some(doc) = state.active_doc() else { return };
    // The pair cache covers only the primary caret. Keep multicursor edits intact.
    let [cursor] = doc.cursors.as_slice() else { return };
    let request =
        Request { version: version(doc), cursor: *cursor, select, pass: ctx.cumulative_pass_nr() };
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
        || doc.cursors.as_slice() != [req.cursor]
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
        return;
    }
    let Some(result) = pair(ui, &state.runtime, pane, doc) else {
        req.pass = pass;
        ui.data_mut(|d| d.insert_temp(slot(), Some(req)));
        return; // cached_scan requests a repaint when ready.
    };
    let Some(pair) = *result else { return };
    // A bracket under the caret takes precedence over one just before it,
    // including the closing bracket in an empty pair.
    let reverse = req.cursor.head >= pair.close_char;
    let old_line = doc.cursor_position().line;
    if req.select {
        let end = doc.buffer.char_to_pos(pair.close_char + 1);
        if reverse {
            doc.set_selection(end, pair.open_pos);
        } else {
            doc.set_selection(pair.open_pos, end);
        }
    } else {
        doc.set_cursor_position(if reverse { pair.open_pos } else { pair.close_pos });
    }
    let target = doc.cursor_position();
    if old_line != target.line {
        doc.scroll.first_visible_line = target.line.saturating_sub(rows / 2);
    }
    state.reveal_target = Some((doc.id, doc.version, target));
    state.cursor_blink_epoch = std::time::Instant::now();
    state.completion_popup.open = false;
    state.invalidate_snippet_session();
}

#[test]
fn pending_large_pair_only_moves_the_unchanged_focused_caret() -> anyhow::Result<()> {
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
    let text = format!("()[]{}", " ".repeat(super::FULL_SYNTAX_LIMIT));
    *doc = EditorDocument::from_text(doc.id, None, LanguageId::PlainText, &text);
    let ctx = Context::default();
    let pane = Id::new("test-pane");
    let paint = |state: &mut VsrAppState, focused| {
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| apply(state, ui, pane, 0, focused, 30));
        });
    };
    // Control completion of the real per-pane cache without scheduling races.
    let pending = Arc::new(std::sync::OnceLock::new());
    let key = Id::new(version(doc)).with(0usize);
    ctx.data_mut(|d| d.insert_temp(pane.with("brackets"), (key, pending.clone())));
    request(&state, &ctx, false);
    paint(&mut state, true);
    assert_eq!(state.active_doc().unwrap().primary_cursor(), Cursor::collapsed(0));
    pending.set(Arc::new(state.active_doc().unwrap().matching_bracket())).unwrap();
    state.active_doc_mut().unwrap().cursors[0] = Cursor::collapsed(2);
    paint(&mut state, true);
    assert_eq!(state.active_doc().unwrap().primary_cursor(), Cursor::collapsed(2));
    state.active_doc_mut().unwrap().cursors[0] = Cursor::collapsed(0);
    request(&state, &ctx, false);
    paint(&mut state, false);
    paint(&mut state, true);
    assert_eq!(state.active_doc().unwrap().primary_cursor(), Cursor::collapsed(0));
    request(&state, &ctx, false);
    paint(&mut state, true);
    assert_eq!(state.active_doc().unwrap().primary_cursor(), Cursor::collapsed(1));
    Ok(())
}
