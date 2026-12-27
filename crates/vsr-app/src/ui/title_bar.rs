//! VS Code-style top title bar (~34px) with menus, Command Center pill, and layout toggles.

use egui::{pos2, vec2, Align, CornerRadius, Layout, RichText, Sense, Stroke, StrokeKind, Ui};

use crate::actions::execute_command;
use crate::state::VsrAppState;
use crate::ui::icons;

/// Renders the top title bar / menu bar / command center.
pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let ctx = ui.ctx().clone();
    let mut pending_cmd: Option<&'static str> = None;

    egui::Frame::new()
        .fill(p.title_bar_bg)
        .stroke(Stroke::new(1.0_f32, p.title_bar_border))
        .inner_margin(egui::Margin::symmetric(8, 0))
        .show(ui, |ui| {
            ui.set_height(34.0);
            ui.horizontal_centered(|ui| {
                // Compact brand mark (crisp vector accent square with "VS")
                let (mark_rect, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                ui.painter().rect_filled(mark_rect, CornerRadius::same(4), p.accent);
                ui.painter().text(
                    mark_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "VR",
                    egui::FontId::proportional(9.5),
                    p.accent_foreground,
                );
                ui.add_space(4.0);

                // VS Code top menus
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.menu_button(RichText::new("File").size(12.5).color(p.title_bar_fg), |ui| {
                    if ui.button("New Untitled File    Ctrl+N").clicked() {
                        pending_cmd = Some("workbench.action.files.newUntitledFile");
                        ui.close_menu();
                    }
                    if ui.button("Open File...         Ctrl+O").clicked() {
                        pending_cmd = Some("workbench.action.files.openFile");
                        ui.close_menu();
                    }
                    if ui.button("Open Folder...").clicked() {
                        pending_cmd = Some("workbench.action.files.openFolder");
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Save                 Ctrl+S").clicked() {
                        pending_cmd = Some("workbench.action.files.save");
                        ui.close_menu();
                    }
                    if ui.button("Save As...           Ctrl+Shift+S").clicked() {
                        pending_cmd = Some("workbench.action.files.saveAs");
                        ui.close_menu();
                    }
                    if ui.button("Save All").clicked() {
                        pending_cmd = Some("workbench.action.files.saveAll");
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Settings             Ctrl+,").clicked() {
                        pending_cmd = Some("workbench.action.openSettings");
                        ui.close_menu();
                    }
                    if ui.button("Close Tab            Ctrl+W").clicked() {
                        pending_cmd = Some("workbench.action.closeActiveEditor");
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Quit                 Ctrl+Q").clicked() {
                        pending_cmd = Some("workbench.action.quit");
                        ui.close_menu();
                    }
                });

                ui.menu_button(RichText::new("Edit").size(12.5).color(p.title_bar_fg), |ui| {
                    if ui.button("Undo                 Ctrl+Z").clicked() {
                        pending_cmd = Some("undo");
                        ui.close_menu();
                    }
                    if ui.button("Redo                 Ctrl+Y").clicked() {
                        pending_cmd = Some("redo");
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Find                 Ctrl+F").clicked() {
                        pending_cmd = Some("actions.find");
                        ui.close_menu();
                    }
                    if ui.button("Replace              Ctrl+H").clicked() {
                        pending_cmd = Some("editor.action.startFindReplaceAction");
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Toggle Line Comment  Ctrl+/").clicked() {
                        pending_cmd = Some("editor.action.commentLine");
                        ui.close_menu();
                    }
                    if ui.button("Format Document      Shift+Alt+F").clicked() {
                        pending_cmd = Some("editor.action.formatDocument");
                        ui.close_menu();
                    }
                });

                ui.menu_button(RichText::new("Selection").size(12.5).color(p.title_bar_fg), |ui| {
                    if ui.button("Select All           Ctrl+A").clicked() {
                        pending_cmd = Some("editor.action.selectAll");
                        ui.close_menu();
                    }
                    if ui.button("Copy Line Down       Shift+Alt+Down").clicked() {
                        pending_cmd = Some("editor.action.copyLinesDownAction");
                        ui.close_menu();
                    }
                    if ui.button("Move Line Up         Alt+Up").clicked() {
                        pending_cmd = Some("editor.action.moveLinesUpAction");
                        ui.close_menu();
                    }
                    if ui.button("Move Line Down       Alt+Down").clicked() {
                        pending_cmd = Some("editor.action.moveLinesDownAction");
                        ui.close_menu();
                    }
                });

                ui.menu_button(RichText::new("View").size(12.5).color(p.title_bar_fg), |ui| {
                    if ui.button("Command Palette...   Ctrl+Shift+P").clicked() {
                        pending_cmd = Some("workbench.action.showCommands");
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Explorer             Ctrl+Shift+E").clicked() {
                        pending_cmd = Some("workbench.view.explorer");
                        ui.close_menu();
                    }
                    if ui.button("Search               Ctrl+Shift+F").clicked() {
                        pending_cmd = Some("workbench.view.search");
                        ui.close_menu();
                    }
                    if ui.button("Source Control       Ctrl+Shift+G").clicked() {
                        pending_cmd = Some("workbench.view.scm");
                        ui.close_menu();
                    }
                    if ui.button("Extensions           Ctrl+Shift+X").clicked() {
                        pending_cmd = Some("workbench.view.extensions");
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Toggle Side Bar      Ctrl+B").clicked() {
                        pending_cmd = Some("workbench.action.toggleSidebarVisibility");
                        ui.close_menu();
                    }
                    if ui.button("Toggle Panel         Ctrl+J").clicked() {
                        pending_cmd = Some("workbench.action.togglePanel");
                        ui.close_menu();
                    }
                    if ui.button("Toggle Word Wrap     Alt+Z").clicked() {
                        pending_cmd = Some("editor.action.toggleWordWrap");
                        ui.close_menu();
                    }
                    if ui.button("Toggle Minimap").clicked() {
                        pending_cmd = Some("editor.action.toggleMinimap");
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button("Select Color Theme...").clicked() {
                        pending_cmd = Some("workbench.action.selectTheme");
                        ui.close_menu();
                    }
                    if ui.button("Zoom In              Ctrl+=").clicked() {
                        pending_cmd = Some("workbench.action.zoomIn");
                        ui.close_menu();
                    }
                    if ui.button("Zoom Out             Ctrl+-").clicked() {
                        pending_cmd = Some("workbench.action.zoomOut");
                        ui.close_menu();
                    }
                    if ui.button("Toggle Full Screen   F11").clicked() {
                        pending_cmd = Some("workbench.action.toggleFullScreen");
                        ui.close_menu();
                    }
                });

                ui.menu_button(RichText::new("Go").size(12.5).color(p.title_bar_fg), |ui| {
                    if ui.button("Go to File...        Ctrl+P").clicked() {
                        pending_cmd = Some("workbench.action.quickOpen");
                        ui.close_menu();
                    }
                    if ui.button("Go to Line/Column... Ctrl+G").clicked() {
                        pending_cmd = Some("workbench.action.gotoLine");
                        ui.close_menu();
                    }
                    if ui.button("Go to Definition     F12").clicked() {
                        pending_cmd = Some("editor.action.revealDefinition");
                        ui.close_menu();
                    }
                });

                ui.menu_button(RichText::new("Run").size(12.5).color(p.title_bar_fg), |ui| {
                    if ui.button("Open Run and Debug   Ctrl+Shift+D").clicked() {
                        pending_cmd = Some("workbench.view.debug");
                        ui.close_menu();
                    }
                });

                ui.menu_button(RichText::new("Terminal").size(12.5).color(p.title_bar_fg), |ui| {
                    if ui.button("New Terminal         Ctrl+Shift+`").clicked() {
                        pending_cmd = Some("workbench.action.terminal.new");
                        ui.close_menu();
                    }
                    if ui.button("Toggle Terminal      Ctrl+`").clicked() {
                        pending_cmd = Some("workbench.action.terminal.toggleTerminal");
                        ui.close_menu();
                    }
                });

                ui.menu_button(RichText::new("Help").size(12.5).color(p.title_bar_fg), |ui| {
                    if ui.button("Show All Commands    F1").clicked() {
                        pending_cmd = Some("workbench.action.showCommands");
                        ui.close_menu();
                    }
                    if ui.button("About VSRustium").clicked() {
                        pending_cmd = Some("workbench.action.showAboutDialog");
                        ui.close_menu();
                    }
                });

                // Center Command Center pill & right layout toggles
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    // Quick theme switch button
                    let (theme_rect, theme_resp) =
                        ui.allocate_exact_size(vec2(24.0, 22.0), Sense::click());
                    if theme_resp.hovered() {
                        ui.painter().rect_filled(
                            theme_rect,
                            CornerRadius::same(4),
                            p.list_hover_bg,
                        );
                    }
                    icons::draw_gear_icon(ui.painter(), theme_rect.shrink(3.0), p.title_bar_fg);
                    if theme_resp.on_hover_text("Select Color Theme").clicked() {
                        pending_cmd = Some("workbench.action.selectTheme");
                    }

                    // Bottom panel toggle
                    let (panel_rect, panel_resp) =
                        ui.allocate_exact_size(vec2(24.0, 22.0), Sense::click());
                    if panel_resp.hovered() {
                        ui.painter().rect_filled(
                            panel_rect,
                            CornerRadius::same(4),
                            p.list_hover_bg,
                        );
                    }
                    icons::draw_panel_toggle_icon(
                        ui.painter(),
                        panel_rect.shrink(2.0),
                        p.title_bar_fg,
                        state.panel_visible,
                    );
                    if panel_resp.on_hover_text("Toggle Panel (Ctrl+J)").clicked() {
                        pending_cmd = Some("workbench.action.togglePanel");
                    }

                    // Primary sidebar toggle
                    let (side_rect, side_resp) =
                        ui.allocate_exact_size(vec2(24.0, 22.0), Sense::click());
                    if side_resp.hovered() {
                        ui.painter().rect_filled(side_rect, CornerRadius::same(4), p.list_hover_bg);
                    }
                    icons::draw_sidebar_toggle_icon(
                        ui.painter(),
                        side_rect.shrink(2.0),
                        p.title_bar_fg,
                        state.sidebar_visible,
                    );
                    if side_resp.on_hover_text("Toggle Primary Side Bar (Ctrl+B)").clicked() {
                        pending_cmd = Some("workbench.action.toggleSidebarVisibility");
                    }

                    // Centered Command Center search bar
                    let avail = ui.available_width();
                    if avail > 120.0 {
                        let pill_w = avail.clamp(120.0, 400.0);
                        let (pill_rect, pill_resp) =
                            ui.allocate_exact_size(vec2(pill_w, 22.0), Sense::click());
                        let bg =
                            if pill_resp.hovered() { p.list_hover_bg } else { p.command_center_bg };
                        ui.painter().rect_filled(pill_rect, CornerRadius::same(6), bg);
                        ui.painter().rect_stroke(
                            pill_rect,
                            CornerRadius::same(6),
                            Stroke::new(1.0_f32, p.command_center_border),
                            StrokeKind::Inside,
                        );

                        let label = state
                            .workspace_root
                            .as_ref()
                            .and_then(|r| r.file_name())
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "VSRustium".to_owned());

                        let icon_rect = egui::Rect::from_center_size(
                            pos2(pill_rect.left() + 16.0, pill_rect.center().y),
                            vec2(14.0, 14.0),
                        );
                        icons::draw_search_icon(ui.painter(), icon_rect, p.muted_fg);

                        ui.painter().text(
                            pill_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            label,
                            egui::FontId::proportional(12.0),
                            p.title_bar_fg,
                        );

                        if pill_resp.on_hover_text("Search files by name (Ctrl+P)").clicked() {
                            pending_cmd = Some("workbench.action.quickOpen");
                        }
                    }
                });
            });
        });

    if let Some(cmd) = pending_cmd {
        execute_command(state, &ctx, cmd);
    }
}
