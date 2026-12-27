//! Primary Side Bar views: Explorer, Search, Source Control, Run & Debug, Extensions.

use std::collections::BTreeMap;
use std::path::PathBuf;

use egui::{
    pos2, vec2, Align, CornerRadius, Layout, Rect, RichText, ScrollArea, Sense, Stroke, Ui,
};
use vsr_core::{LanguageId, NotificationLevel};
use vsr_git::GitFileChange;
use vsr_lsp::ExtensionSource;

use crate::actions::{
    copy_to_clipboard, execute_command, open_overlay, spawn_git_diff, spawn_git_op, GitOp,
};
use crate::state::{ActivityView, Overlay, VsrAppState};
use crate::theme::language_badge;
use crate::ui::icons;

/// Renders the active Primary Side Bar view.
pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    egui::Frame::new()
        .fill(p.side_bar_bg)
        .stroke(Stroke::new(1.0_f32, p.side_bar_border))
        .inner_margin(egui::Margin::ZERO)
        .show(ui, |ui| match state.active_view {
            ActivityView::Explorer => show_explorer(state, ui),
            ActivityView::Search => show_search(state, ui),
            ActivityView::SourceControl => show_source_control(state, ui),
            ActivityView::Debug => show_debug(state, ui),
            ActivityView::Extensions => show_extensions(state, ui),
        });
}

fn header_bar(
    ui: &mut Ui,
    p: &crate::theme::ThemePalette,
    title: &str,
    actions: impl FnOnce(&mut Ui),
) {
    // Explicit 35px section header (VS Code sidebar header height).
    egui::Frame::new().fill(p.side_bar_bg).inner_margin(egui::Margin::symmetric(12, 0)).show(
        ui,
        |ui| {
            ui.set_height(35.0);
            ui.horizontal_centered(|ui| {
                ui.label(RichText::new(title).size(11.0).strong().color(p.side_bar_fg));
                ui.with_layout(Layout::right_to_left(Align::Center), actions);
            });
        },
    );
}

fn show_explorer(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let ctx = ui.ctx().clone();
    let mut open_folder_cmd = false;
    let mut refresh = false;
    let mut collapse_all = false;
    let mut new_file_root: Option<PathBuf> = None;
    let mut new_dir_root: Option<PathBuf> = None;

    header_bar(ui, &p, "EXPLORER", |ui| {
        if let Some(root) = state.workspace_root.clone() {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui.small_button("−").on_hover_text("Collapse Folders").clicked() {
                collapse_all = true;
            }
            if ui.small_button("R").on_hover_text("Refresh Explorer").clicked() {
                refresh = true;
            }
            if ui.small_button("+D").on_hover_text("New Folder").clicked() {
                new_dir_root = Some(root.clone());
            }
            if ui.small_button("+F").on_hover_text("New File").clicked() {
                new_file_root = Some(root);
            }
        }
    });

    if let Some(parent_dir) = new_file_root {
        open_overlay(state, Overlay::CreateEntry { parent_dir, is_dir: false });
    }
    if let Some(parent_dir) = new_dir_root {
        open_overlay(state, Overlay::CreateEntry { parent_dir, is_dir: true });
    }

    if state.workspace_root.is_none() {
        ui.add_space(12.0);
        egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 4)).show(ui, |ui| {
            ui.label(
                RichText::new("You have not yet opened a folder.").size(12.0).color(p.muted_fg),
            );
            ui.add_space(8.0);
            let btn = egui::Button::new(RichText::new("Open Folder").color(p.accent_foreground))
                .fill(p.accent)
                .min_size(vec2(ui.available_width(), 26.0));
            if ui.add(btn).clicked() {
                open_folder_cmd = true;
            }
        });
        if open_folder_cmd {
            execute_command(state, &ctx, "workbench.action.files.openFolder");
        }
        return;
    }

    let root_path = state.workspace_root.clone();
    if refresh {
        if let (Some(root), Some(tree)) = (&root_path, &mut state.file_tree) {
            if let Err(err) = tree.refresh_dir(root) {
                state.toast(NotificationLevel::Error, format!("Refresh failed: {err}"));
            }
            state.spawn_file_index(root);
        }
        state.spawn_git_status();
    }
    if collapse_all {
        if let Some(tree) = &mut state.file_tree {
            let expanded_dirs: Vec<PathBuf> = tree
                .visible_rows()
                .into_iter()
                .filter(|r| r.is_dir && r.expanded)
                .map(|r| r.path)
                .collect();
            for d in expanded_dirs {
                tree.collapse(&d);
            }
        }
    }

    let root_name = root_path
        .as_ref()
        .and_then(|r| r.file_name())
        .map(|n| n.to_string_lossy().to_uppercase())
        .unwrap_or_else(|| "WORKSPACE".to_owned());

    egui::Frame::new()
        .fill(p.side_bar_section_header_bg)
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(root_name).size(11.0).strong().color(p.side_bar_fg));
        });

    let active_file = state.active_tab_ref().and_then(|t| t.file_path().map(PathBuf::from));
    let rows = state.file_tree.as_ref().map(|t| t.visible_rows()).unwrap_or_default();

    let mut toggle_dir: Option<PathBuf> = None;
    let mut open_file: Option<PathBuf> = None;
    let mut next_overlay: Option<Overlay> = None;

    let row_height = 22.0;
    ScrollArea::vertical().auto_shrink([false, false]).show_rows(
        ui,
        row_height,
        rows.len(),
        |ui, row_range| {
            for idx in row_range {
                let row = &rows[idx];
                let (rect, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), row_height), Sense::click());
                let is_active = !row.is_dir && active_file.as_deref() == Some(row.path.as_path());
                if is_active {
                    ui.painter().rect_filled(rect, CornerRadius::ZERO, p.list_active_selection_bg);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, CornerRadius::ZERO, p.list_hover_bg);
                }

                let indent = 10.0 + (row.depth as f32) * 14.0;
                let mut x = rect.left() + indent;

                // Chevron for directories
                if row.is_dir {
                    icons::draw_chevron(
                        ui.painter(),
                        pos2(x + 5.0, rect.center().y),
                        8.0,
                        row.expanded,
                        p.side_bar_fg,
                    );
                }
                x += 14.0;

                // Folder or language badge icon
                let icon_rect =
                    Rect::from_center_size(pos2(x + 7.0, rect.center().y), vec2(15.0, 14.0));
                if row.is_dir {
                    let folder_col = if p.is_dark {
                        egui::Color32::from_rgb(0xC0, 0x95, 0x53)
                    } else {
                        egui::Color32::from_rgb(0x9A, 0x70, 0x2F)
                    };
                    icons::draw_folder_icon(ui.painter(), icon_rect, row.expanded, folder_col);
                } else {
                    let lang = LanguageId::from_path(&row.path);
                    let (badge, col) = language_badge(lang);
                    icons::draw_file_badge(ui.painter(), icon_rect, badge, col);
                }
                x += 20.0;

                // Git status badge lookup (files + propagated parent dirs)
                let rel_key = root_path
                    .as_ref()
                    .and_then(|r| row.path.strip_prefix(r).ok())
                    .map(|rel| rel.to_string_lossy().replace('\\', "/"));
                let git_state = if !row.is_dir {
                    rel_key.as_deref().and_then(|k| state.git_status_map.get(k)).copied()
                } else {
                    None
                };
                let dir_badge =
                    if row.is_dir { state.git_dir_badges.get(&row.path).cloned() } else { None };

                let text_col = if is_active {
                    p.list_active_selection_fg
                } else if let Some(gs) = git_state {
                    p.git_state_color(gs)
                } else if dir_badge.is_some() {
                    p.git_modified
                } else if row.is_hidden {
                    p.muted_fg
                } else {
                    p.side_bar_fg
                };

                let has_badge = git_state.is_some() || dir_badge.is_some();
                let max_name_w = (rect.right() - x - if has_badge { 22.0 } else { 6.0 }).max(20.0);
                let name_clip =
                    Rect::from_min_max(pos2(x, rect.top()), pos2(x + max_name_w, rect.bottom()));
                ui.painter().with_clip_rect(name_clip).text(
                    pos2(x, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    &row.name,
                    egui::FontId::proportional(12.5),
                    text_col,
                );

                if let Some(gs) = git_state {
                    ui.painter().text(
                        pos2(rect.right() - 10.0, rect.center().y),
                        egui::Align2::RIGHT_CENTER,
                        gs.short_label(),
                        egui::FontId::monospace(10.5),
                        p.git_state_color(gs),
                    );
                } else if let Some(badge) = dir_badge {
                    ui.painter().text(
                        pos2(rect.right() - 10.0, rect.center().y),
                        egui::Align2::RIGHT_CENTER,
                        badge,
                        egui::FontId::monospace(10.0),
                        p.git_modified,
                    );
                }

                if resp.clicked() {
                    if row.is_dir {
                        toggle_dir = Some(row.path.clone());
                    } else {
                        open_file = Some(row.path.clone());
                    }
                }

                resp.context_menu(|ui| {
                    if row.is_dir {
                        if ui.button("New File...").clicked() {
                            next_overlay = Some(Overlay::CreateEntry {
                                parent_dir: row.path.clone(),
                                is_dir: false,
                            });
                            ui.close_menu();
                        }
                        if ui.button("New Folder...").clicked() {
                            next_overlay = Some(Overlay::CreateEntry {
                                parent_dir: row.path.clone(),
                                is_dir: true,
                            });
                            ui.close_menu();
                        }
                        ui.separator();
                    }
                    if ui.button("Rename...").clicked() {
                        next_overlay = Some(Overlay::RenameEntry { path: row.path.clone() });
                        ui.close_menu();
                    }
                    if ui.button("Delete...").clicked() {
                        next_overlay = Some(Overlay::ConfirmDelete {
                            path: row.path.clone(),
                            is_dir: row.is_dir,
                        });
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Copy Path").clicked() {
                        copy_to_clipboard(&ctx, &row.path.to_string_lossy());
                        ui.close_menu();
                    }
                    if let Some(root) = &root_path {
                        if let Ok(rel) = row.path.strip_prefix(root) {
                            if ui.button("Copy Relative Path").clicked() {
                                copy_to_clipboard(&ctx, &rel.to_string_lossy());
                                ui.close_menu();
                            }
                        }
                    }
                });
            }
        },
    );

    if let Some(dir) = toggle_dir {
        if let Some(tree) = &mut state.file_tree {
            let _ = tree.toggle_expand(&dir);
        }
    }
    if let Some(file) = open_file {
        state.open_file(&file);
    }
    if let Some(ov) = next_overlay {
        open_overlay(state, ov);
    }
}

fn show_search(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    header_bar(ui, &p, "SEARCH", |_| {});

    let mut trigger = false;
    let mut preview_trigger = false;
    let mut apply_trigger = false;
    let mut toggle_replace = false;

    egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 4)).show(ui, |ui| {
        // Search input row with replace toggle button
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.search.query)
                    .hint_text("Search")
                    .desired_width(f32::INFINITY),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                trigger = true;
            }
            if resp.changed() {
                trigger = true;
                state.invalidate_replace_preview();
            }

            if ui
                .small_button(if state.search.show_replace { "−" } else { "+" })
                .on_hover_text(if state.search.show_replace {
                    "Hide Replace"
                } else {
                    "Replace in Files"
                })
                .clicked()
            {
                toggle_replace = true;
            }
        });

        // Replace input row (shown when show_replace is true)
        if state.search.show_replace {
            ui.add_space(2.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.search.replace_text)
                    .hint_text("Replace")
                    .desired_width(f32::INFINITY),
            );
            if resp.changed() {
                state.invalidate_replace_preview();
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                preview_trigger = true;
            }
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui
                .selectable_label(state.search.case_sensitive, "Aa")
                .on_hover_text("Match Case")
                .clicked()
            {
                state.search.case_sensitive = !state.search.case_sensitive;
                trigger = true;
                state.invalidate_replace_preview();
            }
            if ui
                .selectable_label(state.search.whole_word, "ab")
                .on_hover_text("Match Whole Word")
                .clicked()
            {
                state.search.whole_word = !state.search.whole_word;
                trigger = true;
                state.invalidate_replace_preview();
            }
            if ui
                .selectable_label(state.search.use_regex, ".*")
                .on_hover_text("Use Regular Expression")
                .clicked()
            {
                state.search.use_regex = !state.search.use_regex;
                trigger = true;
                state.invalidate_replace_preview();
            }
        });

        ui.add_space(4.0);
        let inc = ui.add(
            egui::TextEdit::singleline(&mut state.search.include_glob)
                .hint_text("files to include (e.g. *.rs)")
                .desired_width(f32::INFINITY),
        );
        if inc.changed() {
            state.invalidate_replace_preview();
        }
        let exc = ui.add(
            egui::TextEdit::singleline(&mut state.search.exclude_glob)
                .hint_text("files to exclude")
                .desired_width(f32::INFINITY),
        );
        if exc.changed() {
            state.invalidate_replace_preview();
        }
        if (inc.lost_focus() || exc.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            trigger = true;
        }

        // Action buttons: Search, Preview, Replace All
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.small_button("Search").on_hover_text("Search in workspace").clicked() {
                trigger = true;
            }
            if state.search.show_replace {
                let preview_enabled =
                    !state.search.query.is_empty() && !state.search.replace_running;
                if ui
                    .add_enabled(preview_enabled, egui::Button::new("Preview"))
                    .on_hover_text("Preview replacements")
                    .clicked()
                {
                    preview_trigger = true;
                }
                let apply_enabled =
                    !state.search.replace_preview.is_empty() && !state.search.replace_running;
                if ui
                    .add_enabled(apply_enabled, egui::Button::new("Replace All"))
                    .on_hover_text("Apply all replacements")
                    .clicked()
                {
                    apply_trigger = true;
                }
            }
        });

        if trigger {
            state.trigger_workspace_search();
        }
        if preview_trigger {
            state.trigger_replace_preview();
        }
        if apply_trigger {
            state.trigger_replace_all();
        }
        if toggle_replace {
            state.search.show_replace = !state.search.show_replace;
            state.invalidate_replace_preview();
        }

        ui.add_space(6.0);
        if let Some(err) = &state.search.error {
            ui.colored_label(p.error_fg, err);
        } else if state.search.running {
            ui.label(RichText::new("Searching...").size(11.5).color(p.muted_fg));
        } else if !state.search.query.is_empty() {
            let n = state.search.summary.results.len();
            let files = state.search.summary.files_searched;
            let suffix = if state.search.summary.truncated { "+" } else { "" };
            ui.label(
                RichText::new(format!("{n}{suffix} results across {files} files searched"))
                    .size(11.5)
                    .color(p.muted_fg),
            );
        }

        // Replace status messages
        if state.search.show_replace {
            ui.add_space(4.0);
            if let Some(err) = &state.search.replace_error {
                ui.colored_label(p.error_fg, err);
            } else if state.search.replace_running {
                ui.label(RichText::new("Working...").size(11.5).color(p.muted_fg));
            } else if let Some(applied) = &state.search.replace_applied {
                let modified = applied.files_modified;
                let replacements = applied.replacements_applied;
                let applied_count = applied
                    .results
                    .iter()
                    .filter(|r| {
                        matches!(r.outcome, vsr_workspace::ReplaceFileOutcome::Applied { .. })
                    })
                    .count();
                let conflict_count = applied
                    .results
                    .iter()
                    .filter(|r| {
                        matches!(
                            r.outcome,
                            vsr_workspace::ReplaceFileOutcome::Modified(_)
                                | vsr_workspace::ReplaceFileOutcome::Deleted
                        )
                    })
                    .count();
                let error_count = applied
                    .results
                    .iter()
                    .filter(|r| matches!(r.outcome, vsr_workspace::ReplaceFileOutcome::Error(_)))
                    .count();
                let partial = applied.cancelled
                    || (applied_count > 0 && (conflict_count > 0 || error_count > 0));
                let mut parts =
                    vec![format!("Replaced {replacements} occurrence(s) in {modified} file(s)")];
                if applied.cancelled {
                    parts.push("cancelled".to_owned());
                }
                if conflict_count > 0 {
                    parts.push(format!("{conflict_count} conflict(s)"));
                }
                if error_count > 0 {
                    parts.push(format!("{error_count} error(s)"));
                }
                if partial {
                    parts.push("(partial apply)".to_owned());
                }
                let label = parts.join(" — ");
                let color = if conflict_count > 0 || error_count > 0 {
                    p.git_modified
                } else if applied.cancelled {
                    p.warning_fg
                } else {
                    p.muted_fg
                };
                ui.label(RichText::new(label).size(11.5).color(color));
            } else if !state.search.replace_preview.is_empty() {
                let total: usize =
                    state.search.replace_preview.iter().map(|p| p.replacement_count).sum();
                ui.label(
                    RichText::new(format!(
                        "Preview: {total} replacement(s) in {} line(s)",
                        state.search.replace_preview.len()
                    ))
                    .size(11.5)
                    .color(p.muted_fg),
                );
            }
        }
    });

    let root = state.workspace_root.clone();

    // Show replace preview rows (old/new) when preview is available
    if state.search.show_replace && !state.search.replace_preview.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new("PREVIEW").size(10.5).strong().color(p.muted_fg));
        ScrollArea::vertical().auto_shrink([false, false]).max_height(200.0).show(ui, |ui| {
            let mut grouped_preview: BTreeMap<PathBuf, Vec<_>> = BTreeMap::new();
            for preview in &state.search.replace_preview {
                grouped_preview.entry(preview.path.clone()).or_default().push(preview.clone());
            }
            for (path, previews) in &grouped_preview {
                let rel = root
                    .as_ref()
                    .and_then(|r| path.strip_prefix(r).ok())
                    .map(|r| r.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                ui.collapsing(
                    RichText::new(format!("{rel}  ({})", previews.len()))
                        .size(11.5)
                        .color(p.side_bar_fg),
                    |ui| {
                        for preview in previews {
                            // Old line (red strikethrough style)
                            let old_label =
                                format!("-{}: {}", preview.line, preview.old_line.trim());
                            ui.label(
                                RichText::new(old_label)
                                    .size(10.5)
                                    .monospace()
                                    .color(p.git_deleted),
                            );
                            // New line (green)
                            let new_label =
                                format!("+{}: {}", preview.line, preview.new_line.trim());
                            ui.label(
                                RichText::new(new_label).size(10.5).monospace().color(p.git_added),
                            );
                        }
                    },
                );
            }
        });
        ui.add_space(4.0);
    }

    // Show search results
    let mut grouped: BTreeMap<PathBuf, Vec<_>> = BTreeMap::new();
    for res in &state.search.summary.results {
        grouped.entry(res.path.clone()).or_default().push(res.clone());
    }

    let mut jump: Option<(PathBuf, usize, usize)> = None;
    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for (path, matches) in &grouped {
            let rel = root
                .as_ref()
                .and_then(|r| path.strip_prefix(r).ok())
                .map(|r| r.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            ui.collapsing(
                RichText::new(format!("{rel}  ({})", matches.len()))
                    .size(12.0)
                    .color(p.side_bar_fg),
                |ui| {
                    for m in matches {
                        let snippet: String = m.line_text.trim().chars().take(80).collect();
                        let label = format!("{}: {}", m.line, snippet);
                        if ui
                            .selectable_label(false, RichText::new(label).size(11.5).monospace())
                            .clicked()
                        {
                            jump = Some((m.path.clone(), m.line, m.column));
                        }
                    }
                },
            );
        }
    });

    if let Some((path, line, col)) = jump {
        state.open_file_at(&path, line, col);
    }
}

fn show_source_control(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let mut refresh = false;
    header_bar(ui, &p, "SOURCE CONTROL", |ui| {
        if ui.small_button("R").on_hover_text("Refresh Git Status").clicked() {
            refresh = true;
        }
    });

    if refresh {
        state.spawn_git_status();
    }

    if state.git_repo_root.is_none() {
        egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
            ui.label(
                RichText::new("No Git repository detected in the opened folder.")
                    .size(12.0)
                    .color(p.muted_fg),
            );
        });
        return;
    }

    let mut pending_ops: Vec<GitOp> = Vec::new();
    let mut open_diff: Option<(String, bool)> = None;

    egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 4)).show(ui, |ui| {
        let branch_label =
            state.git_status.branch.clone().unwrap_or_else(|| "HEAD (detached)".to_owned());
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("scm_branch_picker")
                .selected_text(RichText::new(&branch_label).size(11.5).strong())
                .width(135.0)
                .show_ui(ui, |ui| {
                    for b in &state.git_branches {
                        if !b.is_remote
                            && ui.selectable_label(b.is_current, &b.name).clicked()
                            && !b.is_current
                        {
                            pending_ops.push(GitOp::Checkout(b.name.clone()));
                        }
                    }
                });
            if state.git_status.ahead > 0 || state.git_status.behind > 0 {
                ui.label(
                    RichText::new(format!(
                        "{}↓ {}↑",
                        state.git_status.behind, state.git_status.ahead
                    ))
                    .size(11.0)
                    .color(p.muted_fg),
                );
            }
        });

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui.small_button("Fetch").on_hover_text("git fetch --prune").clicked() {
                pending_ops.push(GitOp::Fetch);
            }
            if ui.small_button("Pull").on_hover_text("git pull --no-edit").clicked() {
                pending_ops.push(GitOp::Pull);
            }
            if ui.small_button("Push").on_hover_text("git push").clicked() {
                pending_ops.push(GitOp::Push);
            }
            if ui.small_button("Stash").on_hover_text("git stash push").clicked() {
                pending_ops.push(GitOp::StashPush(None));
            }
            if ui.small_button("Pop").on_hover_text("git stash pop").clicked() {
                pending_ops.push(GitOp::StashPop);
            }
        });

        if ui.checkbox(&mut state.git_blame_enabled, "Inline Blame").changed()
            && state.git_blame_enabled
        {
            if let Some(path) = state.active_doc().and_then(|d| d.path.clone()) {
                state.spawn_git_blame(&path);
            }
        }

        if let Some(err) = &state.git_error {
            ui.colored_label(p.error_fg, err);
        }

        ui.add_space(6.0);
        ui.add(
            egui::TextEdit::multiline(&mut state.git_commit_message)
                .hint_text(if state.git_amend {
                    "Amend message (optional)"
                } else {
                    "Commit message"
                })
                .desired_rows(2)
                .desired_width(f32::INFINITY),
        );
        ui.checkbox(&mut state.git_amend, "Amend last commit");
        ui.add_space(4.0);
        let btn_label = if state.git_amend { "Amend" } else { "Commit" };
        let commit_btn = egui::Button::new(RichText::new(btn_label).color(p.accent_foreground))
            .fill(p.accent)
            .min_size(vec2(ui.available_width(), 24.0));
        let enabled = state.git_amend || !state.git_commit_message.trim().is_empty();
        if ui.add_enabled(enabled, commit_btn).clicked() {
            let msg = state.git_commit_message.trim().to_owned();
            state.git_commit_message.clear();
            if state.git_amend {
                let opt = if msg.is_empty() { None } else { Some(msg) };
                pending_ops.push(GitOp::Amend(opt));
            } else {
                pending_ops.push(GitOp::Commit(msg));
            }
        }
    });

    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if !state.git_status.staged.is_empty() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("STAGED CHANGES ({})", state.git_status.staged.len()))
                        .size(11.0)
                        .strong()
                        .color(p.muted_fg),
                );
                if ui.small_button("− All").on_hover_text("Unstage All").clicked() {
                    pending_ops.push(GitOp::UnstageAll);
                }
            });
            for entry in &state.git_status.staged {
                scm_row(ui, &p, entry, true, &mut pending_ops, &mut open_diff);
            }
        }

        let unstaged_total = state.git_status.unstaged.len() + state.git_status.untracked.len();
        if unstaged_total > 0 {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("CHANGES ({unstaged_total})"))
                        .size(11.0)
                        .strong()
                        .color(p.muted_fg),
                );
                if ui.small_button("+ All").on_hover_text("Stage All").clicked() {
                    pending_ops.push(GitOp::StageAll);
                }
            });
            for entry in &state.git_status.unstaged {
                scm_row(ui, &p, entry, false, &mut pending_ops, &mut open_diff);
            }
            for entry in &state.git_status.untracked {
                scm_row(ui, &p, entry, false, &mut pending_ops, &mut open_diff);
            }
        }

        if state.git_status.is_clean() {
            ui.add_space(12.0);
            ui.label(RichText::new("Working tree clean.").size(12.0).color(p.muted_fg));
        }
    });

    for op in pending_ops {
        spawn_git_op(state, op);
    }
    if let Some((rel, staged)) = open_diff {
        spawn_git_diff(state, rel, staged);
    }
}

fn scm_row(
    ui: &mut Ui,
    p: &crate::theme::ThemePalette,
    entry: &GitFileChange,
    staged: bool,
    pending_ops: &mut Vec<GitOp>,
    open_diff: &mut Option<(String, bool)>,
) {
    ui.horizontal(|ui| {
        let name = std::path::Path::new(&entry.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| entry.path.clone());
        let label_resp = ui.add(
            egui::Label::new(RichText::new(name).size(12.0).color(p.git_state_color(entry.state)))
                .sense(Sense::click()),
        );
        if label_resp.on_hover_text(&entry.path).clicked() {
            *open_diff = Some((entry.path.clone(), staged));
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(entry.state.short_label())
                    .size(10.5)
                    .monospace()
                    .color(p.git_state_color(entry.state)),
            );
            if staged {
                if ui.small_button("−").on_hover_text("Unstage").clicked() {
                    pending_ops.push(GitOp::Unstage(entry.path.clone()));
                }
            } else {
                if ui.small_button("+").on_hover_text("Stage").clicked() {
                    pending_ops.push(GitOp::Stage(entry.path.clone()));
                }
                if !matches!(entry.state, vsr_git::GitFileState::Untracked)
                    && ui.small_button("↺").on_hover_text("Discard Changes").clicked()
                {
                    pending_ops.push(GitOp::Discard(entry.path.clone()));
                }
            }
        });
    });
}

fn show_debug(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    header_bar(ui, &p, "RUN AND DEBUG", |_| {});

    egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.label(RichText::new("Debug Session").size(12.0).strong().color(p.foreground));
        ui.label(RichText::new(&state.debug.status_message).size(11.5).color(p.muted_fg));
        ui.add_space(8.0);

        use crate::launch::Selection;
        let active = state.dap_host.has_session();
        let launch = &mut state.debug.launch;
        ui.horizontal(|ui| {
            let selected = match &launch.selection {
                Selection::Named(name) => name,
                Selection::Automatic | Selection::Manual => "Manual",
            };
            egui::ComboBox::from_id_salt("debug_launch_profile")
                .selected_text(selected)
                .width((ui.available_width() - 38.0).max(64.0))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut launch.selection, Selection::Manual, "Manual");
                    for name in &launch.names {
                        ui.selectable_value(
                            &mut launch.selection,
                            Selection::Named(name.clone()),
                            name,
                        );
                    }
                });
            if ui.small_button("↻").on_hover_text("Reload .vscode/launch.json").clicked() {
                launch.reload(state.workspace_root.as_deref());
            }
        });
        if let Some(error) = &launch.error {
            ui.label(RichText::new(error).size(11.5).color(p.git_deleted));
        }
        let manual = !matches!(launch.selection, Selection::Named(_));
        if manual {
            ui.label(RichText::new("Adapter command").size(11.0).color(p.muted_fg));
            ui.add(
                egui::TextEdit::singleline(&mut state.debug.selected_adapter)
                    .desired_width(f32::INFINITY),
            );

            ui.add_space(4.0);
            ui.label(RichText::new("Program path").size(11.0).color(p.muted_fg));
            ui.add(
                egui::TextEdit::singleline(&mut state.debug.program_path)
                    .hint_text("./target/debug/my-app")
                    .desired_width(f32::INFINITY),
            );

            ui.add_space(4.0);
            ui.label(RichText::new("Arguments").size(11.0).color(p.muted_fg));
            ui.add(
                egui::TextEdit::singleline(&mut state.debug.args_text)
                    .hint_text("arg1 arg2 --flag")
                    .desired_width(f32::INFINITY),
            );
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!active, egui::Button::new("▶ Start")).clicked() {
                state.start_debug_session();
            }
            if ui.add_enabled(active, egui::Button::new("■ Stop")).clicked() {
                state.stop_debug_session();
            }
        });

        // Debug control toolbar (shown when session is active)
        if state.debug.running || state.debug.dap_state == Some(vsr_lsp::DapState::Stopped) {
            ui.add_space(8.0);
            ui.label(RichText::new("DEBUG CONTROLS").size(10.5).strong().color(p.muted_fg));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if ui.small_button("⏵ Continue").on_hover_text("Continue (F5)").clicked() {
                    state.debug_control("continue");
                }
                if ui.small_button("⏭ Next").on_hover_text("Step Over (F10)").clicked() {
                    state.debug_control("next");
                }
                if ui.small_button("⏬ Step In").on_hover_text("Step Into (F11)").clicked() {
                    state.debug_control("stepIn");
                }
                if ui.small_button("⏫ Step Out").on_hover_text("Step Out (Shift+F11)").clicked() {
                    state.debug_control("stepOut");
                }
                if ui.small_button("⏸ Pause").on_hover_text("Pause").clicked() {
                    state.debug_control("pause");
                }
            });
        }

        if manual {
            ui.add_space(10.0);
            ui.label(RichText::new("DETECTED ADAPTERS").size(10.5).strong().color(p.muted_fg));
            for entry in vsr_lsp::discover_debug_adapters() {
                let ok = entry.is_available() && entry.spec.uses_stdio();
                let color = if ok { p.git_added } else { p.muted_fg };
                let label = if !entry.spec.uses_stdio() {
                    "TCP unsupported"
                } else if ok {
                    "found"
                } else {
                    "missing"
                };
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            state.debug.selected_adapter == entry.spec.command,
                            RichText::new(entry.spec.command).size(12.0).monospace(),
                        )
                        .clicked()
                        && entry.spec.uses_stdio()
                    {
                        state.debug.selected_adapter = entry.spec.command.to_owned();
                    }
                    ui.label(RichText::new(format!("({label})")).size(11.0).color(color));
                });
            }
        }

        // Threads / Stack / Variables display
        if !state.debug.threads.is_empty() || !state.debug.stack_frames.is_empty() {
            ui.add_space(10.0);
            ui.label(RichText::new("CALL STACK").size(10.5).strong().color(p.muted_fg));
            for frame in &state.debug.stack_frames {
                let selected = state.debug.selected_frame == Some(frame.id);
                let label = format!(
                    "{} {}:{}",
                    frame.name,
                    frame
                        .source_path
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    frame.line
                );
                if ui
                    .selectable_label(selected, RichText::new(label).size(11.5).monospace())
                    .clicked()
                {
                    state.debug.selected_frame = Some(frame.id);
                    state.dap_host.request_scopes(frame.id);
                }
            }

            if !state.debug.scopes.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new("VARIABLES").size(10.5).strong().color(p.muted_fg));
                for scope in &state.debug.scopes {
                    ui.label(
                        RichText::new(format!("▸ {}", scope.name))
                            .size(11.5)
                            .strong()
                            .color(p.side_bar_fg),
                    );
                    if let Some(vars) = state.debug.variables.get(&scope.variables_reference) {
                        for var in vars {
                            let kind_suffix =
                                var.kind.as_ref().map(|k| format!(" : {k}")).unwrap_or_default();
                            ui.label(
                                RichText::new(format!(
                                    "  {} = {}{}",
                                    var.name, var.value, kind_suffix
                                ))
                                .size(11.0)
                                .monospace()
                                .color(p.muted_fg),
                            );
                        }
                    }
                }
            }
        }

        ui.add_space(10.0);
        ui.label(RichText::new("BREAKPOINTS").size(10.5).strong().color(p.muted_fg));
        let mut bp_count = 0;
        for tab in &state.tabs {
            if let crate::state::TabContent::Editor(doc) = &tab.content {
                for &line in &doc.breakpoints {
                    bp_count += 1;
                    ui.label(
                        RichText::new(format!("{} : {}", doc.display_name(), line + 1))
                            .size(11.5)
                            .monospace(),
                    );
                }
            }
        }
        if bp_count == 0 {
            ui.label(
                RichText::new("Click the editor gutter to toggle breakpoints.")
                    .size(11.5)
                    .color(p.muted_fg),
            );
        }
    });
}

fn show_extensions(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let mut refresh = false;
    header_bar(ui, &p, "EXTENSIONS", |ui| {
        if ui.small_button("R").on_hover_text("Rescan Extensions").clicked() {
            refresh = true;
        }
    });

    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.extensions_query)
                    .hint_text("Search discovered extensions")
                    .desired_width(f32::INFINITY),
            );
            if ui
                .checkbox(&mut state.include_vscode_extensions, "Inspect ~/.vscode/extensions (read-only)")
                .changed()
            {
                refresh = true;
            }
            ui.label(
                RichText::new("Note: VSRustium reads declarative package.json manifests (themes/languages/commands); JS extension host is not included.")
                    .size(10.5)
                    .color(p.muted_fg),
            );
        });

    if refresh {
        state.refresh_extensions();
    }

    let query = state.extensions_query.clone();
    let matches: Vec<_> = state.extensions.search(&query).into_iter().cloned().collect();

    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if matches.is_empty() {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
                ui.label(
                    RichText::new("No extensions found in registry.").size(12.0).color(p.muted_fg),
                );
            });
            return;
        }
        for ext in matches {
            let selected = state.extensions_selected_id.as_deref() == Some(ext.id.as_str());
            let source_tag = match ext.source {
                ExtensionSource::VsRustium => "native",
                ExtensionSource::VsCodeReadOnly => "vscode",
            };
            let title =
                format!("{}  v{} [{}]", ext.manifest.title(), ext.manifest.version, source_tag);
            if ui.selectable_label(selected, RichText::new(title).size(12.0).strong()).clicked() {
                state.extensions_selected_id = Some(ext.id.clone());
            }
            if selected {
                egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 2)).show(ui, |ui| {
                    if !ext.manifest.description.is_empty() {
                        ui.label(
                            RichText::new(&ext.manifest.description).size(11.0).color(p.muted_fg),
                        );
                    }
                    let c = &ext.manifest.contributes;
                    ui.label(
                        RichText::new(format!(
                            "themes: {} | langs: {} | commands: {} | grammars: {}",
                            c.themes.len(),
                            c.languages.len(),
                            c.commands.len(),
                            c.grammars.len()
                        ))
                        .size(10.5)
                        .color(p.muted_fg),
                    );
                });
            }
        }
    });
}
