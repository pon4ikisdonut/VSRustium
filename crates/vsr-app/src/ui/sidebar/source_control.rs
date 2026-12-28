mod stash;

use std::path::Path;

use egui::{Align2, FontId, Key, Modifiers, TextEdit, UiBuilder};
use vsr_git::GitFileState;

use super::{
    controls, execute_command, explorer_button, header_bar, icons, section_header, spawn_git_diff,
    spawn_git_op, vec2, Align, GitFileChange, GitOp, Layout, Rect, RichText, ScrollArea, Sense,
    Stroke, Ui, VsrAppState, ROW,
};
use crate::theme::ThemePalette;

#[derive(Clone, Default)]
struct SourceView {
    collapsed: bool,
    hide_staged: bool,
    hide_changes: bool,
    hide_conflicts: bool,
    confirm: Option<GitOp>,
}

pub(super) fn show_source_control(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let id = ui.id().with(("scm", &state.git.current.root));
    let mut view = ui.data_mut(|d| d.remove_temp::<SourceView>(id)).unwrap_or_default();
    ui.spacing_mut().item_spacing.y = 0.0;
    header_bar(ui, &p, "SOURCE CONTROL", |ui| {
        if state.git.current.root.is_some() {
            let more = explorer_button(ui, &p, '\u{ea7c}', "Views and More Actions…");
            controls::popup(ui, &more, |ui| {
                if ui.selectable_label(!view.collapsed, "Changes").clicked() {
                    view.collapsed = !view.collapsed;
                }
                if ui.button("Collapse All").clicked() {
                    view.hide_conflicts = true;
                    view.hide_changes = true;
                    view.hide_staged = true;
                }
                if ui.button("Expand All").clicked() {
                    view.collapsed = false;
                    view.hide_conflicts = false;
                    view.hide_changes = false;
                    view.hide_staged = false;
                }
            });
        } else if explorer_button(ui, &p, '\u{eb37}', "Refresh").clicked() {
            state.spawn_git_discover();
        }
    });
    if state.git.multiple() && select_repository(ui, state) {
        view.confirm = None;
        ui.data_mut(|d| d.insert_temp(id, view));
        ui.ctx().request_repaint();
        return;
    }
    let Some(repo) = state.git.current.root.clone() else {
        egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 6)).show(ui, |ui| {
            let message = if state.git.discovering {
                "Looking for Git repositories…"
            } else if state.workspace_root.is_some() {
                "No Git repositories found in the open folders."
            } else {
                "Open a folder containing a Git repository to use source control."
            };
            ui.label(RichText::new(message).size(13.0).color(p.side_bar_fg));
            ui.add_space(10.0);
            let button = egui::Button::new(RichText::new("Open Folder").color(p.accent_foreground))
                .fill(p.accent)
                .min_size(vec2(ui.available_width(), 26.0));
            if ui.add(button).clicked() {
                execute_command(state, ui.ctx(), "workbench.action.files.openFolder");
            }
        });
        return;
    };

    if stash::show(ui, state) {
        view.confirm = None;
        ui.data_mut(|d| d.insert_temp(id, view));
        return;
    }
    let (header, toggle) = section_header(ui, &p, "CHANGES", !view.collapsed, 76.0, false);
    if toggle {
        view.collapsed = !view.collapsed;
    }
    let mut toolbar = actions(ui, header.shrink2(vec2(6.0, 0.0)), "changes");
    let more = explorer_button(&mut toolbar, &p, '\u{ea7c}', "Repository Actions…");
    controls::popup(&toolbar, &more, |ui| repository_menu(ui, state));
    if explorer_button(&mut toolbar, &p, '\u{eb37}', "Refresh").clicked() {
        state.spawn_git_discover();
    }
    let mut commit = explorer_button(&mut toolbar, &p, '\u{eab2}', "Commit").clicked();

    let message_id = id.with("commit-message");
    if !view.collapsed {
        repository(ui, state, &repo);
        egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 4)).show(ui, |ui| {
            commit |= commit_editor(ui, state, message_id);
            ui.add_space(6.0);
            commit |= commit_button(ui, &p, &mut state.git.current.amend);
            if let Some(err) = &state.git.current.error {
                ui.add_space(5.0);
                ui.colored_label(p.error_fg, err);
            }
        });
        let mut pending = None;
        let mut open = None;
        ScrollArea::vertical().id_salt("changes").auto_shrink([false, false]).show(ui, |ui| {
            let status = &state.git.current.snapshot.status;
            for (name, hidden, items, other) in [
                ("Merge Changes", &mut view.hide_conflicts, &status.conflicted[..], &[][..]),
                ("Staged Changes", &mut view.hide_staged, &status.staged[..], &[][..]),
                ("Changes", &mut view.hide_changes, &status.unstaged[..], &status.untracked[..]),
            ] {
                let total = items.len() + other.len();
                if total == 0 {
                    continue;
                }
                let staged = name == "Staged Changes";
                if group_header(ui, &p, name, total, hidden, staged) {
                    pending = Some(if staged { GitOp::UnstageAll } else { GitOp::StageAll });
                }
                if !*hidden {
                    for entry in items.iter().chain(other) {
                        change_row(ui, &p, entry, staged, &mut pending, &mut open);
                    }
                }
            }
            if status.is_clean() {
                egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 8)).show(ui, |ui| {
                    let msg = if state.git.current.busy {
                        "Refreshing…"
                    } else {
                        "Working tree clean."
                    };
                    ui.label(RichText::new(msg).size(12.0).color(p.muted_fg));
                });
            }
        });
        if let Some(op) = pending {
            if matches!(op, GitOp::Discard(_)) {
                view.confirm = Some(op);
            } else {
                spawn_git_op(state, op);
            }
        }
        if let Some((path, staged)) = open {
            if let OpenChange::Diff(staged) = staged {
                spawn_git_diff(state, path, staged);
            } else {
                if state.open_file(&repo.join(path)).is_some()
                    && matches!(staged, OpenChange::Merge)
                {
                    crate::merge::open_from_source_control(state);
                }
            }
        }
    }

    if commit {
        if state.git.current.amend {
            let msg = state.git.current.commit_message.trim();
            view.confirm = Some(GitOp::Amend((!msg.is_empty()).then(|| msg.to_owned())));
        } else if state.git.current.commit_message.trim().is_empty() {
            view.collapsed = false;
            ui.memory_mut(|m| m.request_focus(message_id));
            controls::take_keyboard(state);
        } else {
            execute_command(state, ui.ctx(), "git.commit");
        }
    }
    if let Some(op) = &view.confirm {
        controls::take_keyboard(state);
        let (action, message) = match op {
            GitOp::Discard(path) => (
                "Discard Changes",
                format!("Discard the unstaged changes in “{path}”? This cannot be undone."),
            ),
            _ => (
                "Amend",
                "Amend the last commit? This rewrites the current commit and changes its ID."
                    .to_owned(),
            ),
        };
        if let Some(confirmed) = controls::confirmation(ui, &p, action, &message) {
            if confirmed {
                spawn_git_op(state, op.clone());
            }
            view.confirm = None;
        }
    }
    ui.data_mut(|d| d.insert_temp(id, view));
}

fn actions(ui: &mut Ui, rect: Rect, id: &str) -> Ui {
    let mut bar = ui.new_child(
        UiBuilder::new().id_salt(id).max_rect(rect).layout(Layout::right_to_left(Align::Center)),
    );
    bar.spacing_mut().item_spacing.x = 0.0;
    bar
}

fn repository_menu(ui: &mut Ui, state: &mut VsrAppState) {
    for (glyph, name, command) in [
        ('\u{ec1d}', "Fetch", "git.fetch"),
        ('\u{eb40}', "Pull", "git.pull"),
        ('\u{eb41}', "Push", "git.push"),
        ('\u{ec26}', "Stash Changes…", "git.stash"),
        ('\u{ec28}', "Apply Stash…", "git.stashApply"),
        ('\u{ea60}', "Stage All Changes", "git.stageAll"),
        ('\u{eb3b}', "Unstage All Changes", "git.unstageAll"),
        ('\u{eb37}', "Refresh", "git.refresh"),
    ] {
        if matches!(command, "git.stash" | "git.stageAll" | "git.refresh") {
            ui.separator();
        }
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
        if response.hovered() {
            ui.painter().rect_filled(rect, 3, state.palette.list_active_selection_bg);
        }
        icons::codicon(
            ui.painter(),
            rect.left_center() + vec2(12.0, 0.0),
            glyph,
            16.0,
            state.palette.foreground,
        );
        ui.painter().text(
            rect.left_center() + vec2(28.0, 0.0),
            Align2::LEFT_CENTER,
            name,
            FontId::proportional(13.0),
            state.palette.foreground,
        );
        if response.clicked() {
            execute_command(state, ui.ctx(), command);
        }
    }
    if ui.checkbox(&mut state.git_blame_enabled, "Inline Blame").changed()
        && state.git_blame_enabled
    {
        if let Some(path) = state.active_doc().and_then(|d| d.path.as_deref()) {
            state.spawn_git_blame(path);
        }
    }
}

fn select_repository(ui: &mut Ui, state: &mut VsrAppState) -> bool {
    let mut choice = None;
    egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 5)).show(ui, |ui| {
        let git = &state.git;
        egui::ComboBox::from_id_salt("scm-repository")
            .selected_text(format!("{}  ({})", git.current.label, git.current.changes()))
            .width(ui.available_width())
            .truncate()
            .show_ui(ui, |ui| {
                for repo in git.ordered() {
                    let Some(root) = &repo.root else { continue };
                    let branch = repo.snapshot.status.branch.as_deref().unwrap_or("HEAD");
                    let label = format!("{} · {}  ({})", repo.label, branch, repo.changes());
                    if ui
                        .selectable_label(repo.root == git.current.root, label)
                        .on_hover_text(root.display().to_string())
                        .clicked()
                    {
                        choice = Some(root.clone());
                        ui.close_menu();
                    }
                }
            })
            .response
            .on_hover_text("Select the repository for source control actions");
    });
    choice.is_some_and(|path| state.git.select(&path))
}

fn repository(ui: &mut Ui, state: &VsrAppState, root: &Path) {
    let p = &state.palette;
    let status = &state.git.current.snapshot.status;
    let (_, mut row) = ui.allocate_space(vec2(ui.available_width(), 24.0));
    row = row.shrink2(vec2(12.0, 0.0));
    let mut branch = row;
    branch.min.x += (row.width() * 0.48).floor();
    let response = ui.interact(branch, ui.id().with("branch"), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(branch, 3, p.list_hover_bg);
    }
    let name = root.file_name().unwrap_or(root.as_os_str()).to_string_lossy();
    row.max.x = branch.min.x - 4.0;
    ui.interact(row, ui.id().with("repo"), Sense::hover())
        .on_hover_text(root.display().to_string());
    icons::codicon(
        ui.painter(),
        row.left_center() + vec2(8.0, 0.0),
        '\u{ea62}',
        16.0,
        p.side_bar_fg,
    );
    ui.painter_at(row).text(
        row.left_center() + vec2(21.0, 0.0),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(13.0),
        p.side_bar_fg,
    );
    let branch_name = status.branch.as_deref().unwrap_or("HEAD (detached)");
    let mut label = branch_name.to_owned();
    if status.ahead > 0 || status.behind > 0 {
        label.push_str(&format!("  {}↓ {}↑", status.behind, status.ahead));
    }
    icons::codicon(
        ui.painter(),
        branch.left_center() + vec2(9.0, 0.0),
        '\u{ea68}',
        15.0,
        p.muted_fg,
    );
    ui.painter_at(branch).text(
        branch.left_center() + vec2(20.0, 0.0),
        Align2::LEFT_CENTER,
        &label,
        FontId::proportional(12.0),
        p.muted_fg,
    );
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("{label}\nCheckout Branch…"));
    controls::popup(ui, &response, |ui| {
        ui.label(RichText::new("Checkout Branch").color(p.muted_fg));
        ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
            for b in state.git.current.snapshot.branches.iter().filter(|b| !b.is_remote) {
                if ui.selectable_label(b.is_current, &b.name).clicked() && !b.is_current {
                    spawn_git_op(state, GitOp::Checkout(b.name.clone()));
                }
            }
        });
    });
}

fn commit_editor(ui: &mut Ui, state: &mut VsrAppState, id: egui::Id) -> bool {
    let commit = ui.memory(|m| m.has_focus(id))
        && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
    let hint = if state.git.current.amend {
        "Amend message (optional)"
    } else if ui.available_width() < 200.0 {
        "Message"
    } else if cfg!(target_os = "macos") {
        "Message (⌘Enter to commit)"
    } else {
        "Message (Ctrl+Enter to commit)"
    };
    let p = &state.palette;
    let editor = egui::Frame::new().fill(p.input_bg).corner_radius(3).show(ui, |ui| {
        ScrollArea::vertical()
            .id_salt("message")
            .max_height(110.0)
            .show(ui, |ui| {
                ui.add(
                    TextEdit::multiline(&mut state.git.current.commit_message)
                        .id(id)
                        .font(FontId::proportional(13.0))
                        .text_color(p.input_fg)
                        .hint_text(RichText::new(hint).size(13.0).color(p.muted_fg))
                        .margin(egui::Margin::symmetric(6, 6))
                        .desired_rows(1)
                        .frame(false)
                        .desired_width(f32::INFINITY),
                )
            })
            .inner
    });
    controls::focus_border(ui, p, editor.response.rect, editor.inner.has_focus());
    if editor.inner.has_focus() {
        controls::take_keyboard(state);
    }
    commit
}

fn commit_button(ui: &mut Ui, p: &ThemePalette, amend: &mut bool) -> bool {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 26.0));
    let mut button = rect;
    button.max.x -= 27.0;
    let mut arrow = rect;
    arrow.min.x = button.max.x;
    let commit = ui
        .interact(button, ui.id().with("commit"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let options = ui
        .interact(arrow, ui.id().with("commit-options"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("More Commit Actions…");
    ui.painter().rect_filled(rect, 3, p.accent);
    for resp in [&commit, &options] {
        if resp.hovered() {
            ui.painter_at(resp.rect).rect_filled(rect, 3, p.accent_hover);
        }
    }
    ui.painter().vline(
        arrow.left() + 0.5,
        rect.y_range(),
        Stroke::new(1.0_f32, p.side_bar_bg.gamma_multiply(0.6)),
    );
    icons::codicon(ui.painter(), arrow.center(), '\u{eab4}', 16.0, p.accent_foreground);
    let label = if *amend { "Amend" } else { "Commit" };
    icons::codicon(
        ui.painter(),
        button.center() - vec2(25.0, 0.0),
        '\u{eab2}',
        16.0,
        p.accent_foreground,
    );
    ui.painter().text(
        button.center() + vec2(10.0, 0.0),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(13.0),
        p.accent_foreground,
    );
    controls::popup(ui, &options, |ui| {
        ui.selectable_value(amend, false, "Commit");
        ui.selectable_value(amend, true, "Commit (Amend)");
    });
    commit.clicked()
}

fn group_header(
    ui: &mut Ui,
    p: &ThemePalette,
    name: &str,
    count: usize,
    hidden: &mut bool,
    staged: bool,
) -> bool {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let hovered = ui.rect_contains_pointer(rect);
    if hovered {
        ui.painter().rect_filled(rect, 0, p.list_hover_bg);
    }
    let mut label = controls::count_badge(ui, p, rect, count);
    let mut all = false;
    if hovered && name != "Merge Changes" {
        let mut bar = actions(ui, label, name);
        let (glyph, tip) = if staged {
            ('\u{eb3b}', "Unstage All Changes")
        } else {
            ('\u{ea60}', "Stage All Changes")
        };
        all = explorer_button(&mut bar, p, glyph, tip).clicked();
        label.max.x -= ROW;
    }
    if ui.interact(label, ui.id().with(("group", name)), Sense::click()).clicked() {
        *hidden = !*hidden;
    }
    icons::codicon(
        ui.painter(),
        rect.left_center() + vec2(16.0, 0.0),
        if *hidden { '\u{eab6}' } else { '\u{eab4}' },
        16.0,
        p.side_bar_fg,
    );
    ui.painter_at(label).text(
        rect.left_center() + vec2(28.0, 0.0),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(13.0),
        p.side_bar_fg,
    );
    all
}

enum OpenChange {
    File,
    Diff(bool),
    Merge,
}
fn change_row(
    ui: &mut Ui,
    p: &ThemePalette,
    entry: &GitFileChange,
    staged: bool,
    pending: &mut Option<GitOp>,
    open: &mut Option<(String, OpenChange)>,
) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let untracked = entry.state == GitFileState::Untracked;
    let discard = !staged && !untracked && entry.state != GitFileState::Conflicted;
    let mut label = rect;
    label.max.x -= 25.0;
    if ui.rect_contains_pointer(rect) {
        ui.painter().rect_filled(rect, 0, p.list_hover_bg);
        let mut bar = actions(ui, label, &entry.path);
        let (glyph, tip) =
            if staged { ('\u{eb3b}', "Unstage Changes") } else { ('\u{ea60}', "Stage Changes") };
        if explorer_button(&mut bar, p, glyph, tip).clicked() {
            *pending = Some(if staged {
                GitOp::Unstage(entry.path.clone())
            } else {
                GitOp::Stage(entry.path.clone())
            });
        }
        label.max.x -= ROW;
        if discard {
            if explorer_button(&mut bar, p, '\u{eae2}', "Discard Changes…").clicked() {
                *pending = Some(GitOp::Discard(entry.path.clone()));
            }
            label.max.x -= ROW;
        }
        if !untracked && entry.state != GitFileState::Deleted && label.width() > 115.0 {
            if explorer_button(&mut bar, p, '\u{eb28}', "Open File").clicked() {
                *open = Some((entry.path.clone(), OpenChange::File));
            }
            label.max.x -= ROW;
        }
    }
    let color = p.git_state_color(entry.state);
    ui.painter().text(
        rect.right_center() - vec2(17.0, 0.0),
        Align2::CENTER_CENTER,
        entry.state.short_label(),
        FontId::proportional(12.0),
        color,
    );
    let response = ui
        .interact(label, ui.id().with((&entry.path, staged)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(&entry.path);
    label.min.x += 32.0;
    controls::file_label(ui, p, label, Path::new(&entry.path), color);
    if response.clicked() {
        *open = Some((
            entry.path.clone(),
            if entry.state == GitFileState::Conflicted {
                OpenChange::Merge
            } else if untracked {
                OpenChange::File
            } else {
                OpenChange::Diff(staged)
            },
        ));
    }
    response.context_menu(|ui| {
        if entry.state == GitFileState::Conflicted && ui.button("Open Merge Editor").clicked() {
            *open = Some((entry.path.clone(), OpenChange::Merge));
            ui.close_menu();
        }
        if entry.state != GitFileState::Deleted && ui.button("Open File").clicked() {
            *open = Some((entry.path.clone(), OpenChange::File));
            ui.close_menu();
        }
        if ui.button(if staged { "Unstage Changes" } else { "Stage Changes" }).clicked() {
            *pending = Some(if staged {
                GitOp::Unstage(entry.path.clone())
            } else {
                GitOp::Stage(entry.path.clone())
            });
            ui.close_menu();
        }
        if discard && ui.button("Discard Changes…").clicked() {
            *pending = Some(GitOp::Discard(entry.path.clone()));
            ui.close_menu();
        }
    });
}
