//! nbformat 4 editing, native static PNG output and opt-in local Python execution.
mod bridge;
mod cells;
mod clear;
mod interpreter;
mod keys;
mod output;
mod output_edits;
mod png;
mod run_all;

use crate::jsonc::{member_range, top_level_tokens};
use crate::state::{Overlay, VsrAppState};
use bridge::Execution;
use keys::Action;
use output::Preview;
use serde_json::Value;
use std::sync::Arc;

const MAX_FILE: usize = 4 * 1024 * 1024;
const MAX_CELL: usize = 128 * 1024;
const MAX_OUTPUT: usize = 32 * 1024;

fn parse(text: &str) -> Option<Value> {
    if text.len() > MAX_FILE {
        return None;
    }
    let book: Value = serde_json::from_str(text).ok()?;
    (book.get("nbformat")?.as_u64()? == 4 && book.get("cells")?.is_array()).then_some(book)
}

fn multiline(value: &Value, sep: &str) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_owned());
    }
    let mut body = String::new();
    for (i, part) in value.as_array()?.iter().enumerate() {
        if i > 0 {
            body.push_str(sep);
        }
        body.push_str(part.as_str()?);
    }
    Some(body)
}

// The source has already passed strict JSON parsing. Patch values in place so
// opening, previewing, or editing code never normalizes unknown MIME bundles,
// metadata, key spellings or the formatting of other cells.
fn apply_result(
    mut text: String,
    index: usize,
    edited: &str,
    reply: Option<&Value>,
) -> Option<String> {
    if edited.len() > MAX_CELL || text.len() > MAX_FILE {
        return None;
    }
    let cells = member_range(&text, "cells").ok()??;
    let array = &text[cells.clone()];
    let span = top_level_tokens(array).skip(1).step_by(2).nth(index)?;
    let start = cells.start + span.start;
    let object = &array[span];
    let updated = patch_cell(object, edited, reply)?;
    text.replace_range(start..start + object.len(), &updated);
    (text.len() <= MAX_FILE).then_some(text)
}

fn patch_cell(object: &str, edited: &str, reply: Option<&Value>) -> Option<String> {
    let source = member_range(object, "source").ok()??;
    let original: Value = serde_json::from_str(&object[source.clone()]).ok()?;
    let mut changes = Vec::new();
    if multiline(&original, "")? != edited {
        let value = if original.is_array() {
            Value::Array(edited.split_inclusive('\n').map(Value::from).collect())
        } else {
            Value::from(edited)
        };
        changes.push((source, value.to_string()));
    }
    if let Some(reply) = reply {
        changes.extend(output_edits::for_reply(object, reply)?);
    }
    changes.sort_unstable_by_key(|(span, _)| std::cmp::Reverse(span.start));
    let mut text = object.to_owned();
    for (span, value) in changes {
        text.replace_range(span, &value);
    }
    (text.len() <= MAX_FILE).then_some(text)
}

#[derive(Clone, Default)]
struct Draft {
    binding: Option<egui::Id>,
    book: Option<Arc<Value>>,
    exec: Execution,
    preview: Preview,
    index: usize,
    edited: Option<String>,
    markdown_preview: bool,
    apply_error: bool,
    menu: Option<cells::Menu>,
    focus_source: bool,
    split_chord: Option<f64>,
    confirm_close: bool,
    quit_after_close: bool,
    batch: Option<run_all::Batch>,
    batch_error: Option<String>,
}

fn caret(ctx: &egui::Context, editor: egui::Id) -> Option<usize> {
    let range = egui::TextEdit::load_state(ctx, editor)?.cursor.char_range()?;
    (range.primary.index == range.secondary.index).then_some(range.primary.index)
}

fn binding(state: &VsrAppState) -> egui::Id {
    egui::Id::new((
        "notebook",
        state.active_tab,
        state.active_doc().map(|doc| (doc.id, doc.version, &doc.path)),
    ))
}

fn slot() -> egui::Id {
    egui::Id::new("notebook-draft")
}

// The document checkpoint cannot restore cell drafts, replies or kernel
// state. Keep this modal in place until the user decides to discard them.
pub(crate) fn intercept_close(ctx: &egui::Context) -> bool {
    let Some(mut draft) = ctx.data_mut(|d| d.remove_temp::<Draft>(slot())) else {
        return false;
    };
    let edited = draft.edited.as_ref().is_some_and(|text| {
        draft
            .book
            .as_deref()
            .and_then(|book| book["cells"].get(draft.index))
            .and_then(|cell| multiline(&cell["source"], ""))
            .as_ref()
            != Some(text)
    });
    if !edited
        && draft.exec.kernel.is_none()
        && !draft.exec.busy()
        && draft.exec.reply.is_none()
        && draft.batch.is_none()
    {
        return false;
    }
    draft.confirm_close = true;
    draft.quit_after_close = true;
    ctx.data_mut(|d| d.insert_temp(slot(), draft));
    ctx.request_repaint();
    true
}

// Release the kernel, pending reply and textures when the overlay goes away.
pub(crate) fn dismiss(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<Draft>(slot()));
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &egui::Context) {
    if state.overlay != Overlay::Notebook || state.lsp_picker_open() || state.should_quit {
        return;
    }
    let id = binding(state);
    // Take ownership instead of cloning an entire reply on every frame.
    let mut draft = ctx
        .data_mut(|d| d.remove_temp::<Draft>(slot()))
        .filter(|draft| draft.binding == Some(id))
        .unwrap_or_default();
    let workspace = run_all::workspace(state);
    if let Some(batch) = &mut draft.batch {
        batch.check_workspace(&workspace, &mut draft.exec);
    }
    let running = draft.exec.busy();
    draft.exec.poll(ctx);
    draft.focus_source |= running && !draft.exec.busy();
    let mut applied = false;
    let prompting = draft.exec.prompt_open()
        || draft.menu.is_some()
        || draft.confirm_close
        || draft.batch.is_some();
    let batch_visible = draft.batch.is_some() && !draft.confirm_close;
    let mut batch_intent = run_all::Intent::Wait;
    let mut can_advance = false;
    let mut protect = false;
    let mut structure = None;
    let mut next_caret = None;
    let mut approval = None;
    let mut escape = false;
    let editor_id = id.with(("notebook-source", draft.index));
    let dialog = egui::Modal::new(id).show(ctx, |ui| {
        let layer = ui.layer_id();
        let covered = ui.memory(|m| m.any_popup_open()
            || m.top_modal_layer().is_some_and(|top| top != layer));
        let shortcut = if covered {
            ui.disable();
            draft.split_chord = None;
            None
        } else {
            escape = prompting && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            let ready = draft.binding.is_some() && !running;
            let source = !draft.markdown_preview && ui.memory(|m| m.has_focus(editor_id));
            keys::take(ui, ready && !prompting, ready && matches!(draft.menu, Some(cells::Menu::Actions)), source && !prompting, &mut draft.split_chord)
        };
        ui.set_width((ctx.screen_rect().width() - 60.).clamp(240., 960.));
        // A modal remembers the small loading frame. Allow it to grow when
        // decoding finishes or a run needs a confirmation.
        ui.set_max_height((ctx.screen_rect().height() - 42.).max(100.));
        let top = ui.cursor().top();
        ui.heading("Jupyter Notebook");
        if draft.confirm_close {
            let discard = if draft.quit_after_close {
                ui.label("Discard unapplied cell edits and results and continue quitting?");
                ui.weak("Changes already applied stay in the document.");
                "Discard and Quit"
            } else {
                ui.label("Close this notebook editor and discard unapplied edits and results?");
                "Discard and Close"
            };
            if draft.exec.kernel.is_some() {
                ui.weak("Closing the editor also stops the kernel.");
            }
            if ui.button("Keep Editing").clicked() {
                draft.confirm_close = false;
                draft.quit_after_close = false;
            }
            return ui.button(discard).clicked();
        }
        if let (Some(batch), Some(doc)) = (&mut draft.batch, state.active_doc()) {
            can_advance = !covered && !ui.input(|i| i.viewport().close_requested());
            if !can_advance {
                ui.disable();
            }
            batch_intent = batch.show(ui, &mut draft.exec, doc);
            return false;
        }
        if draft.menu.is_some() {
            if let (Some(doc), Some(items)) = (state.active_doc(), draft.book.as_deref().and_then(|b| b["cells"].as_array())) {
                // A late kernel result or pending edit must never be discarded
                // by confirming a menu opened for an otherwise clean cell.
                if running || draft.exec.busy() || draft.exec.reply.is_some() || draft.exec.prompt_open()
                    || draft.edited.as_ref().is_some_and(|edited| {
                        items.get(draft.index).and_then(|cell| multiline(&cell["source"], "")).as_ref() != Some(edited)
                    })
                {
                    draft.menu = None;
                    return false;
                }
                egui::ScrollArea::vertical()
                    .id_salt("notebook-cell-actions")
                    .max_height(ui.available_height())
                    .show(ui, |ui| {
                        let cursor = if draft.markdown_preview { None } else { caret(ctx, editor_id) };
                        structure = cells::menu(ui, &mut draft.menu, draft.index, items, doc, shortcut, cursor);
                    });
            }
            return false;
        }
        if prompting {
            let cwd = state
                .active_doc()
                .and_then(|doc| doc.path.as_deref())
                .and_then(|p| p.parent())
                .map(|p| p.to_owned());
            if let Some(code) = draft.edited.as_deref() {
                approval = draft.exec.prompt(ui, code, cwd.as_deref()).map(|python| (python, cwd));
            } else {
                draft.exec.cancel_prompt();
            }
            return false;
        }
        if draft.split_chord.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_secs(2));
            ui.weak("Split Cell · press Ctrl+Shift+\\ to finish the chord");
        } else {
            ui.weak("Shift+Enter applies without running · Alt+↑/↓ changes cells");
        }
        let Some(doc) = state.active_doc_mut() else {
            ui.label("Open a notebook first.");
            return ui.button("Close").clicked();
        };
        let book = draft.book.get_or_insert_with(|| {
            Arc::new(
                (doc.buffer.len_bytes() <= MAX_FILE)
                    .then(|| parse(&doc.buffer.text()))
                    .flatten()
                    .unwrap_or_default(),
            )
        });
        let Some(cells) = book["cells"].as_array() else {
            ui.label("Expected a Jupyter nbformat 4 document up to 4 MiB.");
            return ui.button("Close").clicked();
        };
        let index = draft.index;
        let source = cells.get(index).and_then(|cell| multiline(&cell["source"], ""));
        let markdown = cells.get(index).is_some_and(|cell| cell["cell_type"] == "markdown")
            && source.as_ref().is_some_and(|s| s.len() <= MAX_CELL);
        draft.focus_source |= draft.edited.is_none();
        let dirty = draft.exec.busy()
            || draft.exec.reply.is_some()
            || (draft.edited.is_some() && draft.edited != source);
        if shortcut == Some(Action::Split) {
            if dirty {
                draft.batch_error = Some("Apply or revert the cell before splitting.".into());
            } else if let Some(at) = caret(ctx, editor_id) {
                structure = Some(cells::Command::Reshape(cells::Reshape::Split(at)));
                return false;
            } else {
                draft.batch_error = Some("Place the cursor in the source without selecting text.".into());
            }
        }
        let close = ui
            .horizontal_wrapped(|ui| {
                let close = ui.button("Close").clicked();
                // The source editor processes input below these controls.
                // A menu or review must not consume a same-frame draft change.
                let ready = !dirty && !running && !ui.input(|i| i.events.iter().any(|e| matches!(e,
                    egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Cut | egui::Event::Ime(_)
                )));
                if ui
                    .add_enabled(ready, egui::Button::new("Cells"))
                    .on_hover_text("Add, copy, split, join, move or delete cells, or clear outputs. In Cells, Alt+Shift+↑/↓ copies a cell.")
                    .on_disabled_hover_text("Finish execution and apply or revert the cell first.")
                    .clicked()
                {
                    draft.menu = Some(cells::Menu::Actions);
                }
                if let Some(scope) = run_all::buttons(ui, index, cells.len(), ready && draft.exec.kernel.is_none()) {
                    draft.batch_error = None;
                    match run_all::Batch::prepare(doc.buffer.text(), book, workspace, scope) {
                        Ok(batch) => {
                            draft.batch = Some(batch);
                            draft.exec.review_batch();
                        }
                        Err(error) => draft.batch_error = Some(error.to_string()),
                    }
                }
                if markdown {
                    ui.add_space(4.);
                    if shortcut == Some(Action::Run) {
                        draft.markdown_preview = !draft.markdown_preview;
                        draft.focus_source = !draft.markdown_preview;
                    }
                    draft.focus_source |= ui.selectable_value(&mut draft.markdown_preview, false, "Source").clicked();
                    ui.selectable_value(&mut draft.markdown_preview, true, "Preview")
                        .on_hover_text("Ctrl+Enter switches between source and preview.");
                }
                close
            })
            .inner;
        if let Some(message) = &draft.batch_error {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
        if draft.menu.is_some() || draft.batch.is_some() || close {
            protect = dirty;
            return close;
        }
        let Some(cell) = cells.get(index) else {
            ui.label("Empty notebook. Open Cells to add the first cell.");
            draft.exec.shutdown_control(ui);
            return close;
        };
        let has_next = index + 1 < cells.len();
        let mut advance = shortcut == Some(Action::ApplyNext);
        ui.horizontal_wrapped(|ui| {
            let previous = ui.add_enabled(!dirty && index > 0, egui::Button::new("Previous"))
                .on_hover_text("Previous cell (Alt+↑)").clicked();
            let next = ui.add_enabled(!dirty && has_next, egui::Button::new("Next"))
                .on_hover_text("Next cell (Alt+↓)").clicked();
            if !dirty && index > 0 && (previous || shortcut == Some(Action::Previous)) {
                draft.index -= 1;
            } else if !dirty && has_next && (next || shortcut == Some(Action::Next)) {
                draft.index += 1;
            }
            if has_next && source.as_ref().is_some_and(|s| s.len() <= MAX_CELL) {
                advance |= ui.add_enabled(!draft.exec.busy(), egui::Button::new("Apply & Next"))
                    .on_hover_text("Shift+Enter applies edits and any result, then moves to the next cell. Does not run code.")
                    .clicked();
            }
            ui.strong(format!(
                "Cell {} of {} · {}",
                index + 1,
                cells.len(),
                cell["cell_type"].as_str().unwrap_or("unknown")
            ));
        });
        if index != draft.index {
            draft.batch_error = None;
            draft.exec.leave_cell();
            draft.preview.clear();
            draft.edited = None;
            draft.markdown_preview = false;
            draft.apply_error = false;
            ctx.request_repaint();
            return close;
        }
        if cell["cell_type"] != "code" || source.as_ref().is_none_or(|s| s.len() > MAX_CELL) {
            draft.exec.shutdown_control(ui);
        }
        let Some(source) = source.filter(|s| s.len() <= MAX_CELL) else {
            ui.label("Unsupported cell source or larger than 128 KiB.");
            return close;
        };
        let edited = draft.edited.get_or_insert_with(|| source.clone());
        // Keep Interrupt reachable even for long cells or large output.
        let run = cell["cell_type"] == "code"
            && (draft.exec.controls(ui, edited) || shortcut == Some(Action::Run));
        let height = ctx.screen_rect().height() - (ui.cursor().top() - top) - 100.;
        let preview = markdown && draft.markdown_preview;
        egui::ScrollArea::vertical()
            .id_salt((id, index, preview))
            .max_height(height.max(60.))
            .show(ui, |ui| {
                draft.exec.show_status(ui);
                if preview {
                    if edited.trim().is_empty() {
                        ui.weak("Empty Markdown cell. Choose Source to edit.");
                    } else {
                        crate::preview::body(ui, edited);
                    }
                    return;
                }
                if draft.focus_source && ui.is_enabled() && !draft.exec.busy() {
                    ui.memory_mut(|m| m.request_focus(editor_id));
                    draft.focus_source = false;
                }
                let editor = ui.add_enabled(
                    !draft.exec.busy(),
                    egui::TextEdit::multiline(edited)
                        .id(editor_id)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(6)
                        .char_limit(MAX_CELL),
                );
                if editor.changed() {
                    draft.batch_error = None;
                    draft.exec.leave_cell();
                    draft.apply_error = false;
                }
                if !markdown {
                    draft.preview.show(ui, book, index, draft.exec.reply.as_ref());
                }
            });
        if run && !covered && !draft.exec.prompt_open() {
            draft.exec.request_run(edited);
            ctx.request_repaint();
        }
        let mut apply = advance;
        if !draft.exec.busy() && !draft.exec.prompt_open() && (*edited != source || draft.exec.reply.is_some()) {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Revert Cell").clicked() {
                    edited.clone_from(&source);
                    draft.exec.leave_cell();
                    draft.apply_error = false;
                    draft.focus_source = true;
                }
                apply |= ui.button("Apply Cell").on_hover_text("Keep edits and results in the document. Undo in the text editor.").clicked();
            });
        }
        protect = draft.exec.busy() || *edited != source || draft.exec.reply.is_some();
        if apply && !run && !draft.exec.busy() && !draft.exec.prompt_open() {
            if protect {
                if let Some(text) = apply_result(doc.buffer.text(), index, edited, draft.exec.reply.as_deref()) {
                    let original = doc.buffer.text();
                    if text != original {
                        if !advance {
                            next_caret = caret(ctx, editor_id);
                        }
                        cells::commit(doc, vsr_editor::EditOp::new(0, original, text));
                    }
                    draft.exec.leave_cell();
                    applied = true;
                } else {
                    draft.apply_error = true;
                }
            }
            if advance && has_next && (applied || !protect) {
                draft.index += 1;
                draft.batch_error = None;
                draft.exec.leave_cell();
                draft.preview.clear();
                draft.edited = None;
                draft.markdown_preview = false;
                draft.apply_error = false;
                ctx.request_repaint();
            }
        }
        if draft.apply_error && !applied {
            ui.colored_label(
                ui.visuals().error_fg_color,
                "Cannot apply cell. Check size limits and duplicate JSON fields.",
            );
        }
        close
    });
    let dismiss = escape || dialog.should_close();
    if batch_visible {
        if let (Some(batch), Some(doc)) = (&mut draft.batch, state.active_doc_mut()) {
            if can_advance {
                if dismiss {
                    batch_intent = run_all::Intent::Cancel;
                }
                if !matches!(batch_intent, run_all::Intent::Wait | run_all::Intent::Pause)
                    || (running && !draft.exec.busy())
                {
                    ctx.request_repaint();
                }
                let apply = matches!(batch_intent, run_all::Intent::Apply);
                match batch.update(batch_intent, &mut draft.exec, doc) {
                    Ok(true) => {}
                    Ok(false) => {
                        applied = apply;
                        draft.batch = None;
                    }
                    Err(error) => {
                        draft.batch_error = Some(error.to_string());
                        draft.batch = None;
                        draft.exec.cancel_prompt();
                        draft.exec.reply = None;
                    }
                }
            }
        }
    } else if prompting && dismiss {
        draft.menu = None;
        draft.confirm_close = false;
        draft.quit_after_close = false;
        draft.exec.cancel_prompt();
    } else if let Some(action) = structure {
        let reshape = matches!(action, cells::Command::Reshape(_));
        if dismiss
            || binding(state) != id
            || ctx.input(|i| i.viewport().close_requested() || !i.focused)
        {
            draft.menu = None;
        } else if let (Some(doc), Some(book)) = (state.active_doc_mut(), draft.book.as_deref()) {
            match action.apply(doc, book, draft.index) {
                Ok((selected, cursor)) => {
                    draft.index = selected;
                    next_caret = cursor;
                    draft.menu = None;
                    draft.markdown_preview = false;
                    draft.exec.leave_cell();
                    applied = true;
                }
                Err(error) if reshape => draft.menu = Some(cells::Menu::Blocked(error.to_string())),
                Err(_) => draft.menu = Some(cells::Menu::Error),
            }
        }
    } else if let (Some((python, cwd)), Some(code)) = (approval, draft.edited.as_deref()) {
        draft.exec.approve(python, code, cwd);
    }
    if applied {
        if let Some(at) = next_caret {
            use egui::text::{CCursor, CCursorRange};
            let mut field = egui::text_edit::TextEditState::default();
            field.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(at))));
            field.store(ctx, binding(state).with(("notebook-source", draft.index)));
            draft.focus_source = true;
            ctx.request_repaint();
        }
        state.invalidate_snippet_session();
        draft.batch_error = None;
        draft.book = None;
        draft.edited = None;
        draft.preview = Preview::default();
        draft.apply_error = false;
    }
    if prompting
        && !draft.exec.prompt_open()
        && draft.menu.is_none()
        && !draft.confirm_close
        && draft.batch.is_none()
    {
        draft.focus_source = true;
    }
    let close = dialog.inner || (!prompting && dismiss);
    if close && protect && !applied {
        draft.confirm_close = true;
        ctx.request_repaint();
    } else if close {
        state.overlay = Overlay::None;
        if draft.quit_after_close {
            drop(draft);
            crate::actions::execute_command(state, ctx, "workbench.action.quit");
        }
        return;
    }
    draft.binding = Some(binding(state));
    ctx.data_mut(|d| d.insert_temp(slot(), draft));
}

#[cfg(test)]
mod tests;
