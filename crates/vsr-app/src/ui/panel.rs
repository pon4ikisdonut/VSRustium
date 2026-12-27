//! Integrated bottom panel: live PTY Terminal, Problems, Output, and Debug Console.

use egui::{
    pos2, vec2, Align, Align2, Color32, CornerRadius, Event, FontId, Key, Layout, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui,
};
use vsr_core::DiagnosticSeverity;
use vsr_terminal::TerminalId;

use crate::log_buffer::LogLevel;
use crate::state::{PanelTab, TabContent, VsrAppState};
use crate::theme::color32_to_rgb;

/// Renders the bottom panel tabs and active content.
pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let mut close_panel = false;
    let mut new_term = false;

    egui::Frame::new()
        .fill(p.panel_bg)
        .stroke(Stroke::new(1.0_f32, p.panel_border))
        .inner_margin(egui::Margin::ZERO)
        .show(ui, |ui| {
            // Tab strip: explicit 35px header (VS Code panel title height).
            egui::Frame::new().fill(p.panel_bg).inner_margin(egui::Margin::symmetric(12, 0)).show(
                ui,
                |ui| {
                    ui.set_height(35.0);
                    let strip_rect = ui.max_rect();
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 18.0;
                        let (errs, warns) = state.total_diagnostics();
                        let problems_label = if errs + warns > 0 {
                            format!("PROBLEMS ({})", errs + warns)
                        } else {
                            "PROBLEMS".to_owned()
                        };

                        let tabs = [
                            (PanelTab::Problems, problems_label),
                            (PanelTab::Output, "OUTPUT".to_owned()),
                            (PanelTab::DebugConsole, "DEBUG CONSOLE".to_owned()),
                            (PanelTab::Terminal, "TERMINAL".to_owned()),
                        ];

                        for (tab, label) in tabs {
                            let active = state.active_panel_tab == tab;
                            let fg = if active {
                                p.panel_title_active_fg
                            } else {
                                p.panel_title_inactive_fg
                            };
                            let resp = ui.add(
                                egui::Label::new(
                                    RichText::new(label).size(11.0).strong().color(fg),
                                )
                                .sense(Sense::click()),
                            );
                            if active {
                                // 1px active underline pinned to the bottom of the 35px strip.
                                let underline = Rect::from_min_max(
                                    pos2(resp.rect.left(), strip_rect.bottom() - 1.0),
                                    pos2(resp.rect.right(), strip_rect.bottom()),
                                );
                                ui.painter().rect_filled(
                                    underline,
                                    CornerRadius::ZERO,
                                    p.panel_title_active_border,
                                );
                            }
                            if resp.clicked() {
                                state.active_panel_tab = tab;
                                if tab == PanelTab::Terminal && state.terminal_manager.is_empty() {
                                    new_term = true;
                                }
                            }
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if ui.small_button("×").on_hover_text("Close Panel (Ctrl+J)").clicked()
                            {
                                close_panel = true;
                            }
                            if state.active_panel_tab == PanelTab::Terminal
                                && ui.small_button("+").on_hover_text("New Terminal").clicked()
                            {
                                new_term = true;
                            }
                        });
                    });
                },
            );

            ui.separator();

            match state.active_panel_tab {
                PanelTab::Terminal => show_terminal(state, ui),
                PanelTab::Problems => show_problems(state, ui),
                PanelTab::Output => show_output(state, ui),
                PanelTab::DebugConsole => show_debug_console(state, ui),
            }
        });

    if new_term {
        state.spawn_terminal_tab();
    }
    if close_panel {
        state.panel_visible = false;
        state.terminal_focused = false;
        state.debug_console_focused = false;
        state.debug_console_repl_id = None;
    }
}

fn show_terminal(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    if state.terminal_manager.is_empty() {
        ui.centered_and_justified(|ui| {
            if ui.button("Spawn Terminal Shell").clicked() {
                state.spawn_terminal_tab();
            }
        });
        return;
    }

    let term_font_size = state.settings.terminal_integrated_font_size.clamp(9.0, 28.0);
    let font_id = FontId::monospace(term_font_size);
    let cell_w = ui.fonts(|f| f.glyph_width(&font_id, 'M')).max(term_font_size * 0.56);
    let cell_h = (term_font_size * 1.32).round();

    let mut switch_id: Option<TerminalId> = None;
    let mut kill_id: Option<TerminalId> = None;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let avail = ui.available_size();
        let side_w = if state.terminal_manager.len() > 1 { 120.0 } else { 0.0 };
        let grid_w = (avail.x - side_w).max(60.0);

        let (grid_rect, resp) =
            ui.allocate_exact_size(vec2(grid_w, avail.y), Sense::click_and_drag());
        if resp.clicked() || resp.drag_started() {
            state.terminal_focused = true;
            state.editor_focused = false;
        }

        // Sync PTY dimensions to grid pixel area
        let cols = ((grid_rect.width() - 10.0) / cell_w).floor().max(10.0) as u16;
        let rows = ((grid_rect.height() - 8.0) / cell_h).floor().max(3.0) as u16;
        if (rows, cols) != state.terminal_last_size {
            state.terminal_last_size = (rows, cols);
            state.terminal_manager.resize_all(rows, cols);
        }

        let painter = ui.painter_at(grid_rect);
        painter.rect_filled(grid_rect, CornerRadius::ZERO, p.terminal_bg);

        let mut copy_text_out: Option<String> = None;
        let ctx_copy = ui.ctx().clone();

        if let Some(tab) = state.terminal_manager.active() {
            // Mouse-wheel scrollback
            if ui.rect_contains_pointer(grid_rect) {
                let wheel = ui.input(|i| i.smooth_scroll_delta.y);
                if wheel.abs() > 1.0 {
                    let delta_lines = (wheel / cell_h).round() as isize;
                    let cur = tab.session.scrollback() as isize;
                    let next = (cur + delta_lines).max(0) as usize;
                    tab.session.set_scrollback(next);
                }
            }

            let origin = pos2(grid_rect.left() + 6.0, grid_rect.top() + 4.0);

            // Pointer drag selection inside terminal grid
            if resp.drag_started() {
                if let Some(ptr) = resp.interact_pointer_pos() {
                    let c = ((ptr.x - origin.x) / cell_w).floor().clamp(0.0, cols as f32) as u16;
                    let r = ((ptr.y - origin.y) / cell_h).floor().clamp(0.0, rows as f32) as u16;
                    state.terminal_selection =
                        Some(crate::state::TerminalSelection { anchor: (r, c), head: (r, c) });
                    state.terminal_selecting = true;
                }
            } else if resp.dragged() && state.terminal_selecting {
                if let (Some(sel), Some(ptr)) =
                    (&mut state.terminal_selection, resp.interact_pointer_pos())
                {
                    let c = ((ptr.x - origin.x) / cell_w).floor().clamp(0.0, cols as f32) as u16;
                    let r = ((ptr.y - origin.y) / cell_h).floor().clamp(0.0, rows as f32) as u16;
                    sel.head = (r, c);
                }
            } else if resp.drag_stopped() {
                state.terminal_selecting = false;
            } else if resp.clicked() {
                state.terminal_selection = None;
            }

            let snap = tab.session.snapshot();
            let default_fg = color32_to_rgb(p.terminal_fg);
            let default_bg = color32_to_rgb(p.terminal_bg);
            let sel_opt = state.terminal_selection;

            for r in 0..snap.rows {
                let y = origin.y + (r as f32) * cell_h;
                if y > grid_rect.bottom() {
                    break;
                }
                for c in 0..snap.cols {
                    let Some(cell) = snap.cell(r, c) else {
                        continue;
                    };
                    if cell.is_wide_continuation {
                        continue;
                    }
                    let x = origin.x + (c as f32) * cell_w;
                    if x > grid_rect.right() {
                        break;
                    }
                    let (mut fg_rgb, mut bg_rgb) =
                        (cell.fg.to_rgb(default_fg), cell.bg.to_rgb(default_bg));
                    if cell.inverse {
                        std::mem::swap(&mut fg_rgb, &mut bg_rgb);
                    }
                    let fg = Color32::from_rgb(fg_rgb[0], fg_rgb[1], fg_rgb[2]);
                    let bg = Color32::from_rgb(bg_rgb[0], bg_rgb[1], bg_rgb[2]);

                    if sel_opt.is_some_and(|s| s.contains(r, c)) {
                        let cell_rect = Rect::from_min_size(pos2(x, y), vec2(cell_w + 0.5, cell_h));
                        painter.rect_filled(cell_rect, CornerRadius::ZERO, p.editor_selection_bg);
                    } else if bg != p.terminal_bg {
                        let cell_rect = Rect::from_min_size(pos2(x, y), vec2(cell_w + 0.5, cell_h));
                        painter.rect_filled(cell_rect, CornerRadius::ZERO, bg);
                    }
                    if cell.ch != ' ' && cell.ch != '\0' {
                        let mut buf = [0u8; 4];
                        let s = cell.ch.encode_utf8(&mut buf);
                        painter.text(
                            pos2(x, y + cell_h * 0.5),
                            Align2::LEFT_CENTER,
                            s,
                            font_id.clone(),
                            fg,
                        );
                    }
                    if cell.underline {
                        painter.line_segment(
                            [pos2(x, y + cell_h - 1.5), pos2(x + cell_w, y + cell_h - 1.5)],
                            Stroke::new(1.0_f32, fg),
                        );
                    }
                }
            }

            // Scrollback indicator pill when scrolled up
            if snap.scrollback_offset > 0 {
                let badge = Rect::from_min_size(
                    pos2(grid_rect.right() - 104.0, grid_rect.top() + 6.0),
                    vec2(96.0, 18.0),
                );
                painter.rect_filled(badge, CornerRadius::same(4), p.accent.linear_multiply(0.85));
                painter.text(
                    badge.center(),
                    Align2::CENTER_CENTER,
                    format!("+{:} lines", snap.scrollback_offset),
                    FontId::proportional(10.5),
                    p.accent_foreground,
                );
            }

            // Cursor block (only when viewing live bottom)
            if snap.cursor_visible && snap.alive && snap.scrollback_offset == 0 {
                let (cr, cc) = snap.cursor;
                let cx = origin.x + (cc as f32) * cell_w;
                let cy = origin.y + (cr as f32) * cell_h;
                let crect = Rect::from_min_size(pos2(cx, cy), vec2(cell_w, cell_h));
                if state.terminal_focused {
                    painter.rect_filled(
                        crect,
                        CornerRadius::ZERO,
                        p.terminal_cursor.linear_multiply(0.75),
                    );
                } else {
                    painter.rect_stroke(
                        crect,
                        CornerRadius::ZERO,
                        Stroke::new(1.0_f32, p.terminal_cursor),
                        egui::StrokeKind::Inside,
                    );
                }
            }

            // Forward keyboard events to live PTY when focused
            if state.terminal_focused && matches!(state.overlay, crate::state::Overlay::None) {
                let events = ui.input(|i| i.events.clone());
                for ev in events {
                    if let Event::Key { key: Key::C, pressed: true, modifiers, .. } = &ev {
                        if (modifiers.ctrl || modifiers.command) && modifiers.shift {
                            if let Some(sel) = state.terminal_selection {
                                copy_text_out = Some(extract_terminal_selection(&snap, sel));
                            }
                            continue;
                        }
                    }
                    if let Event::Key { key: Key::V, pressed: true, modifiers, .. } = &ev {
                        if (modifiers.ctrl || modifiers.command) && modifiers.shift {
                            if let Some(clip) = crate::actions::read_from_clipboard() {
                                let payload =
                                    vsr_terminal::wrap_paste(&clip, snap.bracketed_paste());
                                let _ = tab.session.write_bytes(&payload);
                            }
                            continue;
                        }
                    }
                    if let Event::Paste(text) = &ev {
                        let payload = vsr_terminal::wrap_paste(text, snap.bracketed_paste());
                        let _ = tab.session.write_bytes(&payload);
                        continue;
                    }
                    if let Some(bytes) = encode_terminal_event(&ev, snap.application_cursor()) {
                        if tab.session.scrollback() > 0 {
                            tab.session.set_scrollback(0);
                        }
                        let _ = tab.session.write_bytes(&bytes);
                    }
                }
            }
        }
        if let Some(text) = copy_text_out {
            crate::actions::copy_to_clipboard(&ctx_copy, &text);
        }

        // Terminal tab list on right when multiple terminals open
        if side_w > 0.0 {
            let active_id = state.terminal_manager.active_id();
            ui.allocate_ui_with_layout(
                vec2(side_w, avail.y),
                Layout::top_down(Align::LEFT),
                |ui| {
                    for tab in state.terminal_manager.tabs() {
                        let active = active_id == Some(tab.id);
                        ui.horizontal(|ui| {
                            if ui.selectable_label(active, &tab.title).clicked() {
                                switch_id = Some(tab.id);
                            }
                            if ui.small_button("×").clicked() {
                                kill_id = Some(tab.id);
                            }
                        });
                    }
                },
            );
        }
    });

    if let Some(id) = switch_id {
        state.terminal_manager.switch(id);
    }
    if let Some(id) = kill_id {
        state.terminal_manager.close(id);
    }
}

fn extract_terminal_selection(
    snap: &vsr_terminal::TerminalSnapshot,
    sel: crate::state::TerminalSelection,
) -> String {
    let ((sr, sc), (er, ec)) = sel.ordered();
    let mut lines = Vec::new();
    for r in sr..=er.min(snap.rows.saturating_sub(1)) {
        let col_start = if r == sr { sc } else { 0 };
        let col_end = if r == er { ec } else { snap.cols.saturating_sub(1) };
        let mut line = String::new();
        for c in col_start..=col_end.min(snap.cols.saturating_sub(1)) {
            if let Some(cell) = snap.cell(r, c) {
                if !cell.is_wide_continuation {
                    line.push(cell.ch);
                }
            }
        }
        lines.push(line.trim_end().to_owned());
    }
    lines.join("\n")
}

fn encode_terminal_event(ev: &Event, app_cursor_mode: bool) -> Option<Vec<u8>> {
    use vsr_terminal::{encode_key_event, TerminalKey, TerminalKeyMods};
    match ev {
        Event::Text(text) => {
            if text.is_empty() {
                None
            } else {
                Some(text.as_bytes().to_vec())
            }
        }
        Event::Key { key, pressed: true, modifiers, .. } => {
            if (modifiers.ctrl || modifiers.command) && *key == Key::Backtick {
                return None; // reserved for toggle terminal
            }
            let mods = TerminalKeyMods::new(
                modifiers.ctrl || modifiers.command,
                modifiers.alt,
                modifiers.shift,
            );
            let tkey = match key {
                Key::Enter => TerminalKey::Enter,
                Key::Backspace => TerminalKey::Backspace,
                Key::Tab if modifiers.shift => TerminalKey::BackTab,
                Key::Tab => TerminalKey::Tab,
                Key::Escape => TerminalKey::Escape,
                Key::ArrowUp => TerminalKey::Up,
                Key::ArrowDown => TerminalKey::Down,
                Key::ArrowRight => TerminalKey::Right,
                Key::ArrowLeft => TerminalKey::Left,
                Key::Home => TerminalKey::Home,
                Key::End => TerminalKey::End,
                Key::Insert => TerminalKey::Insert,
                Key::Delete => TerminalKey::Delete,
                Key::PageUp => TerminalKey::PageUp,
                Key::PageDown => TerminalKey::PageDown,
                Key::F1 => TerminalKey::F(1),
                Key::F2 => TerminalKey::F(2),
                Key::F3 => TerminalKey::F(3),
                Key::F4 => TerminalKey::F(4),
                Key::F5 => TerminalKey::F(5),
                Key::F6 => TerminalKey::F(6),
                Key::F7 => TerminalKey::F(7),
                Key::F8 => TerminalKey::F(8),
                Key::F9 => TerminalKey::F(9),
                Key::F10 => TerminalKey::F(10),
                Key::F11 => TerminalKey::F(11),
                Key::F12 => TerminalKey::F(12),
                k if mods.ctrl || mods.alt => {
                    let ch = k.name().chars().next()?;
                    if k.name().len() == 1 {
                        TerminalKey::Char(ch.to_ascii_lowercase())
                    } else {
                        return None;
                    }
                }
                _ => return None,
            };
            let bytes = encode_key_event(tkey, mods, app_cursor_mode);
            (!bytes.is_empty()).then_some(bytes)
        }
        _ => None,
    }
}

fn show_problems(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let mut jump: Option<(std::path::PathBuf, usize, usize)> = None;

    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let mut total = 0usize;
        for tab in &state.tabs {
            let TabContent::Editor(doc) = &tab.content else {
                continue;
            };
            if doc.diagnostics.is_empty() {
                continue;
            }
            ui.label(
                RichText::new(format!("{} ({})", doc.display_name(), doc.diagnostics.len()))
                    .size(12.0)
                    .strong()
                    .color(p.foreground),
            );
            for d in &doc.diagnostics {
                total += 1;
                let col = p.diagnostic_color(d.severity);
                let tag = match d.severity {
                    DiagnosticSeverity::Error => "ERR",
                    DiagnosticSeverity::Warning => "WRN",
                    DiagnosticSeverity::Information => "INF",
                    DiagnosticSeverity::Hint => "HNT",
                };
                let label = format!(
                    "  [{tag}] {}:{}  {}",
                    d.range.start.line + 1,
                    d.range.start.character + 1,
                    d.message
                );
                if ui
                    .selectable_label(false, RichText::new(label).size(11.5).monospace().color(col))
                    .clicked()
                {
                    if let Some(path) = &doc.path {
                        jump = Some((
                            path.clone(),
                            d.range.start.line + 1,
                            d.range.start.character + 1,
                        ));
                    }
                }
            }
        }
        if total == 0 {
            ui.add_space(10.0);
            ui.label(
                RichText::new("No problems have been detected in the workspace.")
                    .size(12.0)
                    .color(p.muted_fg),
            );
        }
    });

    if let Some((path, line, col)) = jump {
        state.open_file_at(&path, line, col);
    }
}

fn show_output(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let entries = state.log_buffer.snapshot();
    ui.horizontal(|ui| {
        if ui.small_button("Clear Output").clicked() {
            state.log_buffer.clear();
        }
    });
    ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
        for entry in &entries {
            let col = match entry.level {
                LogLevel::Error => p.error_fg,
                LogLevel::Warn => p.warning_fg,
                LogLevel::Info => p.foreground,
                LogLevel::Debug | LogLevel::Trace => p.muted_fg,
            };
            ui.label(RichText::new(entry.format_line()).monospace().size(11.5).color(col));
        }
    });
}

fn show_debug_console(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();

    // Console output area
    ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
        for line in &state.debug.console_lines {
            let color = if line.starts_with("[error]") {
                p.error_fg
            } else if line.starts_with("> ") {
                p.accent_foreground
            } else if line.starts_with("[event]") || line.starts_with("[info]") {
                p.muted_fg
            } else {
                p.foreground
            };
            ui.label(RichText::new(line).monospace().size(11.5).color(color));
        }
    });

    ui.separator();

    // REPL input row
    ui.horizontal(|ui| {
        ui.label(RichText::new(">").size(12.0).monospace().color(p.accent_foreground));
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.debug.console_input)
                .hint_text("Enter expression to evaluate (REPL)...")
                .desired_width(f32::INFINITY),
        );
        // Remember the REPL widget id so the app shell can derive actual REPL
        // keyboard focus from egui each frame.
        state.debug_console_repl_id = Some(resp.id);
        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            state.evaluate_debug_expression();
        }
        if resp.clicked() {
            state.debug_console_focused = true;
            state.editor_focused = false;
            state.terminal_focused = false;
        }
    });
}
