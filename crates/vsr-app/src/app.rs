//! `eframe::App` shell wiring global shortcuts, theme visuals, async drainage, and layout panels.

use std::sync::Arc;

use egui::{Context, Key};

use crate::actions::execute_command;
use crate::fonts::install_fonts;
use crate::state::VsrAppState;
use crate::theme::apply_egui_visuals;
use crate::ui::{activity_bar, editor_area, overlays, panel, sidebar, status_bar, title_bar};

/// Top-level `eframe::App` holding the headless [`VsrAppState`].
pub struct VsrApp {
    pub state: VsrAppState,
    last_theme_name: String,
}

impl VsrApp {
    /// Creates a new `VsrApp`, installing system fonts, theme visuals, and repaint hook.
    pub fn new(cc: &eframe::CreationContext<'_>, mut state: VsrAppState) -> Self {
        let preferred_mono = state.settings.editor_font_family.as_deref();
        let loaded = install_fonts(&cc.egui_ctx, preferred_mono);
        if let Some(mono) = loaded.mono_path {
            state
                .log_buffer
                .push_info("fonts", format!("Loaded monospace font {}", mono.display()));
        }

        let ctx_clone = cc.egui_ctx.clone();
        state.set_repaint_callback(Arc::new(move || {
            ctx_clone.request_repaint();
        }));

        apply_egui_visuals(&cc.egui_ctx, &state.palette);
        let last_theme_name = state.theme.name.clone();
        Self { state, last_theme_name }
    }

    fn handle_global_shortcuts(&mut self, ctx: &Context) {
        let mut cmd: Option<&'static str> = None;

        ctx.input(|i| {
            let ctrl = i.modifiers.command || i.modifiers.ctrl;
            let shift = i.modifiers.shift;

            if i.key_pressed(Key::F1) {
                cmd = Some("workbench.action.showCommands");
            } else if i.key_pressed(Key::F11) {
                cmd = Some("workbench.action.toggleFullScreen");
            } else if i.key_pressed(Key::F12) {
                cmd = Some("editor.action.revealDefinition");
            } else if i.modifiers.shift && i.modifiers.alt && i.key_pressed(Key::F) {
                cmd = Some("editor.action.formatDocument");
            } else if ctrl && shift && i.key_pressed(Key::P) {
                cmd = Some("workbench.action.showCommands");
            } else if ctrl && shift && i.key_pressed(Key::E) {
                cmd = Some("workbench.view.explorer");
            } else if ctrl && shift && i.key_pressed(Key::F) {
                cmd = Some("workbench.view.search");
            } else if ctrl && shift && i.key_pressed(Key::G) {
                cmd = Some("workbench.view.scm");
            } else if ctrl && shift && i.key_pressed(Key::D) {
                cmd = Some("workbench.view.debug");
            } else if ctrl && shift && i.key_pressed(Key::X) {
                cmd = Some("workbench.view.extensions");
            } else if ctrl && shift && i.key_pressed(Key::M) {
                cmd = Some("workbench.actions.view.problems");
            } else if ctrl && shift && i.key_pressed(Key::K) {
                cmd = Some("editor.action.deleteLines");
            } else if ctrl && shift && i.key_pressed(Key::A) {
                cmd = Some("editor.action.blockComment");
            } else if ctrl && shift && i.key_pressed(Key::Enter) {
                cmd = Some("editor.action.insertLineBefore");
            } else if ctrl && shift && i.key_pressed(Key::Backtick) {
                cmd = Some("workbench.action.terminal.new");
            } else if ctrl && shift && i.key_pressed(Key::S) {
                cmd = Some("workbench.action.files.saveAs");
            } else if ctrl && i.key_pressed(Key::Space) {
                cmd = Some("editor.action.triggerSuggest");
            } else if ctrl && i.key_pressed(Key::L) {
                cmd = Some("editor.action.selectLine");
            } else if ctrl && i.key_pressed(Key::Enter) {
                cmd = Some("editor.action.insertLineAfter");
            } else if ctrl && i.key_pressed(Key::P) {
                cmd = Some("workbench.action.quickOpen");
            } else if ctrl && i.key_pressed(Key::B) {
                cmd = Some("workbench.action.toggleSidebarVisibility");
            } else if ctrl && i.key_pressed(Key::J) {
                cmd = Some("workbench.action.togglePanel");
            } else if ctrl && i.key_pressed(Key::Backtick) {
                cmd = Some("workbench.action.terminal.toggleTerminal");
            } else if ctrl && i.key_pressed(Key::Comma) {
                cmd = Some("workbench.action.openSettings");
            } else if ctrl && i.key_pressed(Key::N) {
                cmd = Some("workbench.action.files.newUntitledFile");
            } else if ctrl && i.key_pressed(Key::O) {
                cmd = Some("workbench.action.files.openFile");
            } else if ctrl && i.key_pressed(Key::W) {
                cmd = Some("workbench.action.closeActiveEditor");
            } else if ctrl && i.key_pressed(Key::G) {
                cmd = Some("workbench.action.gotoLine");
            } else if ctrl && i.key_pressed(Key::F) {
                cmd = Some("actions.find");
            } else if ctrl && i.key_pressed(Key::H) {
                cmd = Some("editor.action.startFindReplaceAction");
            } else if ctrl && i.key_pressed(Key::Backslash) {
                cmd = Some("workbench.action.splitEditor");
            } else if ctrl && i.key_pressed(Key::Equals) {
                cmd = Some("workbench.action.zoomIn");
            } else if ctrl && i.key_pressed(Key::Minus) {
                cmd = Some("workbench.action.zoomOut");
            } else if ctrl && i.key_pressed(Key::Num0) {
                cmd = Some("workbench.action.zoomReset");
            } else if ctrl && i.key_pressed(Key::Q) {
                cmd = Some("workbench.action.quit");
            } else if i.modifiers.alt && i.key_pressed(Key::Z) {
                cmd = Some("editor.action.toggleWordWrap");
            }
        });

        if let Some(c) = cmd {
            execute_command(&mut self.state, ctx, c);
        }

        // Escape closes floating find bar when no modal overlay is active
        if self.state.find_bar.open
            && matches!(self.state.overlay, crate::state::Overlay::None)
            && ctx.input(|i| i.key_pressed(Key::Escape))
        {
            self.state.find_bar.open = false;
            self.state.editor_focused = true;
        }
    }
}

impl eframe::App for VsrApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.state.drain_async_messages();

        if self.state.theme.name != self.last_theme_name {
            apply_egui_visuals(ctx, &self.state.palette);
            self.last_theme_name = self.state.theme.name.clone();
        }

        self.handle_global_shortcuts(ctx);

        // Top Title Bar / Command Center
        egui::TopBottomPanel::top("vsr_title_bar")
            .exact_height(34.0)
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                title_bar::show(&mut self.state, ui);
            });

        // Bottom Status Bar (22px)
        egui::TopBottomPanel::bottom("vsr_status_bar")
            .exact_height(22.0)
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                status_bar::show(&mut self.state, ui);
            });

        // Left Activity Bar (48px)
        egui::SidePanel::left("vsr_activity_bar")
            .exact_width(activity_bar::ACTIVITY_BAR_WIDTH)
            .resizable(false)
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                activity_bar::show(&mut self.state, ui);
            });

        // Resizable Primary Side Bar
        if self.state.sidebar_visible {
            egui::SidePanel::left("vsr_primary_sidebar")
                .default_width(self.state.sidebar_width)
                .width_range(170.0..=520.0)
                .resizable(true)
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    sidebar::show(&mut self.state, ui);
                    self.state.sidebar_width = ui.max_rect().width();
                });
        }

        // Resizable Integrated Bottom Panel
        if self.state.panel_visible {
            egui::TopBottomPanel::bottom("vsr_bottom_panel")
                .default_height(self.state.panel_height)
                .height_range(120.0..=560.0)
                .resizable(true)
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    panel::show(&mut self.state, ui);
                    self.state.panel_height = ui.max_rect().height();
                });
        }

        // Central Editor Area
        let editor_bg = self.state.palette.editor_bg;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(editor_bg)).show(ctx, |ui| {
            editor_area::show(&mut self.state, ui);
        });

        // Floating overlays (Command Palette, Quick Open, Theme Picker, Modals)
        overlays::show(&mut self.state, ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.state.terminal_manager.close_all();
        self.state.lsp_host.shutdown_all();
    }
}
