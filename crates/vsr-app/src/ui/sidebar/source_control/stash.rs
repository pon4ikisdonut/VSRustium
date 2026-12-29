//! Compact, repository-local list, message editor and explicit write review.
use super::{controls, ThemePalette, VsrAppState};
use crate::git_roots::stash::{self, Intent, Panel};
use egui::{Button, Frame, Label, Margin, RichText, ScrollArea, TextEdit, Ui};

enum Action {
    Refresh,
    Inspect(usize),
    Preview(Intent),
    Confirm,
    Cancel,
}

pub(super) fn show(ui: &mut Ui, state: &mut VsrAppState) -> bool {
    let opened = state.git.current.stash.open;
    Frame::new().inner_margin(Margin::symmetric(8, 3)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(!opened, "Changes").clicked() && opened {
                state.git.current.stash.leave();
            }
            if ui.selectable_label(opened, "Stashes").clicked() && !opened {
                stash::open(state, ui.ctx(), "git.stashApply");
            }
        });
    });
    if !state.git.current.stash.open {
        return false;
    }
    let Some(root) = state.git.current.root.clone() else { return false };
    let mut keyboard = false;
    let mut action = None;
    ui.push_id(("stashes", &root), |ui| {
        Frame::new().inner_margin(Margin::symmetric(10, 4)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 5.;
            let name = root.file_name().unwrap_or(root.as_os_str()).to_string_lossy();
            ui.add(Label::new(RichText::new(stash::visible(&name, 256)).strong()).truncate())
                .on_hover_text(stash::visible(&root.to_string_lossy(), 4096));
            let panel = &mut state.git.current.stash;
            let key = (panel.review.is_some(), panel.compose);
            ScrollArea::vertical().id_salt(key).auto_shrink([false, false]).show(ui, |ui| {
                let p = &state.palette;
                if let Some(notice) = &panel.notice {
                    let color = if notice.error { p.error_fg } else { p.side_bar_fg };
                    ui.add(Label::new(RichText::new(&notice.text).color(color)).wrap());
                }
                if let Some(text) = panel.progress() {
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(text);
                    });
                } else if panel.review.is_some() {
                    keyboard = true;
                    action = review(ui, panel, p);
                } else if panel.book.is_none() {
                    if ui.button("Refresh Stashes").clicked() {
                        action = Some(Action::Refresh);
                    }
                } else if panel.compose {
                    action = compose(ui, panel, &mut keyboard);
                } else {
                    action = list(ui, panel);
                }
            });
        });
    });
    if keyboard {
        controls::take_keyboard(state);
    }
    match action {
        Some(Action::Refresh) => stash::refresh(state, ui.ctx()),
        Some(Action::Inspect(index)) => stash::inspect::open(state, ui.ctx(), index),
        Some(Action::Preview(intent)) => stash::preview(state, ui.ctx(), intent),
        Some(Action::Confirm) => stash::confirm(state, ui.ctx()),
        Some(Action::Cancel) => state.git.current.stash.review = None,
        None => {}
    }
    true
}

fn compose(ui: &mut Ui, panel: &mut Panel, keyboard: &mut bool) -> Option<Action> {
    ui.strong("Stash Changes");
    let field = ui.add(
        TextEdit::singleline(&mut panel.message)
            .hint_text("Message (optional)")
            .char_limit(1024)
            .desired_width(f32::INFINITY),
    );
    if std::mem::take(&mut panel.focus) {
        field.request_focus();
    }
    *keyboard = field.has_focus();
    ui.checkbox(&mut panel.untracked, "Include untracked");
    ui.label(if panel.untracked {
        "Stash staged, unstaged and untracked files. Ignored files stay on disk."
    } else {
        "Stash staged and unstaged changes. Untracked files stay on disk."
    });
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        if ui.button("Review Changes").clicked() {
            action = Some(Action::Preview(panel.save_intent()));
        }
        if ui.button("Back").clicked() {
            panel.compose = false;
            panel.untracked = false;
            panel.notice = None;
        }
        if ui.button("Refresh").clicked() {
            action = Some(Action::Refresh);
        }
    });
    action
}

fn list(ui: &mut Ui, panel: &mut Panel) -> Option<Action> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        if ui.button("Stash Changes…").clicked() {
            panel.compose = true;
            panel.focus = true;
            panel.untracked = false;
            panel.notice = None;
        }
        if ui.button("Refresh").clicked() {
            action = Some(Action::Refresh);
        }
    });
    let book = panel.book.as_ref()?;
    if book.entries.is_empty() {
        ui.label("No stashes in this repository.");
        return action;
    }
    ui.label("View compares saved files without applying. Apply keeps the stash.");
    if book.truncated {
        ui.label(format!("Showing the latest {} stashes.", stash::MAX_STASHES));
    }
    for (index, entry) in book.entries.iter().enumerate() {
        ui.separator();
        ui.push_id((index, &entry.oid), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("stash@{{{index}}}"));
                ui.monospace(&entry.oid[..8]).on_hover_text(&entry.oid);
                if ui.small_button("View…").clicked() {
                    action = Some(Action::Inspect(index));
                }
                if ui.small_button("Apply…").clicked() {
                    action = Some(Action::Preview(Intent::Apply(index)));
                }
            });
            ui.add(Label::new(&entry.subject).truncate()).on_hover_text(&entry.subject);
        });
    }
    action
}

fn review(ui: &mut Ui, panel: &Panel, p: &ThemePalette) -> Option<Action> {
    let plan = panel.review.as_ref()?;
    let mut action = None;
    let button = match &plan.intent {
        Intent::Save { message, untracked } => {
            ui.strong("Review Stash");
            if !message.trim().is_empty() {
                ui.add(Label::new(message.trim()).wrap());
            }
            ui.label(if *untracked {
                "Move the listed changes, including untracked files, into a stash."
            } else {
                "Move the listed tracked changes into a stash. Untracked files stay on disk."
            });
            "Save Stash"
        }
        Intent::Apply(index) => {
            let entry = plan.book.entries.get(*index)?;
            ui.strong(format!("Apply stash@{{{index}}}?"));
            ui.add(Label::new(&entry.subject).wrap());
            ui.add(Label::new(RichText::new(&entry.oid).monospace().small()).wrap());
            ui.label("Restore the working files and staged changes. Git may report conflicts. The stash will be kept.");
            "Apply Stash"
        }
    };
    ui.separator();
    ui.strong("Worktree");
    ui.add(Label::new(stash::visible(&plan.book.root.to_string_lossy(), 4096)).wrap());
    ui.add(
        Label::new(format!("{} · {}", stash::visible(&plan.branch, 128), &plan.book.head[..12]))
            .wrap(),
    );
    ui.label("Local Git may run configured filters and hooks.");
    ui.horizontal_wrapped(|ui| {
        if ui
            .add(Button::new(RichText::new(button).color(p.accent_foreground)).fill(p.accent))
            .clicked()
        {
            action = Some(Action::Confirm);
        }
        if ui.button("Cancel").clicked() {
            action = Some(Action::Cancel);
        }
    });
    ui.separator();
    ui.strong(format!("Files ({})", plan.files.len()));
    for (name, change) in &plan.files {
        let label = if change.untracked {
            "Untracked"
        } else if change.staged {
            "Index"
        } else {
            "Tracked"
        };
        ui.add(Label::new(format!("{label} · {name}")).wrap());
    }
    action
}
