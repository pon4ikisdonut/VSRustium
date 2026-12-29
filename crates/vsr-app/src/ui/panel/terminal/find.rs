//! Terminal-local Find. The field replaces the header, never a row of the PTY.
use crate::state::{Overlay, PanelTab, VsrAppState};
use crate::theme::ThemePalette;
use egui::{vec2, Align2, FontId, Id, Key, Modifiers, Painter, Pos2, Rect, Stroke, Ui, Vec2};
use vsr_core::NotificationLevel;
use vsr_terminal::{session::TerminalFind, TerminalId, TerminalSnapshot};

pub(crate) struct FindBar {
    pub(super) terminal: TerminalId,
    pub(super) search: TerminalFind,
    query: String,
    opening: bool,
}

pub(crate) fn open(state: &mut VsrAppState) {
    if state.overlay != Overlay::None || state.lsp_picker_open() {
        return;
    }
    let Some(terminal) = state.terminal_manager.active_id() else {
        state.toast(NotificationLevel::Info, "No open terminals");
        return;
    };
    state.terminal_find = Some(FindBar {
        terminal,
        search: TerminalFind::default(),
        query: String::new(),
        opening: true,
    });
    state.panel_visible = true;
    state.active_panel_tab = PanelTab::Terminal;
    state.terminal_focused = true;
    state.terminal_selection = None;
    state.terminal_selecting = false;
    state.editor_focused = false;
    state.debug_console_focused = false;
    state.debug_console_repl_id = None;
}

pub(in crate::ui::panel) fn show(state: &mut VsrAppState, ui: &mut Ui, header: Rect) {
    let Some(mut bar) = state.terminal_find.take() else { return };
    let id = Id::new("terminal-find");
    let active = state.terminal_manager.active_id() == Some(bar.terminal)
        && state.active_panel_tab == PanelTab::Terminal
        && state.terminal_focused
        && !crate::app::modal_input_active(state, ui.ctx());
    let outside = ui.input(|i| {
        i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|pos| !header.contains(pos))
    });
    if !active || outside || ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        ui.memory_mut(|m| m.surrender_focus(id));
        ui.ctx().request_repaint();
        return;
    }
    if bar.opening {
        // Never carry TextEdit undo history from a different session.
        egui::text_edit::TextEditState::default().store(ui.ctx(), id);
        bar.opening = false;
    } else if ui.memory(|m| m.focused().is_some_and(|focus| focus != id))
        && crate::app::editing_text_field(ui.ctx())
    {
        ui.ctx().request_repaint();
        return;
    }
    ui.memory_mut(|m| m.request_focus(id));
    let p = &state.palette;
    let y = header.center().y;
    let mut right = header.right() - 6.;
    if super::super::action(ui, p, &mut right, y, '\u{ea76}', "Close Find (Escape)").clicked() {
        ui.memory_mut(|m| m.surrender_focus(id));
        ui.ctx().request_repaint();
        return;
    }
    let mut previous = ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter));
    let mut next = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    if header.width() >= 230. {
        next |=
            super::super::action(ui, p, &mut right, y, '\u{ea9a}', "Next Match (Enter)").clicked();
        previous |=
            super::super::action(ui, p, &mut right, y, '\u{eaa1}', "Previous Match (Shift+Enter)")
                .clicked();
    }
    if header.width() >= 180. {
        let label = match bar.search.progress() {
            _ if bar.query.is_empty() => "Terminal".to_owned(),
            None => "Searching…".to_owned(),
            Some((_, 0, _)) => "No results".to_owned(),
            Some((i, total, limited)) => format!("{i}/{total}{}", if limited { "+" } else { "" }),
        };
        ui.painter().text(
            egui::pos2(right - 6., y),
            Align2::RIGHT_CENTER,
            label,
            FontId::proportional(12.),
            p.foreground,
        );
        right -= 92.;
    }
    let left = header.left() + 8.;
    let rect = Rect::from_min_size(
        egui::pos2(left, y - 11.),
        vec2((right - left - 4.).clamp(1., 420.), 22.),
    );
    ui.painter().rect(rect, 4, p.input_bg, Stroke::new(1_f32, p.accent), egui::StrokeKind::Inside);
    let field = egui::TextEdit::singleline(&mut bar.query)
        .id(id)
        .frame(false)
        .desired_width(rect.width())
        .margin(egui::Margin::symmetric(5, 3))
        .font(FontId::proportional(13.))
        .text_color(p.input_fg)
        .char_limit(TerminalFind::QUERY_LIMIT)
        .hint_text("Find in Terminal");
    let response = ui.put(rect, field)
        .on_hover_text("Search this terminal’s screen and scrollback. Enter for next, Shift+Enter for previous, Escape to close. Up to 256 characters and the latest 10,000 matches.");
    if response.changed() {
        bar.search = TerminalFind::new(&bar.query);
    }
    if previous || next {
        bar.search.step(previous);
    }
    response.request_focus();
    state.terminal_find = Some(bar);
}

impl FindBar {
    pub(super) fn paint(
        &self,
        painter: &Painter,
        snap: &TerminalSnapshot,
        origin: Pos2,
        cell: Vec2,
        p: &ThemePalette,
    ) {
        if self.query.is_empty() || self.search.progress().is_none() {
            return;
        }
        for row in 0..snap.rows {
            for (columns, current) in self.search.highlights(snap.scrollback_offset, row, snap.cols)
            {
                let min = origin + vec2(f32::from(columns.start) * cell.x, f32::from(row) * cell.y);
                let rect = Rect::from_min_size(min, vec2(columns.len() as f32 * cell.x, cell.y));
                let color =
                    if current { p.editor_find_match_bg } else { p.editor_find_match_highlight_bg };
                painter.rect_filled(rect, 1, color.gamma_multiply(0.65));
                if current {
                    painter.rect_stroke(
                        rect,
                        1,
                        Stroke::new(1.5_f32, p.accent),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
    }
}
