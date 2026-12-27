//! Editor group area: tab bar, split pane, breadcrumbs, Welcome screen, Diff viewer, Settings.

use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, RichText, ScrollArea,
    Sense, Stroke, Ui,
};
use vsr_git::{DiffLineKind, FileDiff};

use crate::actions::execute_command;
use crate::state::{TabContent, VsrAppState};
use crate::theme::language_badge;
use crate::ui::{code_editor, icons, settings_view};

/// Minimum width of an editor tab in logical pixels (fit/shrink floor).
pub const MIN_TAB_WIDTH: f32 = 80.0;
/// Maximum width of an editor tab in logical pixels.
pub const MAX_TAB_WIDTH: f32 = 240.0;
/// Assumed average glyph advance for a tab title at 12.5px.
const TAB_TITLE_CHAR_WIDTH: f32 = 7.4;
/// Horizontal chrome around a tab title (badge, padding, close button).
const TAB_TITLE_CHROME_WIDTH: f32 = 54.0;

/// Fit-to-content width of a single editor tab title, clamped to
/// [`MIN_TAB_WIDTH`]..=[`MAX_TAB_WIDTH`].
fn fit_tab_width(title: &str) -> f32 {
    (title.chars().count() as f32 * TAB_TITLE_CHAR_WIDTH + TAB_TITLE_CHROME_WIDTH)
        .clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH)
}

/// Pure fit/shrink layout for the editor tab strip.
///
/// `titles` are the tab titles in strip order and `available_width` is the
/// width available to the strip (excluding the split-editor button). Returns
/// one width per tab.
///
/// Each tab first fits its content clamped to [`MIN_TAB_WIDTH`]..=[`MAX_TAB_WIDTH`]
/// (short titles can be ~80px wide, long titles cap at 240px). When the total
/// fit width exceeds `available_width`, tabs shrink proportionally to their
/// shrinkable width but never below [`MIN_TAB_WIDTH`]; any remaining overflow
/// is handled by the horizontal scroll area.
pub fn editor_tab_widths<S: AsRef<str>>(titles: &[S], available_width: f32) -> Vec<f32> {
    let fit: Vec<f32> = titles.iter().map(|t| fit_tab_width(t.as_ref())).collect();
    if fit.is_empty() {
        return fit;
    }
    let total: f32 = fit.iter().sum();
    if total <= available_width {
        return fit;
    }
    let min_total = MIN_TAB_WIDTH * fit.len() as f32;
    let target = available_width.max(min_total);
    let excess = total - target;
    let shrinkable: f32 = fit.iter().map(|w| w - MIN_TAB_WIDTH).sum();
    if shrinkable <= 0.0 {
        return fit;
    }
    fit.into_iter()
        .map(|w| {
            let share = (w - MIN_TAB_WIDTH) / shrinkable * excess;
            (w - share).max(MIN_TAB_WIDTH)
        })
        .collect()
}

/// Renders the central editor area (tabs, breadcrumbs, active view or Welcome tab).
pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    if state.tabs.is_empty() {
        show_welcome(state, ui);
        return;
    }

    show_tab_bar(state, ui);

    if state.split_editor && state.tabs.len() >= 2 {
        let avail = ui.available_width();
        let half = (avail * 0.5).max(160.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(
                vec2(half, ui.available_height()),
                Layout::top_down(Align::LEFT),
                |ui| {
                    show_active_content(state, ui, state.active_tab, true);
                },
            );
            let (sep_rect, _) =
                ui.allocate_exact_size(vec2(1.0, ui.available_height()), Sense::hover());
            ui.painter().rect_filled(sep_rect, CornerRadius::ZERO, p.border);
            ui.allocate_ui_with_layout(
                vec2((avail - half - 1.0).max(120.0), ui.available_height()),
                Layout::top_down(Align::LEFT),
                |ui| {
                    let sec_id = state.secondary_tab.or_else(|| {
                        state.tabs.iter().find(|t| Some(t.id) != state.active_tab).map(|t| t.id)
                    });
                    show_active_content(state, ui, sec_id, false);
                },
            );
        });
    } else {
        show_active_content(state, ui, state.active_tab, true);
    }
}

fn show_tab_bar(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let ctx = ui.ctx().clone();
    let mut select_id: Option<u64> = None;
    let mut close_id: Option<u64> = None;
    let mut close_others_id: Option<u64> = None;
    let mut close_saved = false;
    let mut close_all = false;
    let mut reorder_req: Option<(u64, u64)> = None;
    let mut toggle_split = false;
    let root_path = state.workspace_root.clone();

    egui::Frame::new()
        .fill(p.tab_bar_bg)
        .stroke(Stroke::new(1.0_f32, p.tab_border))
        .inner_margin(egui::Margin::ZERO)
        .show(ui, |ui| {
            ui.set_height(35.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;

                // Right-aligned split editor toggle
                let bar_rect = ui.max_rect();
                let split_rect = Rect::from_min_max(
                    pos2(bar_rect.right() - 32.0, bar_rect.top()),
                    bar_rect.right_bottom(),
                );

                ScrollArea::horizontal()
                    .id_salt("editor_tabs_scroll")
                    .max_width((bar_rect.width() - 36.0).max(80.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            let ptr_pos = ui.input(|i| i.pointer.interact_pos());
                            let ptr_released = ui.input(|i| i.pointer.primary_released());
                            let titles: Vec<String> =
                                state.tabs.iter().map(|t| t.title()).collect();
                            let tab_widths =
                                editor_tab_widths(&titles, (bar_rect.width() - 36.0).max(80.0));
                            for (tab_idx, tab) in state.tabs.iter().enumerate() {
                                let active = state.active_tab == Some(tab.id);
                                let title = &titles[tab_idx];
                                let tab_w = tab_widths[tab_idx];
                                let dirty = tab.is_dirty();
                                let file_path = tab.file_path().map(|p| p.to_path_buf());
                                let (badge, badge_col) = language_badge(tab.language());
                                let (rect, resp) = ui.allocate_exact_size(
                                    vec2(tab_w, 35.0),
                                    Sense::click_and_drag(),
                                );

                                if resp.drag_started() {
                                    state.dragged_tab_id = Some(tab.id);
                                }
                                if let (Some(drag_id), Some(pos)) = (state.dragged_tab_id, ptr_pos)
                                {
                                    if drag_id != tab.id && rect.contains(pos) {
                                        ui.painter().rect_filled(
                                            Rect::from_min_max(
                                                rect.left_top(),
                                                pos2(rect.left() + 2.5, rect.bottom()),
                                            ),
                                            CornerRadius::ZERO,
                                            p.accent,
                                        );
                                        if ptr_released {
                                            reorder_req = Some((drag_id, tab.id));
                                        }
                                    }
                                }

                                let bg = if active { p.tab_active_bg } else { p.tab_inactive_bg };
                                let fg = if active { p.tab_active_fg } else { p.tab_inactive_fg };
                                ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
                                if active {
                                    let top_accent = Rect::from_min_max(
                                        rect.left_top(),
                                        pos2(rect.right(), rect.top() + 1.0),
                                    );
                                    ui.painter().rect_filled(
                                        top_accent,
                                        CornerRadius::ZERO,
                                        p.tab_active_border_top,
                                    );
                                }
                                ui.painter().line_segment(
                                    [rect.right_top(), rect.right_bottom()],
                                    Stroke::new(1.0_f32, p.tab_border),
                                );

                                let icon_rect = Rect::from_center_size(
                                    pos2(rect.left() + 16.0, rect.center().y),
                                    vec2(16.0, 14.0),
                                );
                                icons::draw_file_badge(ui.painter(), icon_rect, badge, badge_col);

                                let text_clip = Rect::from_min_max(
                                    pos2(rect.left() + 30.0, rect.top()),
                                    pos2(rect.right() - 26.0, rect.bottom()),
                                );
                                ui.painter().with_clip_rect(text_clip).text(
                                    pos2(rect.left() + 30.0, rect.center().y),
                                    Align2::LEFT_CENTER,
                                    title,
                                    FontId::proportional(12.5),
                                    fg,
                                );

                                let close_rect = Rect::from_center_size(
                                    pos2(rect.right() - 14.0, rect.center().y),
                                    vec2(18.0, 18.0),
                                );
                                let close_resp = ui.interact(
                                    close_rect,
                                    ui.id().with(("tab_close", tab.id)),
                                    Sense::click(),
                                );

                                if close_resp.hovered() {
                                    ui.painter().rect_filled(
                                        close_rect,
                                        CornerRadius::same(3),
                                        p.list_hover_bg,
                                    );
                                    icons::draw_close_x(ui.painter(), close_rect.center(), 4.0, fg);
                                } else if dirty {
                                    ui.painter().circle_filled(
                                        close_rect.center(),
                                        3.5,
                                        p.tab_modified_dot,
                                    );
                                } else if active || resp.hovered() {
                                    icons::draw_close_x(ui.painter(), close_rect.center(), 3.8, fg);
                                }

                                if close_resp.clicked() || resp.middle_clicked() {
                                    close_id = Some(tab.id);
                                } else if resp.clicked() {
                                    select_id = Some(tab.id);
                                }

                                resp.context_menu(|ui| {
                                    if ui.button("Close                    Ctrl+W").clicked() {
                                        close_id = Some(tab.id);
                                        ui.close_menu();
                                    }
                                    if ui.button("Close Others").clicked() {
                                        close_others_id = Some(tab.id);
                                        ui.close_menu();
                                    }
                                    if ui.button("Close Saved").clicked() {
                                        close_saved = true;
                                        ui.close_menu();
                                    }
                                    if ui.button("Close All").clicked() {
                                        close_all = true;
                                        ui.close_menu();
                                    }
                                    if let Some(path) = &file_path {
                                        ui.separator();
                                        if ui.button("Copy Path").clicked() {
                                            crate::actions::copy_to_clipboard(
                                                &ctx,
                                                &path.to_string_lossy(),
                                            );
                                            ui.close_menu();
                                        }
                                        if let Some(root) = &root_path {
                                            if let Ok(rel) = path.strip_prefix(root) {
                                                if ui.button("Copy Relative Path").clicked() {
                                                    crate::actions::copy_to_clipboard(
                                                        &ctx,
                                                        &rel.to_string_lossy(),
                                                    );
                                                    ui.close_menu();
                                                }
                                            }
                                        }
                                    }
                                });
                            }
                            if ptr_released && reorder_req.is_none() {
                                state.dragged_tab_id = None;
                            }
                        });
                    });

                let split_resp =
                    ui.interact(split_rect, ui.id().with("split_editor_btn"), Sense::click());
                if split_resp.hovered() {
                    ui.painter().rect_filled(
                        split_rect.shrink(4.0),
                        CornerRadius::same(3),
                        p.list_hover_bg,
                    );
                }
                icons::draw_split_editor_icon(ui.painter(), split_rect.shrink(6.0), p.foreground);
                if split_resp.on_hover_text("Split Editor Right (Ctrl+\\)").clicked() {
                    toggle_split = true;
                }
            });
        });

    if let Some((from, to)) = reorder_req {
        state.reorder_tab(from, to);
        state.dragged_tab_id = None;
    }
    if let Some(id) = select_id {
        state.active_tab = Some(id);
        state.editor_focused = true;
    }
    if let Some(id) = close_id {
        state.request_close_tab(id);
    }
    if let Some(id) = close_others_id {
        state.close_other_tabs(id);
    }
    if close_saved {
        state.close_saved_tabs();
    }
    if close_all {
        execute_command(state, &ctx, "workbench.action.closeAllEditors");
    }
    if toggle_split {
        execute_command(state, &ctx, "workbench.action.splitEditor");
    }
}

fn show_active_content(
    state: &mut VsrAppState,
    ui: &mut Ui,
    tab_id_opt: Option<u64>,
    is_primary: bool,
) {
    let Some(tab_id) = tab_id_opt else {
        show_welcome(state, ui);
        return;
    };

    let Some(tab_idx) = state.tabs.iter().position(|t| t.id == tab_id) else {
        return;
    };

    // Breadcrumbs bar (22px)
    let p = state.palette.clone();
    let breadcrumb_text = {
        let tab = &state.tabs[tab_idx];
        match tab.file_path() {
            Some(path) => {
                if let Some(root) = &state.workspace_root {
                    if let Ok(rel) = path.strip_prefix(root) {
                        rel.to_string_lossy().replace('/', "  ›  ")
                    } else {
                        path.to_string_lossy().into_owned()
                    }
                } else {
                    path.to_string_lossy().into_owned()
                }
            }
            None => tab.title(),
        }
    };
    let lang_label = state.tabs[tab_idx].language().display_name();

    egui::Frame::new().fill(p.editor_bg).inner_margin(egui::Margin::symmetric(14, 0)).show(
        ui,
        |ui| {
            ui.set_height(22.0);
            ui.horizontal_centered(|ui| {
                ui.label(RichText::new(breadcrumb_text).size(11.5).color(p.breadcrumb_fg));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(lang_label).size(11.0).color(p.muted_fg));
                });
            });
        },
    );

    // External modification conflict banner
    if let Some(path) = state.tabs[tab_idx].file_path().map(std::path::Path::to_path_buf) {
        if let Some(conflict) = state.conflict_state(&path).cloned() {
            let is_dirty = state.tabs[tab_idx].is_dirty();
            let (msg, color) = match &conflict {
                crate::state::ConflictState::Modified(_) => {
                    if is_dirty {
                        (
                            "File was modified externally. Your buffer has unsaved changes. \
                             Use 'Overwrite anyway' to save over the external changes, \
                             or 'Dismiss' to keep your changes and re-check on next save."
                                .to_owned(),
                            p.git_modified,
                        )
                    } else {
                        (
                            "File was modified externally. Reload to discard your changes, \
                             or save to overwrite."
                                .to_owned(),
                            p.git_modified,
                        )
                    }
                }
                crate::state::ConflictState::Deleted => (
                    "File was deleted externally. Reload is unavailable; saving will fail."
                        .to_owned(),
                    p.error_fg,
                ),
                crate::state::ConflictState::Error(e) => {
                    (format!("Conflict check failed: {e}"), p.error_fg)
                }
            };
            egui::Frame::new()
                .fill(if p.is_dark {
                    egui::Color32::from_rgba_unmultiplied(0x9E, 0x6A, 0x03, 40)
                } else {
                    egui::Color32::from_rgba_unmultiplied(0xFF, 0xF0, 0xC0, 255)
                })
                .inner_margin(egui::Margin::symmetric(10, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(msg).size(11.5).color(color));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Dismiss").clicked() {
                                state.clear_conflict(&path);
                            }
                            if is_dirty {
                                // For dirty buffers, offer an explicit overwrite action
                                // that refreshes the snapshot and permits save.
                                if matches!(
                                    conflict,
                                    crate::state::ConflictState::Modified(_)
                                ) && ui
                                    .small_button("Overwrite anyway")
                                    .on_hover_text(
                                        "Refresh snapshot and allow saving over external changes"
                                    )
                                    .clicked()
                                {
                                    state.overwrite_conflict_anyway(&path);
                                }
                            } else {
                                // Reload is only available for clean buffers
                                if ui
                                    .small_button("Reload")
                                    .on_hover_text("Reload from disk")
                                    .clicked()
                                {
                                    state.reload_clean_buffer(&path);
                                }
                            }
                        });
                    });
                });
        }
    }

    enum KindTag {
        Editor,
        Diff(FileDiff, String, bool),
        Settings,
    }
    let tag = match &state.tabs[tab_idx].content {
        TabContent::Editor(_) => KindTag::Editor,
        TabContent::Diff { diff, rel_path, staged, .. } => {
            KindTag::Diff(diff.clone(), rel_path.clone(), *staged)
        }
        TabContent::Settings => KindTag::Settings,
    };

    match tag {
        KindTag::Editor => {
            code_editor::show(state, ui, tab_idx, is_primary);
        }
        KindTag::Diff(diff, rel_path, staged) => {
            show_diff_view(&p, ui, &diff, &rel_path, staged, &mut state.diff_side_by_side);
        }
        KindTag::Settings => {
            settings_view::show(state, ui);
        }
    }
}

fn show_diff_view(
    p: &crate::theme::ThemePalette,
    ui: &mut Ui,
    diff: &FileDiff,
    rel_path: &str,
    staged: bool,
    side_by_side: &mut bool,
) {
    let added_bg =
        Color32::from_rgba_unmultiplied(0x2E, 0xA0, 0x43, if p.is_dark { 55 } else { 40 });
    let deleted_bg =
        Color32::from_rgba_unmultiplied(0xF8, 0x51, 0x49, if p.is_dark { 55 } else { 40 });

    egui::Frame::new().fill(p.editor_bg).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        let mode = if staged { "Staged Index Diff" } else { "Working Tree Diff" };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{rel_path}  —  {mode}"))
                    .size(13.0)
                    .strong()
                    .color(p.foreground),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if *side_by_side { "Switch to Inline" } else { "Side-by-Side" };
                if ui.small_button(label).clicked() {
                    *side_by_side = !*side_by_side;
                }
            });
        });
        ui.add_space(6.0);
        ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            if diff.hunks.is_empty() {
                ui.label(
                    RichText::new("No text diff hunks (binary file or clean diff).")
                        .size(12.0)
                        .color(p.muted_fg),
                );
                return;
            }
            for hunk in &diff.hunks {
                ui.label(RichText::new(&hunk.header).monospace().size(12.0).color(p.accent));
                if *side_by_side {
                    // Pair deletions and additions side-by-side inside each hunk
                    let mut dels: Vec<&vsr_git::DiffLine> = Vec::new();
                    let mut adds: Vec<&vsr_git::DiffLine> = Vec::new();
                    let flush_pairs =
                        |ui: &mut Ui,
                         dels: &mut Vec<&vsr_git::DiffLine>,
                         adds: &mut Vec<&vsr_git::DiffLine>| {
                            let pairs = dels.len().max(adds.len());
                            for i in 0..pairs {
                                let left = dels.get(i).copied();
                                let right = adds.get(i).copied();
                                ui.columns(2, |cols| {
                                    if let Some(l) = left {
                                        let ln = l.old_line.map_or_else(
                                            || "    ".to_owned(),
                                            |n| format!("{n:>4}"),
                                        );
                                        egui::Frame::new().fill(deleted_bg).show(
                                            &mut cols[0],
                                            |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.label(
                                                    RichText::new(format!("{ln} - {}", l.content))
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(p.git_deleted),
                                                );
                                            },
                                        );
                                    } else {
                                        cols[0].label("");
                                    }
                                    if let Some(r) = right {
                                        let ln = r.new_line.map_or_else(
                                            || "    ".to_owned(),
                                            |n| format!("{n:>4}"),
                                        );
                                        egui::Frame::new().fill(added_bg).show(
                                            &mut cols[1],
                                            |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.label(
                                                    RichText::new(format!("{ln} + {}", r.content))
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(p.git_added),
                                                );
                                            },
                                        );
                                    } else {
                                        cols[1].label("");
                                    }
                                });
                            }
                            dels.clear();
                            adds.clear();
                        };

                    for line in &hunk.lines {
                        match line.kind {
                            DiffLineKind::Deleted => dels.push(line),
                            DiffLineKind::Added => adds.push(line),
                            DiffLineKind::Context => {
                                flush_pairs(ui, &mut dels, &mut adds);
                                let old_s = line
                                    .old_line
                                    .map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
                                let new_s = line
                                    .new_line
                                    .map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
                                ui.columns(2, |cols| {
                                    cols[0].label(
                                        RichText::new(format!("{old_s}   {}", line.content))
                                            .monospace()
                                            .size(12.0)
                                            .color(p.editor_fg),
                                    );
                                    cols[1].label(
                                        RichText::new(format!("{new_s}   {}", line.content))
                                            .monospace()
                                            .size(12.0)
                                            .color(p.editor_fg),
                                    );
                                });
                            }
                        }
                    }
                    flush_pairs(ui, &mut dels, &mut adds);
                } else {
                    for line in &hunk.lines {
                        let (prefix, bg, fg) = match line.kind {
                            DiffLineKind::Added => ("+", added_bg, p.git_added),
                            DiffLineKind::Deleted => ("-", deleted_bg, p.git_deleted),
                            DiffLineKind::Context => (" ", Color32::TRANSPARENT, p.editor_fg),
                        };
                        let old_s =
                            line.old_line.map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
                        let new_s =
                            line.new_line.map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
                        egui::Frame::new().fill(bg).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(format!("{old_s} {new_s} {prefix} {}", line.content))
                                    .monospace()
                                    .size(12.5)
                                    .color(fg),
                            );
                        });
                    }
                }
                ui.add_space(8.0);
            }
        });
    });
}

fn show_welcome(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let ctx = ui.ctx().clone();
    let mut pending_cmd: Option<&'static str> = None;
    let mut open_recent: Option<std::path::PathBuf> = None;

    egui::Frame::new().fill(p.editor_bg).inner_margin(egui::Margin::symmetric(48, 40)).show(
        ui,
        |ui| {
            ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.label(RichText::new("VSRustium").size(34.0).strong().color(p.foreground));
                ui.label(
                    RichText::new("Native Rust Edition — Zero Electron, GPU-accelerated")
                        .size(15.0)
                        .color(p.muted_fg),
                );
                ui.add_space(28.0);

                ui.columns(2, |cols| {
                    cols[0].label(RichText::new("Start").size(16.0).color(p.foreground));
                    cols[0].add_space(8.0);
                    let start_items = [
                        ("New File...            Ctrl+N", "workbench.action.files.newUntitledFile"),
                        ("Open File...           Ctrl+O", "workbench.action.files.openFile"),
                        ("Open Folder...", "workbench.action.files.openFolder"),
                        ("Switch Color Theme...", "workbench.action.selectTheme"),
                        ("Open Settings...       Ctrl+,", "workbench.action.openSettings"),
                    ];
                    for (label, cmd) in start_items {
                        if cols[0]
                            .add(
                                egui::Label::new(RichText::new(label).size(13.5).color(p.accent))
                                    .sense(Sense::click()),
                            )
                            .clicked()
                        {
                            pending_cmd = Some(cmd);
                        }
                        cols[0].add_space(4.0);
                    }

                    cols[0].add_space(20.0);
                    cols[0].label(RichText::new("Recent Folders").size(16.0).color(p.foreground));
                    cols[0].add_space(6.0);
                    let recents = state.recent_workspaces.entries().to_vec();
                    if recents.is_empty() {
                        cols[0].label(
                            RichText::new("No recent folders yet.").size(12.5).color(p.muted_fg),
                        );
                    } else {
                        for entry in recents.iter().take(6) {
                            if cols[0]
                                .add(
                                    egui::Label::new(
                                        RichText::new(&entry.name).size(13.0).color(p.accent),
                                    )
                                    .sense(Sense::click()),
                                )
                                .on_hover_text(entry.path.to_string_lossy())
                                .clicked()
                            {
                                open_recent = Some(entry.path.clone());
                            }
                        }
                    }

                    // Right column: Keyboard shortcuts cheat-sheet
                    cols[1]
                        .label(RichText::new("Keyboard Shortcuts").size(16.0).color(p.foreground));
                    cols[1].add_space(8.0);
                    let shortcuts = [
                        ("Command Palette", "Ctrl+Shift+P / F1"),
                        ("Quick Open File", "Ctrl+P"),
                        ("Toggle Side Bar", "Ctrl+B"),
                        ("Toggle Terminal", "Ctrl+`"),
                        ("Toggle Panel", "Ctrl+J"),
                        ("Find / Replace", "Ctrl+F / Ctrl+H"),
                        ("Toggle Comment", "Ctrl+/"),
                        ("Save File", "Ctrl+S"),
                        ("Split Editor", "Ctrl+\\"),
                        ("Settings", "Ctrl+,"),
                    ];
                    for (action, keys) in shortcuts {
                        cols[1].horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{action:<20}"))
                                    .size(12.5)
                                    .color(p.foreground),
                            );
                            ui.label(RichText::new(keys).size(11.5).monospace().color(p.accent));
                        });
                        cols[1].add_space(3.0);
                    }
                });
            });
        },
    );

    if let Some(cmd) = pending_cmd {
        execute_command(state, &ctx, cmd);
    }
    if let Some(folder) = open_recent {
        state.open_folder(&folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_titles_fit_near_minimum_width() {
        let widths = editor_tab_widths(&["a.rs"], 1000.0);
        assert_eq!(widths.len(), 1);
        // 4 chars * 7.4 + 54 = 83.6, inside [80, 240].
        assert!((widths[0] - 83.6).abs() < 0.01);

        let widths = editor_tab_widths(&["a"], 1000.0);
        // 1 char * 7.4 + 54 = 61.4, clamped up to the 80px floor.
        assert!((widths[0] - MIN_TAB_WIDTH).abs() < 0.01);
    }

    #[test]
    fn long_titles_cap_at_maximum_width() {
        let title = "a".repeat(100);
        let widths = editor_tab_widths(&[title], 10_000.0);
        assert!((widths[0] - MAX_TAB_WIDTH).abs() < 0.01);
    }

    #[test]
    fn fitting_tabs_are_not_shrunk() {
        let titles = vec!["a.rs".to_owned(), "b.rs".to_owned()];
        let widths = editor_tab_widths(&titles, 1000.0);
        assert!((widths[0] - 83.6).abs() < 0.01);
        assert!((widths[1] - 83.6).abs() < 0.01);
    }

    #[test]
    fn tabs_shrink_proportionally_to_fit_available_width() {
        let titles = vec!["a".repeat(60), "b".repeat(60)]; // each fits at 240px
        let widths = editor_tab_widths(&titles, 300.0);
        assert!((widths.iter().sum::<f32>() - 300.0).abs() < 0.01);
        assert!(widths.iter().all(|w| *w >= MIN_TAB_WIDTH));
        assert!((widths[0] - 150.0).abs() < 0.01);
        assert!((widths[1] - 150.0).abs() < 0.01);
    }

    #[test]
    fn tabs_never_shrink_below_minimum_width() {
        let titles = vec!["a".repeat(60), "b".repeat(60)];
        // 100px is below the 2 * 80px floor: both tabs stay at the floor and
        // the remaining overflow is left to the horizontal scroll area.
        let widths = editor_tab_widths(&titles, 100.0);
        assert!(widths.iter().all(|w| (*w - MIN_TAB_WIDTH).abs() < 0.01));
    }

    #[test]
    fn empty_titles_yield_no_widths() {
        let widths: Vec<f32> = editor_tab_widths(&[] as &[&str], 500.0);
        assert!(widths.is_empty());
    }
}
