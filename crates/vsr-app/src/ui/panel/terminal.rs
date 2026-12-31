mod copy;
pub(crate) mod find;
mod links;
pub(crate) mod navigation;

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, Event, FontId, Key, Rect, ScrollArea, Sense, Stroke,
    Ui,
};
use vsr_terminal::TerminalId;

use super::{icon, PanelOptions};
use crate::state::VsrAppState;
use crate::theme::color32_to_rgb;
use crate::ui::icons;

pub(super) enum Command {
    New,
    Find,
    Profile(super::profiles::Profile),
    DefaultProfile(Box<super::profiles::Change>),
    Kill(TerminalId),
    Split(TerminalId),
    Unsplit(TerminalId),
    Switch(TerminalId),
    Rename(TerminalId),
    Clear(TerminalId),
}

fn name(tab: &vsr_terminal::TerminalTab) -> std::borrow::Cow<'_, str> {
    crate::ui::review::text(tab.display_title())
}

fn tab_action(
    response: egui::Response,
    tab: &vsr_terminal::TerminalTab,
    grouped: bool,
) -> Option<Command> {
    let mut command = None;
    if response.clicked() {
        command = Some(Command::Switch(tab.id));
    }
    response.context_menu(|ui| {
        if ui.button("Split Terminal").clicked() {
            command = Some(Command::Split(tab.id));
            ui.close_menu();
        }
        if grouped && ui.button("Unsplit Terminal").clicked() {
            command = Some(Command::Unsplit(tab.id));
            ui.close_menu();
        }
        if ui.button("Rename Terminal…").clicked() {
            command = Some(Command::Rename(tab.id));
            ui.close_menu();
        }
        if ui.button("Kill Terminal…").clicked() {
            command = Some(Command::Kill(tab.id));
            ui.close_menu();
        }
    });
    response.on_hover_ui(|ui| {
        ui.label(format!("{} · {}", name(tab), tab.id.as_u64()));
        ui.weak(crate::ui::review::text(tab.session.shell()).into_owned());
        if !tab.session.is_alive() {
            ui.weak("Exited");
        }
    });
    command
}

pub(super) fn title(state: &VsrAppState, ui: &Ui, right: &mut f32, y: f32) -> Option<Command> {
    let tab = state.terminal_manager.active()?;
    let p = &state.palette;
    let text = ui.painter().layout_no_wrap(
        name(tab).into_owned(),
        FontId::proportional(13.0),
        p.foreground,
    );
    let width = text.size().x.min(95.0) + 32.0;
    *right -= width;
    let rect = Rect::from_min_size(pos2(*right, y - 11.0), vec2(width - 4.0, 22.0));
    let button = ui.interact(rect, ui.id().with(("terminal_title", tab.id)), Sense::click());
    if button.hovered() {
        ui.painter().rect_filled(rect, 5, p.list_hover_bg);
    }
    let center = rect.left_center() + vec2(11.0, 0.0);
    icons::codicon(ui.painter(), center, '\u{ea85}', 16.0, p.foreground);
    ui.painter_at(rect).galley(center + vec2(12.0, -text.size().y / 2.0), text, p.foreground);
    tab_action(button, tab, state.terminal_manager.panes(tab.id).is_some())
}

pub(super) fn list(state: &VsrAppState, ui: &mut Ui) -> Option<Command> {
    let mut command = None;
    for tab in state.terminal_manager.tabs() {
        let active = state.terminal_manager.active_id() == Some(tab.id);
        if ui.selectable_label(active, format!("{} · {}", name(tab), tab.id.as_u64())).clicked() {
            command = Some(Command::Switch(tab.id));
        }
    }
    if !state.terminal_manager.is_empty() {
        ui.separator();
    }
    if ui.button("New Terminal").clicked() {
        command = Some(Command::New);
    }
    command
}

pub(super) fn menu(state: &VsrAppState, ui: &mut Ui) -> Option<Command> {
    let mut command = list(state, ui);
    if let Some(id) = state.terminal_manager.active_id() {
        if ui.button("Find in Terminal…").clicked() {
            command = Some(Command::Find);
        }
        if ui.button("Rename Terminal…").clicked() {
            command = Some(Command::Rename(id));
        }
        if ui.button("Split Terminal").clicked() {
            command = Some(Command::Split(id));
        }
        if state.terminal_manager.panes(id).is_some() && ui.button("Unsplit Terminal").clicked() {
            command = Some(Command::Unsplit(id));
        }
        if ui.button("Clear Terminal").clicked() {
            command = Some(Command::Clear(id));
        }
        if ui.button("Kill Terminal").clicked() {
            command = Some(Command::Kill(id));
        }
    }
    command
}

pub(super) fn execute(state: &mut VsrAppState, ctx: &egui::Context, command: Command) {
    match command {
        Command::Profile(profile) => return super::profiles::launch(state, profile),
        Command::DefaultProfile(change) => return change.apply(state),
        Command::New => state.spawn_terminal_tab(),
        Command::Find => return find::open(state),
        Command::Rename(id) => return navigation::rename(state, Some(id)),
        Command::Switch(id) => return navigation::select(state, ctx, id),
        Command::Kill(id) => return navigation::kill(state, id),
        Command::Split(id) => return navigation::split(state, ctx, id),
        Command::Unsplit(id) => return navigation::unsplit(state, ctx, id),
        Command::Clear(id) => {
            if let Some(tab) = state.terminal_manager.get(id) {
                tab.session.set_scrollback(0);
                let _ = tab.session.write_bytes(b"\x0c");
            }
        }
    }
    state.terminal_focused = !state.terminal_manager.is_empty();
    state.editor_focused = !state.terminal_focused && state.active_doc().is_some();
}

pub(super) fn show(
    state: &mut VsrAppState,
    ui: &mut Ui,
    options: &mut PanelOptions,
    finding: bool,
) {
    crate::state::terminal_link::poll(state, ui.ctx());
    let mut rect = ui.max_rect();
    if state.terminal_manager.is_empty() {
        let p = &state.palette;
        let width = rect.width().min(132.0);
        let button = Rect::from_center_size(rect.center(), vec2(width, 26.0));
        let response = ui.interact(button, ui.id().with("new_terminal"), Sense::click());
        let bg = if response.hovered() { p.accent_hover } else { p.accent };
        ui.painter().rect_filled(button, 4, bg);
        let painter = ui.painter_at(button);
        icons::codicon(
            &painter,
            button.left_center() + vec2(17.0, 0.0),
            '\u{ea60}',
            16.0,
            p.accent_foreground,
        );
        painter.text(
            button.center() + vec2(8.0, 0.0),
            Align2::CENTER_CENTER,
            "New Terminal",
            FontId::proportional(13.0),
            p.accent_foreground,
        );
        if response.on_hover_text("New Terminal (Ctrl+Shift+`)").clicked() {
            execute(state, ui.ctx(), Command::New);
        }
        return;
    }
    if state.terminal_manager.len() > 1 && rect.width() >= 320.0 {
        let width = (rect.width() * 0.24).clamp(124.0, 190.0);
        let sidebar = rect.with_min_x(rect.right() - width);
        rect.max.x = sidebar.left();
        if let Some(command) = tabs(state, ui, sidebar, options.selected_terminal) {
            execute(state, ui.ctx(), command);
        }
    }
    let Some(active) = state.terminal_manager.active_id() else { return };
    let group = state
        .terminal_manager
        .panes(active)
        .filter(|group| rect.width() >= group.len() as f32 * 100.0)
        .map(<[_]>::to_vec);
    let panes = group.as_deref().unwrap_or(std::slice::from_ref(&active));
    let width = rect.width() / panes.len() as f32;
    // Resolve focus before painting any grid. A click on a later pane must
    // not leave two cursors active or let both PTYs process a single event.
    if ui.rect_contains_pointer(rect) && !crate::app::modal_input_active(state, ui.ctx()) {
        if let Some(pos) =
            ui.input(|i| i.pointer.interact_pos().filter(|_| i.pointer.primary_pressed()))
        {
            let slot = ((pos.x - rect.left()) / width) as usize;
            navigation::select(state, ui.ctx(), panes[slot.min(panes.len() - 1)]);
        }
    }
    if options.selected_terminal != state.terminal_manager.active_id() {
        state.terminal_selection = None;
        state.terminal_selecting = false;
        options.selected_terminal = state.terminal_manager.active_id();
    }
    let block_input = finding || state.terminal_find.is_some();
    for (index, id) in panes.iter().enumerate() {
        let left = rect.left() + index as f32 * width;
        let area = Rect::from_min_size(pos2(left, rect.top()), vec2(width, rect.height()));
        grid(state, ui, area, *id, block_input);
        if index != 0 {
            ui.painter().vline(
                left + 0.5,
                area.y_range(),
                Stroke::new(1.0_f32, state.palette.panel_border),
            );
        }
    }
}

fn tabs(
    state: &VsrAppState,
    ui: &mut Ui,
    rect: Rect,
    previous: Option<TerminalId>,
) -> Option<Command> {
    let p = &state.palette;
    ui.painter().vline(rect.left() + 0.5, rect.y_range(), Stroke::new(1.0_f32, p.panel_border));
    let mut tabs = ui.new_child(egui::UiBuilder::new().id_salt("terminal_tabs").max_rect(rect));
    tabs.set_clip_rect(rect.intersect(ui.clip_rect()));
    let mut command = None;
    let mut scroll = ScrollArea::vertical().auto_shrink([false, false]);
    let current = state.terminal_manager.active_id();
    if current != previous {
        if let Some(row) =
            state.terminal_manager.tabs().iter().position(|tab| current == Some(tab.id))
        {
            scroll = scroll
                .vertical_scroll_offset(((row as f32 + 0.5) * 22.0 - rect.height() / 2.0).max(0.0));
        }
    }
    scroll.show_rows(&mut tabs, 22.0, state.terminal_manager.len(), |ui, rows| {
        for tab in &state.terminal_manager.tabs()[rows] {
            let active = state.terminal_manager.active_id() == Some(tab.id);
            let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 22.0));
            let response =
                ui.interact(rect, ui.id().with(("terminal_tab", tab.id)), Sense::click());
            let hovered = ui.rect_contains_pointer(rect);
            let fg = if active { p.list_active_selection_fg } else { p.foreground };
            if active {
                ui.painter().rect_filled(rect, 0, p.list_active_selection_bg);
                ui.painter().vline(
                    rect.left() + 0.5,
                    rect.y_range(),
                    Stroke::new(1.0_f32, p.accent),
                );
            } else if hovered {
                ui.painter().rect_filled(rect, 0, p.list_hover_bg);
            }
            let center = rect.left_center() + vec2(16.0, 0.0);
            icons::codicon(ui.painter(), center, '\u{ea85}', 16.0, fg);
            let right = if hovered { rect.right() - 46.0 } else { rect.right() - 4.0 };
            ui.painter_at(rect.with_max_x(right)).text(
                center + vec2(13.0, 0.0),
                Align2::LEFT_CENTER,
                name(tab),
                FontId::proportional(13.0),
                fg,
            );
            if response.middle_clicked() {
                command = Some(Command::Kill(tab.id));
            } else if let Some(action) =
                tab_action(response, tab, state.terminal_manager.panes(tab.id).is_some())
            {
                command = Some(action);
            }
            if hovered {
                ui.push_id(tab.id, |ui| {
                    let kill = Rect::from_center_size(
                        rect.right_center() - vec2(13.0, 0.0),
                        vec2(20.0, 20.0),
                    );
                    if icon(ui, p, kill, '\u{ea81}', "Kill Terminal").clicked() {
                        command = Some(Command::Kill(tab.id));
                    }
                    if icon(ui, p, kill.translate(vec2(-22.0, 0.0)), '\u{eb56}', "Split Terminal")
                        .clicked()
                    {
                        command = Some(Command::Split(tab.id));
                    }
                });
            }
        }
    });
    command
}

fn grid(state: &mut VsrAppState, ui: &Ui, grid_rect: Rect, id: TerminalId, finding: bool) {
    let p = &state.palette;
    let active = state.terminal_manager.active_id() == Some(id);
    let resp = ui.interact(grid_rect, ui.id().with(id), Sense::click_and_drag());
    let term_font_size = state.settings.terminal_integrated_font_size.clamp(9.0, 28.0);
    let font_id = FontId::monospace(term_font_size);
    let cell_w = ui.fonts(|f| f.glyph_width(&font_id, 'M')).max(term_font_size * 0.56);
    let cell_h = (term_font_size * 1.32).round();
    // Sync PTY dimensions to grid pixel area
    let cols = ((grid_rect.width() - 16.0) / cell_w).floor().max(10.0) as u16;
    let rows = ((grid_rect.height() - 8.0) / cell_h).floor().max(3.0) as u16;
    if active {
        state.terminal_last_size = (rows, cols);
    }
    let Some(tab) = state.terminal_manager.get(id) else { return };
    if tab.session.size() != (rows, cols) {
        let _ = tab.session.resize(rows, cols);
    }

    let painter = ui.painter_at(grid_rect);
    painter.rect_filled(grid_rect, CornerRadius::ZERO, p.terminal_bg);

    let mut input_error = None;
    let mut copy_text_out: Option<String> = None;
    let mut link = None;

    {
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

        let origin = pos2(grid_rect.left() + 12.0, grid_rect.top() + 4.0);

        // Pointer drag selection inside terminal grid
        if active && resp.drag_started() {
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
        } else if active && resp.clicked() {
            state.terminal_selection = None;
        }

        let search = state
            .terminal_find
            .as_mut()
            .filter(|bar| active && bar.terminal == id)
            .map(|bar| &mut bar.search);
        let snap = if let Some(search) = search {
            let before = search.progress();
            let snap = tab.session.snapshot_with_find(Some(search));
            if before.is_none() || before != search.progress() {
                ui.ctx().request_repaint();
            }
            snap
        } else {
            tab.session.snapshot()
        };
        let default_fg = color32_to_rgb(p.terminal_fg);
        let default_bg = color32_to_rgb(p.terminal_bg);
        let sel_opt = state.terminal_selection.filter(|_| active);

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
                if cell.ch == ' '
                    && !cell.underline
                    && !cell.inverse
                    && cell.bg == vsr_terminal::TerminalColor::Default
                    && sel_opt.is_none()
                {
                    continue;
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

        let badge = Rect::from_min_size(
            pos2(grid_rect.right() - 104.0, grid_rect.top() + 6.0),
            vec2(96.0, 18.0),
        );
        if !finding && !state.remote.is_mounted() && state.container_shell.is_none() {
            if let Some(root) = tab.session.link_root() {
                link = links::interact(ui, &resp, &snap, root, origin, vec2(cell_w, cell_h), badge);
            }
        }

        // Scrollback indicator pill when scrolled up
        if snap.scrollback_offset > 0 && !finding {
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
        if snap.cursor_visible && snap.alive && snap.scrollback_offset == 0 && !finding {
            let (cr, cc) = snap.cursor;
            let cx = origin.x + (cc as f32) * cell_w;
            let cy = origin.y + (cr as f32) * cell_h;
            let crect = Rect::from_min_size(pos2(cx, cy), vec2(cell_w, cell_h));
            if active && state.terminal_focused {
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

        if let Some(bar) = state.terminal_find.as_ref().filter(|bar| active && bar.terminal == id) {
            bar.paint(&painter, &snap, origin, vec2(cell_w, cell_h), p);
        }

        // A stopped terminal can still provide a selection for copying.
        if active
            && !finding
            && state.terminal_focused
            && ui.input(|i| i.focused)
            && !ui.memory(|m| m.any_popup_open())
            && !crate::app::editing_text_field(ui.ctx())
            && !crate::app::modal_input_active(state, ui.ctx())
        {
            let (events, modifiers) = ui.input(|i| (i.events.clone(), i.modifiers));
            let mut shortcut = copy::Shortcut::begin(ui.ctx(), id);
            for ev in events {
                let action = shortcut.route(&ev, modifiers, state.terminal_selection.is_some());
                if let copy::Action::Copy { clear } = action {
                    if let Some(sel) = state.terminal_selection {
                        copy_text_out = Some(extract_terminal_selection(&snap, sel));
                        if clear {
                            state.terminal_selection = None;
                            state.terminal_selecting = false;
                            ui.ctx().request_repaint();
                        }
                    }
                    continue;
                }
                if !snap.alive || action == copy::Action::Ignore {
                    continue;
                }
                if let Event::Key { key: Key::V, pressed: true, modifiers, .. } = &ev {
                    if (modifiers.ctrl || modifiers.command) && modifiers.shift {
                        if let Some(clip) = crate::actions::read_from_clipboard() {
                            let payload = vsr_terminal::wrap_paste(&clip, snap.bracketed_paste());
                            if let Err(error) = tab.session.write_bytes(&payload) {
                                input_error = Some(error);
                            }
                        }
                        continue;
                    }
                }
                if let Event::Paste(text) = &ev {
                    let payload = vsr_terminal::wrap_paste(text, snap.bracketed_paste());
                    if let Err(error) = tab.session.write_bytes(&payload) {
                        input_error = Some(error);
                    }
                    continue;
                }
                if let Some(bytes) = action.bytes(&ev, snap.application_cursor()) {
                    if tab.session.scrollback() > 0 {
                        tab.session.set_scrollback(0);
                    }
                    if let Err(error) = tab.session.write_bytes(&bytes) {
                        input_error = Some(error);
                    }
                }
            }
            if snap.alive {
                shortcut.finish(ui.ctx());
            }
        }
    }
    if let Some(error) = input_error {
        state.toast(vsr_core::NotificationLevel::Error, error.to_string());
    }
    if let Some(text) = copy_text_out {
        crate::actions::copy_to_clipboard(ui.ctx(), &text);
    }
    if let Some(target) = link {
        target.open(state, ui.ctx(), id);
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
