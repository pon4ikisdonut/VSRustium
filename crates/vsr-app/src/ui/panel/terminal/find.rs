//! Terminal-local Find. The field replaces the header, never a row of the PTY.
use crate::state::{Overlay, PanelTab, VsrAppState};
use crate::theme::ThemePalette;
use crate::ui::icons;
use egui::{vec2, Align2, FontId, Id, Key, Modifiers, Painter, Pos2, Rect, Stroke, Ui, Vec2};
use vsr_core::NotificationLevel;
use vsr_terminal::{session::TerminalFind, TerminalId, TerminalSnapshot};

pub(crate) struct FindBar {
    pub(super) terminal: TerminalId,
    pub(super) search: TerminalFind,
    query: String,
    whole_word: bool,
    use_regex: bool,
    opening: bool,
}

// On its sizing pass an egui tooltip can cover the adjacent button, consuming
// the next press. Resolve its measured bounds before the next input frame.
fn hint(response: egui::Response, text: &str) -> egui::Response {
    response.on_hover_ui(|ui| {
        if ui.is_sizing_pass() {
            ui.ctx().request_discard("Measure Terminal Find tooltip");
        }
        ui.label(text);
    })
}

fn action(
    ui: &Ui,
    p: &ThemePalette,
    right: &mut f32,
    y: f32,
    glyph: char,
    tip: &str,
) -> egui::Response {
    let step = super::super::ACTION;
    *right -= step;
    let rect = Rect::from_center_size(egui::pos2(*right + step / 2., y), vec2(22., 22.));
    let button = ui.interact(rect, Id::new(("terminal-find", glyph)), egui::Sense::click());
    if button.hovered() {
        ui.painter().rect_filled(rect, 5, p.list_hover_bg);
    }
    icons::codicon(ui.painter(), rect.center(), glyph, 16., p.foreground);
    hint(button, tip)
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
        whole_word: false,
        use_regex: false,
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
    if action(ui, p, &mut right, y, '\u{ea76}', "Close Find (Escape)").clicked() {
        ui.memory_mut(|m| m.surrender_focus(id));
        ui.ctx().request_repaint();
        return;
    }
    let mut previous = ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter));
    let mut next = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    if header.width() >= 305. {
        next |= action(ui, p, &mut right, y, '\u{ea9a}', "Next Match (Enter)").clicked();
        previous |=
            action(ui, p, &mut right, y, '\u{eaa1}', "Previous Match (Shift+Enter)").clicked();
    }
    let status = (header.width() >= 185.).then(|| {
        let width = (header.width() - 132.).min(118.);
        right -= width;
        Rect::from_min_size(egui::pos2(right, y - 11.), vec2(width - 4., 22.))
    });
    let modes = header.width() >= 125.;
    let field_right = if modes { right - 2. * super::super::ACTION } else { right };
    let left = header.left() + 8.;
    let rect = Rect::from_min_size(
        egui::pos2(left, y - 11.),
        vec2((field_right - left - 4.).clamp(1., 420.), 22.),
    );
    ui.painter().rect(rect, 4, p.input_bg, Stroke::new(1_f32, p.accent), egui::StrokeKind::Inside);
    // TextEdit may allocate more than its requested width. Confine its
    // click/drag area to the field and register the two buttons above it.
    let mut input = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    input.set_clip_rect(rect.intersect(ui.clip_rect()));
    let field = egui::TextEdit::singleline(&mut bar.query)
        .id(id)
        .frame(false)
        .desired_width(rect.width())
        .margin(egui::Margin::symmetric(5, 3))
        .font(FontId::proportional(13.))
        .text_color(p.input_fg)
        .char_limit(TerminalFind::QUERY_LIMIT)
        .hint_text("Find in Terminal");
    let response = input.put(rect, field);
    let mut changed = response.changed();
    if modes {
        for (value, glyph, hint) in [
            (
                &mut bar.use_regex,
                '\u{eb38}',
                "Use Regular Expression (Rust syntax). Empty matches are skipped.",
            ),
            (&mut bar.whole_word, '\u{eb7e}', "Match Whole Word (Unicode word boundaries)"),
        ] {
            let button = action(ui, p, &mut right, y, glyph, hint);
            if button.clicked() {
                *value = !*value;
                changed = true;
            }
            if *value {
                ui.painter().rect_stroke(
                    button.rect,
                    4,
                    Stroke::new(1.5_f32, p.accent),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
    if changed {
        bar.search.set_query(&bar.query, bar.whole_word, bar.use_regex);
    }
    if previous || next {
        bar.search.step(previous);
    }
    let error = bar.search.error();
    let skipped = bar.search.skipped_lines();
    let color = if error.is_some() || skipped { p.error_fg } else { p.foreground };
    if error.is_some() || skipped {
        ui.painter().rect_stroke(rect, 4, Stroke::new(1.5_f32, color), egui::StrokeKind::Inside);
    }
    if let Some(area) = status {
        let compact = area.width() < 86.;
        let mut label = match (error, bar.search.progress()) {
            (Some(msg), _) => if compact { "Error" } else { msg }.to_owned(),
            _ if bar.query.is_empty() => if compact { "" } else { "Terminal" }.to_owned(),
            (_, None) => if compact { "…" } else { "Searching…" }.to_owned(),
            (_, Some((_, 0, _))) if compact => "0".to_owned(),
            (_, Some((_, 0, _))) if skipped => "Lines skipped".to_owned(),
            (_, Some((_, 0, _))) => "No results".to_owned(),
            (_, Some((i, total, limited))) => {
                let suffix = if limited { "+" } else { "" };
                if compact {
                    format!("{total}{suffix}")
                } else {
                    format!("{i}/{total}{suffix}")
                }
            }
        };
        if skipped && error.is_none() {
            label.push('!');
        }
        ui.painter_at(area).text(
            area.right_center(),
            Align2::RIGHT_CENTER,
            label,
            FontId::proportional(12.),
            color,
        );
    }
    hint(response, match error {
        Some("Invalid regex") => "Invalid regex or pattern too complex. Use Rust syntax without lookaround or backreferences.",
        Some(message) => message,
        None if skipped => "Partial results. Whole Word and Regex skip logical lines over 8 KiB. Turn both off to search longer lines.",
        None => "Search this terminal’s screen and scrollback, ignoring case. Enter for next, Shift+Enter for previous, Escape to close. Up to 256 characters and the latest 10,000 matches. Whole Word and Regex join soft wraps and skip lines over 8 KiB.",
    }).request_focus();
    state.terminal_find = Some(bar);
}

impl FindBar {
    #[cfg(test)]
    pub(super) fn modes(&self) -> (&str, bool, bool) {
        (&self.query, self.whole_word, self.use_regex)
    }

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
