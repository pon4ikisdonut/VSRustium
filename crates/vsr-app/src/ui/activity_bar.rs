//! 48px vertical Activity Bar matching Visual Studio Code.

use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Layout, Rect, Sense, Stroke, Ui,
};

use crate::actions::{execute_command, toggle_activity_view};
use crate::state::{ActivityView, VsrAppState};
use crate::ui::icons;

/// Width of the Activity Bar in logical pixels.
pub const ACTIVITY_BAR_WIDTH: f32 = 48.0;

/// Renders the left vertical Activity Bar.
pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let ctx = ui.ctx().clone();
    let git_badge = state.git_status.total_changes();
    let mut pending_view: Option<ActivityView> = None;
    let mut pending_cmd: Option<&'static str> = None;

    egui::Frame::new()
        .fill(p.activity_bar_bg)
        .stroke(Stroke::new(1.0_f32, p.activity_bar_border))
        .inner_margin(egui::Margin::ZERO)
        .show(ui, |ui| {
            ui.set_width(ACTIVITY_BAR_WIDTH);
            ui.with_layout(Layout::top_down(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;

                let items: &[(ActivityView, &str, usize)] = &[
                    (ActivityView::Explorer, "Explorer (Ctrl+Shift+E)", 0),
                    (ActivityView::Search, "Search (Ctrl+Shift+F)", 0),
                    (ActivityView::SourceControl, "Source Control (Ctrl+Shift+G)", git_badge),
                    (ActivityView::Debug, "Run and Debug (Ctrl+Shift+D)", 0),
                    (ActivityView::Extensions, "Extensions (Ctrl+Shift+X)", 0),
                ];

                for &(view, tooltip, badge) in items {
                    let is_active = state.sidebar_visible && state.active_view == view;
                    let (rect, resp) =
                        ui.allocate_exact_size(vec2(ACTIVITY_BAR_WIDTH, 48.0), Sense::click());
                    let fg = if is_active || resp.hovered() {
                        p.activity_bar_fg
                    } else {
                        p.activity_bar_inactive_fg
                    };

                    if is_active {
                        let bar = Rect::from_min_max(
                            rect.left_top(),
                            pos2(rect.left() + 2.0, rect.bottom()),
                        );
                        ui.painter().rect_filled(
                            bar,
                            CornerRadius::ZERO,
                            p.activity_bar_active_border,
                        );
                    }

                    let icon_rect = rect.shrink(12.0);
                    match view {
                        ActivityView::Explorer => {
                            icons::draw_explorer_icon(ui.painter(), icon_rect, fg);
                        }
                        ActivityView::Search => {
                            icons::draw_search_icon(ui.painter(), icon_rect, fg);
                        }
                        ActivityView::SourceControl => {
                            icons::draw_git_icon(ui.painter(), icon_rect, fg);
                        }
                        ActivityView::Debug => {
                            icons::draw_debug_icon(ui.painter(), icon_rect, fg);
                        }
                        ActivityView::Extensions => {
                            icons::draw_extensions_icon(ui.painter(), icon_rect, fg);
                        }
                    }

                    if badge > 0 {
                        let label = if badge > 99 { "99+".to_owned() } else { badge.to_string() };
                        let bw = (label.len() as f32 * 6.5 + 7.0).max(16.0);
                        let badge_rect = Rect::from_center_size(
                            pos2(rect.right() - 13.0, rect.bottom() - 13.0),
                            vec2(bw, 15.0),
                        );
                        ui.painter().rect_filled(badge_rect, CornerRadius::same(8), p.badge_bg);
                        ui.painter().text(
                            badge_rect.center(),
                            Align2::CENTER_CENTER,
                            label,
                            FontId::proportional(9.5),
                            p.badge_fg,
                        );
                    }

                    if resp.on_hover_text(tooltip).clicked() {
                        pending_view = Some(view);
                    }
                }

                // Push Manage/Settings gear icon to the bottom
                let remaining = ui.available_height();
                if remaining > 48.0 {
                    ui.add_space(remaining - 48.0);
                }

                let (gear_rect, gear_resp) =
                    ui.allocate_exact_size(vec2(ACTIVITY_BAR_WIDTH, 48.0), Sense::click());
                let gear_fg = if gear_resp.hovered() {
                    p.activity_bar_fg
                } else {
                    p.activity_bar_inactive_fg
                };
                icons::draw_gear_icon(ui.painter(), gear_rect.shrink(12.0), gear_fg);
                gear_resp.context_menu(|ui| {
                    if ui.button("Command Palette...   Ctrl+Shift+P").clicked() {
                        pending_cmd = Some("workbench.action.showCommands");
                        ui.close_menu();
                    }
                    if ui.button("Settings             Ctrl+,").clicked() {
                        pending_cmd = Some("workbench.action.openSettings");
                        ui.close_menu();
                    }
                    if ui.button("Color Theme...").clicked() {
                        pending_cmd = Some("workbench.action.selectTheme");
                        ui.close_menu();
                    }
                    if ui.button("Keyboard Shortcuts").clicked() {
                        pending_cmd = Some("workbench.action.openGlobalKeybindings");
                        ui.close_menu();
                    }
                });
                if gear_resp.on_hover_text("Manage / Settings (Ctrl+,)").clicked() {
                    pending_cmd = Some("workbench.action.openSettings");
                }

                // Subtle separator right edge
                let _ = Color32::TRANSPARENT;
            });
        });

    if let Some(view) = pending_view {
        toggle_activity_view(state, view);
        if view == ActivityView::SourceControl {
            state.spawn_git_status();
        }
    }
    if let Some(cmd) = pending_cmd {
        execute_command(state, &ctx, cmd);
    }
}
