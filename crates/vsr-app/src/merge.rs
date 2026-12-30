//! In-buffer Git and diff3 resolution. The modal owns the drafts. Only explicit
//! Apply, Undo and Save actions can mutate the editor or its backing file.
//! A separate reviewed action can stage one already saved resolution.
mod compare;
mod complete;
mod grid;
mod index;
mod session;
mod source;

#[cfg(test)]
mod tests;

use crate::{
    state::{Overlay, VsrAppState},
    theme::ThemePalette,
};
use compare::{Comparison, Pair};
use egui::{Button, Context, Id, Key, Modifiers, ScrollArea, Ui};
use session::{Confirm, Pick, Session};
use std::sync::{Arc, Mutex};

type Handle = Arc<Mutex<Session>>;

#[derive(Clone, Copy, Default)]
enum Action {
    #[default]
    None,
    Close,
    Reload,
    FetchBase,
    Apply,
    Undo,
    Finish,
    SaveResult,
    Review,
    Stage,
    CancelCompletion,
    Navigate(usize),
    Choose(Pick),
    Reset,
    Discard(Confirm),
}

fn id() -> Id {
    Id::new("merge-editor")
}

pub(crate) fn open_from_source_control(state: &mut VsrAppState) {
    let Some(path) = state.active_doc().and_then(|d| d.path.clone()) else { return };
    // A pull can introduce markers after the file was first opened. Focus
    // alone does not refresh an existing tab. Never replace local edits.
    if state.check_file_conflict(&path) && !state.reload_clean_buffer(&path) {
        state.toast(
            vsr_core::NotificationLevel::Warning,
            "File changed on disk. Review the editor changes before merging.",
        );
        return;
    }
    crate::actions::open_overlay(state, Overlay::MergeEditor);
}

pub(crate) fn protected_tab(ctx: &Context) -> Option<u64> {
    let handle = ctx.data(|data| data.get_temp::<Handle>(id()))?;
    let session = handle.lock().unwrap_or_else(|error| error.into_inner());
    Some(session.view_key().0)
}

pub(crate) fn intercept_close(ctx: &Context) -> bool {
    let Some(handle) = ctx.data(|data| data.get_temp::<Handle>(id())) else { return false };
    let mut session = handle.lock().unwrap_or_else(|error| error.into_inner());
    session.completion.cancel();
    if session.dirty() == 0 {
        drop(session);
        // If the native close opens Confirm Quit and the user cancels,
        // a subsequent merge must capture the newly active document.
        ctx.data_mut(|data| data.remove::<Handle>(id()));
        return false;
    }
    session.confirm = Some(Confirm::Quit);
    ctx.request_repaint();
    true
}

fn confirmation(ui: &mut Ui, session: &mut Session) -> Action {
    let confirm = session.confirm.unwrap();
    let (prompt, discard) = match confirm {
        Confirm::Close => ("Close without applying the unfinished results?", "Discard and Close"),
        Confirm::Quit => {
            ("Quit without applying the unfinished results?", "Discard Drafts and Quit")
        }
        Confirm::Reload => ("Replace these drafts with the active editor?", "Discard and Reload"),
        Confirm::Reset => ("Discard manual edits to this result?", "Discard Edits"),
    };
    ui.strong(prompt);
    ui.label("Resolutions already applied stay in the editor.");
    let mut action = Action::None;
    ui.horizontal_wrapped(|ui| {
        if ui.button("Keep Editing").clicked() {
            session.confirm = None;
        }
        if ui.button(discard).clicked() {
            action = Action::Discard(confirm);
        }
    });
    action
}

fn navigate(
    ui: &mut Ui,
    session: &Session,
    current: bool,
    state: &VsrAppState,
    action: &mut Action,
) {
    let count = session.source.hunks.len();
    ui.horizontal_wrapped(|ui| {
        if count > 0 {
            let mut number = session.index + 1;
            let prev = ui.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::F7));
            let next = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F7));
            if ui
                .add_enabled(number > 1, Button::new("Previous"))
                .on_hover_text("Shift+F7")
                .clicked()
                || prev
            {
                number = number.saturating_sub(1).max(1);
            }
            if ui.add_enabled(number < count, Button::new("Next")).on_hover_text("F7").clicked()
                || next
            {
                number = (number + 1).min(count);
            }
            ui.label("Conflict");
            ui.add(egui::DragValue::new(&mut number).range(1..=count))
                .on_hover_text("Choose a conflict number");
            let line = session.source.hunks[session.index].head + 1;
            ui.label(format!("of {count}  ·  Line {line}"));
            if number != session.index + 1 {
                *action = Action::Navigate(number - 1);
            }
        }
        if let Some(oid) = session.lookup.label() {
            ui.label(format!("Base  ·  {oid}"))
              .on_hover_text("Git index snapshot for this session. Nothing has been staged.");
        } else if session.lookup.loading() {
            ui.spinner();
            ui.label("Comparing the Git index…");
        } else if session.can_fetch_base(state)
            && ui.button("Load Base from Git")
                  .on_hover_text("Compare all conflict blocks with the three Git stages. The working file and index stay untouched.")
                  .clicked() {
            *action = Action::FetchBase;
        }
        if ui.add_enabled(current && session.can_undo(), Button::new("Undo Resolution")).clicked() {
            *action = Action::Undo;
        }
        if count == 0 && session.ready() && state.active_doc().is_some_and(|doc| doc.is_dirty()) {
            if ui.add_enabled(current, Button::new("Save and Finish"))
                .on_hover_text("Save and close without staging.").clicked() {
                *action = Action::Finish;
            }
            if ui.add_enabled(current, Button::new("Save Result"))
                .on_hover_text("Save the file and stay here to review it before staging.").clicked() {
                *action = Action::SaveResult;
            }
        }
        if count == 0 && session.source.problem.is_none() {
            let available = session.available(state);
            if ui.add_enabled(available.is_ok(), Button::new("Complete Merge…"))
                .on_hover_text("Review the saved file before staging it in a two-head Git merge.")
                .clicked() {
                *action = Action::Review;
            }
            if let Err(reason) = available {
                ui.label(reason.to_string());
            }
        }
    });
}

fn comparison(ui: &mut Ui, p: &ThemePalette, session: &mut Session, height: f32, key: Id) {
    let hunk = session.source.hunks[session.index];
    let mut pair = session.comparison.pair;
    ui.horizontal_wrapped(|ui| {
        if hunk.base.is_some() {
            ui.selectable_value(&mut pair, Pair::Both, "Current / Incoming");
            ui.selectable_value(&mut pair, Pair::BaseCurrent, "Base / Current");
            ui.selectable_value(&mut pair, Pair::BaseIncoming, "Base / Incoming");
        } else {
            ui.label("No Base in these markers.");
        }
        ui.label("! Changed   + One side only");
    });
    if pair != session.comparison.pair {
        session.comparison = Comparison::new(&session.source, session.index, pair);
    }
    let view = &mut session.comparison;
    if view.approximate {
        ui.label("Large conflict. The differing block is paired by line position.");
    }
    grid::headings(ui, p, &session.source, hunk, view);
    grid::show(
        ui,
        p,
        &session.source.text,
        &session.source.rows,
        Some(view),
        height,
        key.with(pair),
    );
}

fn result(
    ui: &mut Ui,
    p: &ThemePalette,
    session: &mut Session,
    current: bool,
    height: f32,
    key: Id,
    action: &mut Action,
) {
    let hunk = session.source.hunks[session.index];
    let draft = session.drafts.get_mut(&session.index).unwrap();
    let pick = draft.pick;
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(current && !draft.manual, |ui| {
            ui.horizontal_wrapped(|ui| {
                let mut left = pick.current();
                let mut right = pick.incoming();
                let a = ui.checkbox(&mut left, "Include Current");
                let b = ui.checkbox(&mut right, "Include Incoming");
                if a.changed() || b.changed() {
                    *action = Action::Choose(pick.toggle(left, right));
                }
                if ui.add_enabled(left && right, Button::new("Swap Order")).clicked() {
                    *action = Action::Choose(if pick == Pick::Both {
                        Pick::Reversed
                    } else {
                        Pick::Both
                    });
                }
                if hunk.base.is_some()
                    && ui.selectable_label(pick == Pick::Base, "Base only").clicked()
                {
                    *action = Action::Choose(Pick::Base);
                }
            });
        });
    });
    ui.horizontal_wrapped(|ui| {
        let choice = if draft.manual { "Manual edit" } else { pick.label() };
        ui.strong(format!("Result  ·  {choice}"));
        if draft.result.is_empty() {
            ui.label("Empty result deletes this block.");
        }
        if ui
            .add_enabled(current && !draft.invalid, Button::new("Apply Resolution"))
            .on_hover_text("Replace only this conflict in the editor buffer")
            .clicked()
        {
            *action = Action::Apply;
        }
        if ui.button("Copy Result").clicked() {
            ui.ctx().copy_text(draft.result.clone());
        }
        if draft.dirty() && current && ui.button("Reset Draft").clicked() {
            *action = Action::Reset;
        }
    });
    let editor = id().with("result");
    if std::mem::take(&mut session.reset_editor) {
        // Never let egui's per-field undo history cross a hunk boundary.
        egui::text_edit::TextEditState::default().store(ui.ctx(), editor);
        ui.memory_mut(|m| m.surrender_focus(editor));
    }
    if let Some(lines) = &draft.large {
        ui.label("Large result. Choose sides here, then edit in the main editor after applying.");
        grid::show(ui, p, &draft.result, lines, None, height, key.with("large"));
    } else {
        ScrollArea::vertical()
            .id_salt(key.with("result"))
            .max_height(height)
            .min_scrolled_height(32.)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let edit = egui::TextEdit::multiline(&mut draft.result)
                    .id(editor)
                    .code_editor()
                    .interactive(current)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY);
                if ui.add(edit).changed() {
                    draft.edited(&session.source, hunk);
                }
            });
    }
    if draft.invalid {
        ui.strong(
            "Remove conflict markers and NUL characters before applying. Your draft is kept.",
        );
    } else if draft.manual {
        ui.label("Reset the draft to change the selected sides.");
    }
}

fn body(
    ui: &mut Ui,
    state: &VsrAppState,
    session: &mut Session,
    current: bool,
    available: f32,
) -> Action {
    let p = &state.palette;
    let mut action = Action::None;
    if session.completion.active() {
        action = complete::show(ui, session);
        grid::show(
            ui,
            p,
            &session.source.text,
            &session.source.rows,
            None,
            (available - 190.).max(80.),
            id().with((session.view_key(), "saved")),
        );
        return action;
    }
    if !current {
        ui.strong("The editor changed. These results cannot be applied.");
        ui.horizontal_wrapped(|ui| {
            ui.label("Copy any drafts you want to keep.");
            if ui.button("Reload Active Editor").clicked() {
                action = Action::Reload;
            }
        });
    }
    navigate(ui, session, current, state, &mut action);
    if let Some(error) = &session.completion.error {
        ui.strong(format!("Nothing staged. {error}"));
    }
    if let Some(error) = &session.lookup.error {
        ui.label(error);
    }
    let key = id().with(session.view_key());
    if session.source.hunks.is_empty() {
        if let Some(line) = session.source.problem {
            ui.strong(format!("Unrecognized, nested or incomplete markers at line {line}. Repair them in the editor first."));
        } else if current && session.ready() && state.active_doc().is_some_and(|doc| doc.is_dirty())
        {
            ui.label("No remaining conflicts. Review this result before saving.");
        } else {
            ui.label("No conflict markers found. Complete Merge checks the saved file and the three Git stages.");
        }
        grid::show(
            ui,
            p,
            &session.source.text,
            &session.source.rows,
            None,
            (available - 80.).max(80.),
            key.with("review"),
        );
    } else {
        let reserved = if ui.available_width() < 530. { 265. } else { 165. };
        let height = ((available - reserved) / 2.).clamp(75., 365.);
        comparison(ui, p, session, height, key);
        result(ui, p, session, current, height, key, &mut action);
    }
    action
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    // get_temp clones the handle, never the document, diff or editable drafts.
    let cached = ctx.data(|d| d.get_temp::<Handle>(id()));
    let handle =
        cached.or_else(|| Session::new(state).map(|session| Arc::new(Mutex::new(session))));
    let Some(handle) = handle else {
        let dialog = egui::Modal::new(id()).show(ctx, |ui| {
            ui.heading("Merge Editor");
            ui.label("Open a UTF-8 text file with Git conflict markers. Binary and malformed files cannot be merged here.");
            ui.button("Close").clicked()
        });
        if dialog.inner || dialog.should_close() {
            state.overlay = Overlay::None;
        }
        return;
    };
    let mut session = handle.lock().unwrap_or_else(|error| error.into_inner());
    session.poll_base(state);
    let current = session.current(state);
    let escape = ctx.input(|input| input.key_pressed(Key::Escape));
    let height = (ctx.screen_rect().height() - 94.).max(80.);
    let modal = egui::Modal::new(id()).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 48.).clamp(140., 1240.));
        if session.confirm.is_some() {
            return confirmation(ui, &mut session);
        }
        // A modal remembers its last content height. Give the outer scroll area
        // room to grow after a short conflict or a discard confirmation.
        ui.set_max_height(height + 56.);
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            ui.heading("Merge Editor");
            close = ui.button("Close").clicked();
            if session.dirty() > 0 {
                ui.strong(format!("{} unfinished", session.dirty()));
            }
            ui.add(egui::Label::new(&session.name).truncate());
        });
        ui.separator();
        let action = ScrollArea::vertical()
            .id_salt("merge-content")
            .max_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| body(ui, state, &mut session, current, height))
            .inner;
        if close {
            Action::Close
        } else {
            action
        }
    });
    let mut close = false;
    let mut reload = false;
    let action = if escape || modal.should_close() {
        if session.completion.active() {
            Action::CancelCompletion
        } else if session.confirm.take().is_some() {
            Action::None
        } else {
            Action::Close
        }
    } else {
        modal.inner
    };
    if !matches!(action, Action::None) {
        ctx.request_repaint();
    }
    match action {
        Action::None => {}
        Action::Close if session.dirty() > 0 => session.confirm = Some(Confirm::Close),
        Action::Close | Action::Discard(Confirm::Close | Confirm::Quit) => close = true,
        Action::Reload if session.dirty() > 0 => session.confirm = Some(Confirm::Reload),
        Action::Reload | Action::Discard(Confirm::Reload) => reload = true,
        Action::Reset if session.drafts[&session.index].manual => {
            session.confirm = Some(Confirm::Reset)
        }
        Action::Reset | Action::Discard(Confirm::Reset) => session.choose(Pick::Current),
        Action::FetchBase => session.fetch_base(state, ctx),
        Action::Navigate(index) => session.navigate(index),
        Action::Choose(pick) => {
            if !session.drafts[&session.index].manual {
                session.choose(pick);
            }
        }
        Action::Apply => {
            session.apply(state);
        }
        Action::Undo => {
            session.completion.cancel();
            session.undo(state);
        }
        Action::Finish => close = session.finish(state),
        Action::SaveResult => {
            session.completion.cancel();
            // Save rules may have trimmed or inserted a newline. Review the
            // updated buffer, never the pre-save draft.
            reload = session.finish(state) && !session.verify(state);
        }
        Action::Review => session.start_completion(state, ctx, false),
        Action::Stage => session.start_completion(state, ctx, true),
        Action::CancelCompletion => session.completion.cancel(),
    }
    if matches!(action, Action::Discard(_)) {
        session.confirm = None;
    }
    if close || reload {
        session.completion.cancel();
    } else {
        close = session.poll_completion(state, ctx);
    }
    drop(session);
    if close || reload {
        ctx.data_mut(|data| data.remove::<Handle>(id()));
        ctx.memory_mut(|m| m.surrender_focus(id().with("result")));
        if close {
            state.overlay = Overlay::None;
            if matches!(action, Action::Discard(Confirm::Quit)) {
                crate::actions::execute_command(state, ctx, "workbench.action.quit");
            }
        }
    } else {
        ctx.data_mut(|data| data.insert_temp(id(), handle));
    }
}
