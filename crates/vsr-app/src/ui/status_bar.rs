//! 22px bottom Status Bar matching Visual Studio Code.

use egui::{vec2, Align, Layout, RichText, Sense, Stroke, Ui};
use vsr_core::LspServerState;

use crate::actions::execute_command;
use crate::state::{PanelTab, VsrAppState};
use crate::ui::icons;

/// Renders the bottom status bar.
pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let ctx = ui.ctx().clone();
    let bar_bg =
        if state.workspace_root.is_some() { p.status_bar_bg } else { p.status_bar_no_folder_bg };
    let bar_fg =
        if state.workspace_root.is_some() { p.status_bar_fg } else { egui::Color32::WHITE };

    let (errors, warnings) = state.total_diagnostics();
    let mut pending_cmd: Option<&'static str> = None;
    let mut open_problems = false;

    egui::Frame::new()
        .fill(bar_bg)
        .stroke(Stroke::new(1.0_f32, p.status_bar_border))
        .inner_margin(egui::Margin::symmetric(8, 0))
        .show(ui, |ui| {
            ui.set_height(22.0);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;

                // Left side: Git branch + diagnostics + LSP status
                if let Some(branch) = &state.git_status.branch {
                    let resp = ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                        icons::draw_git_icon(ui.painter(), r, bar_fg);
                        let mut label = branch.clone();
                        if state.git_status.ahead > 0 || state.git_status.behind > 0 {
                            label = format!(
                                "{label} ({}↓ {}↑)",
                                state.git_status.behind, state.git_status.ahead
                            );
                        }
                        ui.add(
                            egui::Label::new(RichText::new(label).size(11.5).color(bar_fg))
                                .sense(Sense::click()),
                        )
                    });
                    if resp.inner.on_hover_text("Open Source Control").clicked() {
                        pending_cmd = Some("workbench.view.scm");
                    }
                }

                let diag_resp = ui.add(
                    egui::Label::new(
                        RichText::new(format!("E:{errors}  W:{warnings}")).size(11.5).color(bar_fg),
                    )
                    .sense(Sense::click()),
                );
                if diag_resp.on_hover_text("Show Problems (Ctrl+Shift+M)").clicked() {
                    open_problems = true;
                }

                if let Some(doc) = state.active_doc() {
                    let lsp_label = match state.lsp_states.get(&doc.language) {
                        Some(LspServerState::Running { .. }) => "LSP: Ready",
                        Some(LspServerState::Starting) => "LSP: Starting",
                        Some(LspServerState::Stopped) => "LSP: Available",
                        Some(LspServerState::Failed { .. }) => "LSP: Error",
                        Some(LspServerState::Unavailable { .. }) | None => "LSP: Off",
                    };
                    ui.label(
                        RichText::new(lsp_label).size(11.0).color(bar_fg.linear_multiply(0.88)),
                    );
                }

                if let Some(toast) = &state.status_toast {
                    ui.label(RichText::new(&toast.message).size(11.0).color(p.accent_foreground));
                }

                // Right side: cursor, indent, encoding, EOL, language, theme
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;

                    let theme_resp = ui.add(
                        egui::Label::new(RichText::new(&state.theme.name).size(11.0).color(bar_fg))
                            .sense(Sense::click()),
                    );
                    if theme_resp.on_hover_text("Change Color Theme").clicked() {
                        pending_cmd = Some("workbench.action.selectTheme");
                    }

                    if let Some(doc) = state.active_doc() {
                        let pos = doc.cursor_position();
                        ui.label(
                            RichText::new(doc.language.display_name()).size(11.5).color(bar_fg),
                        );
                        ui.label(RichText::new(doc.line_ending().label()).size(11.5).color(bar_fg));
                        ui.label(RichText::new(doc.encoding.label()).size(11.5).color(bar_fg));
                        let indent = if doc.insert_spaces {
                            format!("Spaces: {}", doc.tab_size)
                        } else {
                            format!("Tab Size: {}", doc.tab_size)
                        };
                        ui.label(RichText::new(indent).size(11.5).color(bar_fg));
                        let sel_info = if doc.cursors.len() > 1 {
                            format!(
                                "Ln {}, Col {} ({} cursors)",
                                pos.line + 1,
                                pos.character + 1,
                                doc.cursors.len()
                            )
                        } else {
                            format!("Ln {}, Col {}", pos.line + 1, pos.character + 1)
                        };
                        ui.label(RichText::new(sel_info).size(11.5).color(bar_fg));
                    } else {
                        ui.label(
                            RichText::new(format!("VSRustium v{}", env!("CARGO_PKG_VERSION")))
                                .size(11.0)
                                .color(bar_fg.linear_multiply(0.8)),
                        );
                    }
                });
            });
        });

    if open_problems {
        state.panel_visible = true;
        state.active_panel_tab = PanelTab::Problems;
    }
    if let Some(cmd) = pending_cmd {
        execute_command(state, &ctx, cmd);
    }
}
