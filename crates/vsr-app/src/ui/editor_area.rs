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
    let mut toggle_split = false;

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
                            for tab in &state.tabs {
                                let active = state.active_tab == Some(tab.id);
                                let title = tab.title();
                                let dirty = tab.is_dirty();
                                let (badge, badge_col) = language_badge(tab.language());

                                let tab_w = (title.len() as f32 * 7.4 + 54.0).clamp(110.0, 240.0);
                                let (rect, resp) =
                                    ui.allocate_exact_size(vec2(tab_w, 35.0), Sense::click());

                                let bg = if active { p.tab_active_bg } else { p.tab_inactive_bg };
                                let fg = if active { p.tab_active_fg } else { p.tab_inactive_fg };
                                ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
                                if active {
                                    let top_accent = Rect::from_min_max(
                                        rect.left_top(),
                                        pos2(rect.right(), rect.top() + 2.0),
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

    if let Some(id) = select_id {
        state.active_tab = Some(id);
        state.editor_focused = true;
    }
    if let Some(id) = close_id {
        state.close_tab(id);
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

    egui::Frame::new().fill(p.editor_bg).inner_margin(egui::Margin::symmetric(14, 3)).show(
        ui,
        |ui| {
            ui.set_height(16.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(breadcrumb_text).size(11.5).color(p.breadcrumb_fg));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(lang_label).size(11.0).color(p.muted_fg));
                });
            });
        },
    );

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
            show_diff_view(&p, ui, &diff, &rel_path, staged);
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
) {
    let added_bg =
        Color32::from_rgba_unmultiplied(0x2E, 0xA0, 0x43, if p.is_dark { 55 } else { 40 });
    let deleted_bg =
        Color32::from_rgba_unmultiplied(0xF8, 0x51, 0x49, if p.is_dark { 55 } else { 40 });

    egui::Frame::new().fill(p.editor_bg).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        let mode = if staged { "Staged Index Diff" } else { "Working Tree Diff" };
        ui.label(
            RichText::new(format!("{rel_path}  —  {mode}")).size(13.0).strong().color(p.foreground),
        );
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
