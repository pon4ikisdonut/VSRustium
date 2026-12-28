use super::document::{format_sequence, parse_keys, record_key, Change, Document, Row, Source};
use crate::state::{Overlay, TabContent, VsrAppState};
use crate::theme::ThemePalette;
use crate::ui::icons;
use egui::{pos2, vec2, Color32, Context, Event, FontId, Id, Key, Rect, RichText, Sense, Ui};
use vsr_config::KeyChord;

#[derive(Clone, Default)]
struct Page {
    doc: Option<Document>,
    query: String,
    only_user: bool,
    error: Option<String>,
    edit: Option<Edit>,
    first: bool,
    scroll_top: bool,
}

#[derive(Clone)]
struct Edit {
    row: usize,
    text: String,
    recording: Option<Vec<KeyChord>>,
    focus_input: bool,
    conflict_confirmed: bool,
    confirm: Option<Change>,
}

impl Edit {
    fn new(row: usize, keys: &str) -> Self {
        Self {
            row,
            text: keys.into(),
            recording: None,
            focus_input: true,
            conflict_confirmed: false,
            confirm: None,
        }
    }
}

fn id(tab: u64) -> Id {
    Id::new(("keyboard-shortcuts", tab))
}

/// Consume physical chords before global dispatch. Never execute a shortcut
/// while recording it. The user still has to approve the edit with Apply.
pub(crate) fn capture(state: &VsrAppState, ctx: &Context) -> bool {
    let Some(tab) =
        state.active_tab_ref().filter(|tab| matches!(tab.content, TabContent::Shortcuts))
    else {
        return false;
    };
    if !matches!(state.overlay, Overlay::None)
        || state.terminal_focused
        || state.debug_console_focused
    {
        return false;
    }
    let key = id(tab.id);
    let Some(mut page) = ctx.data_mut(|d| d.remove_temp::<Page>(key)) else { return false };
    let mut consumed = false;
    if let Some(edit) = page.edit.as_mut().filter(|e| e.recording.is_some()) {
        consumed = true;
        let mut keys = edit.recording.take().unwrap_or_default();
        let mut done = false;
        let mut cancel = false;
        ctx.input_mut(|i| {
            let clipboard_modifiers = if crate::app::shifted_clipboard(i.modifiers) {
                i.modifiers
            } else {
                egui::Modifiers::CTRL
            };
            i.events.retain(|e| {
                let k = match e {
                    Event::Key { key, pressed: true, repeat: false, modifiers, .. } => {
                        Some(record_key(*key, *modifiers))
                    }
                    Event::Paste(_) => Some(record_key(Key::V, clipboard_modifiers)),
                    Event::Copy => Some(record_key(Key::C, clipboard_modifiers)),
                    Event::Cut => Some(record_key(Key::X, clipboard_modifiers)),
                    Event::Key { .. } | Event::Text(_) | Event::Ime(_) => None,
                    _ => return true,
                };
                if !done {
                    if let Some(chord) = k {
                        if chord.modifiers == vsr_config::Modifiers::none() && chord.key == "esc" {
                            cancel = true;
                            done = true;
                        } else if chord.modifiers == vsr_config::Modifiers::none()
                            && chord.key == "enter"
                            && !keys.is_empty()
                        {
                            done = true;
                        } else {
                            keys.push(chord);
                            done = keys.len() == 2;
                        }
                    }
                }
                false
            })
        });
        if !done {
            edit.recording = Some(keys);
        } else if !cancel {
            edit.text = format_sequence(&keys);
            edit.conflict_confirmed = false;
            edit.focus_input = true;
        }
    }
    ctx.data_mut(|d| d.insert_temp(key, page));
    consumed
}

impl Page {
    fn load(&mut self, state: &mut VsrAppState) {
        self.edit = None;
        self.error = None;
        self.scroll_top = true;
        match Document::load(state.paths.keybindings_path()) {
            Ok(doc) => {
                state.keybindings = doc.matcher.clone();
                self.doc = Some(doc);
            }
            Err(e) => {
                self.doc = None;
                self.error = Some(format!("Cannot read keybindings.json. {e}"));
            }
        }
    }
}

pub(crate) fn show(state: &mut VsrAppState, ui: &mut Ui, tab: u64, active: bool) {
    let key = id(tab);
    let mut page = ui.data_mut(|d| d.remove_temp::<Page>(key)).unwrap_or_else(|| {
        let mut page = Page { first: true, ..Page::default() };
        page.load(state);
        page
    });
    if page
        .doc
        .as_ref()
        .is_some_and(|d| d.matcher != state.keybindings || d.path != state.paths.keybindings_path())
    {
        if page.edit.is_none() {
            page.load(state);
        } else {
            page.error = Some("Shortcuts changed. Reload to see the new bindings.".into());
        }
    }
    if state.active_tab != Some(tab) {
        if let Some(edit) = page.edit.as_mut() {
            edit.recording = None;
        }
    }
    let margin = if ui.available_width() > 540. { 20 } else { 8 };
    egui::Frame::NONE.inner_margin(margin).show(ui, |ui| page.render(state, ui, active));
    ui.data_mut(|d| d.insert_temp(key, page));
}

impl Page {
    fn render(&mut self, state: &mut VsrAppState, ui: &mut Ui, active: bool) {
        let p = state.palette.clone();
        let mut reload = false;
        let mut json = false;
        let title = |ui: &mut Ui| {
            ui.add(
                egui::Label::new(RichText::new("Keyboard Shortcuts").size(19.).color(p.foreground))
                    .truncate(),
            );
        };
        let mut actions = |ui: &mut Ui| {
            json = ui.button("Open JSON").on_hover_text("Edit keybindings.json").clicked();
            reload = ui
                .button("Reload")
                .on_hover_text("Reload shortcut definitions from disk")
                .clicked();
        };
        if ui.available_width() >= 360. {
            ui.horizontal(|ui| {
                title(ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), &mut actions);
            });
        } else {
            title(ui);
            ui.horizontal_wrapped(&mut actions);
        }
        if json {
            self.edit = None;
            super::open(state);
            return;
        }
        if reload {
            self.load(state);
        }
        ui.add_space(10.);
        let search = ui.add_sized(
            [ui.available_width(), 28.],
            egui::TextEdit::singleline(&mut self.query)
                .hint_text(if ui.available_width() < 350. {
                    "Search shortcuts"
                } else {
                    "Search commands, keyboard shortcuts or conditions"
                })
                .margin(vec2(8., 5.)),
        );
        if self.first && active && matches!(state.overlay, Overlay::None) {
            search.request_focus();
            self.first = false;
        }
        if search.changed() {
            self.scroll_top = true;
            self.edit = None;
            if self.doc.is_some() {
                self.error = None;
            }
        }
        if let Some(message) = &self.error {
            ui.colored_label(p.error_fg, message);
        }
        let Some(doc) = &mut self.doc else { return };
        let terms: Vec<String> =
            self.query.to_lowercase().split_whitespace().map(str::to_owned).collect();
        let mut matches: Vec<usize> = Vec::new();
        ui.horizontal_wrapped(|ui| {
            if ui.checkbox(&mut self.only_user, "Modified only").changed() {
                self.scroll_top = true;
                self.edit = None;
            }
            matches = doc
                .rows
                .iter()
                .enumerate()
                .filter_map(|(i, r)| {
                    ((!self.only_user || r.customized)
                        && terms.iter().all(|t| r.searchable.contains(t)))
                    .then_some(i)
                })
                .collect();
            ui.label(
                RichText::new(format!(
                    "{} {}",
                    matches.len(),
                    if matches.len() == 1 { "result" } else { "results" }
                ))
                .color(p.muted_fg),
            );
        });
        if active
            && matches!(state.overlay, Overlay::None)
            && !state.terminal_focused
            && !state.debug_console_focused
        {
            if self.edit.is_some() && ui.input(|i| i.key_pressed(Key::Escape)) {
                self.edit = None;
                self.error = None;
                search.request_focus();
            }
            if search.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                if let Some(&index) = matches.first() {
                    self.error = None;
                    self.edit = Some(Edit::new(index, &doc.rows[index].keys));
                }
            }
        }
        if let Some(edit) = &mut self.edit {
            let row = edit.row;
            match edit.render(doc, ui, &p) {
                Decision::Cancel => {
                    self.edit = None;
                    self.error = None;
                }
                Decision::Apply(change) => {
                    match doc.apply(state, row, change) {
                        Ok(()) => {
                            self.edit = None;
                            self.error = None;
                            state.toast(
                                vsr_core::NotificationLevel::Info,
                                "Keyboard shortcuts updated",
                            );
                        }
                        Err(e) => self.error = Some(e.to_string()),
                    }
                    ui.ctx().request_repaint();
                    return;
                }
                Decision::Wait => {}
            }
        }
        if ui.available_height() < 47. {
            return;
        }
        if matches.is_empty() {
            ui.add_space(16.);
            ui.label(RichText::new("No matching keyboard shortcuts.").color(p.muted_fg));
            return;
        }
        let selected = self.edit.as_ref().map(|e| e.row);
        let width = (ui.available_width() - 14.).max(1.);
        let compact = width < 530.;
        let row_height = if compact { 48. } else { 32. };
        let (rect, _) = ui.allocate_exact_size(vec2(width, 28.), Sense::hover());
        paint_row(ui, &p, rect, None, false);
        let mut table =
            egui::ScrollArea::vertical().id_salt("shortcuts-list").auto_shrink([false, false]);
        if std::mem::take(&mut self.scroll_top) {
            table = table.vertical_scroll_offset(0.);
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.;
            table.show_rows(ui, row_height, matches.len(), |ui, visible| {
                for n in visible {
                    let index = matches[n];
                    let row = &doc.rows[index];
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(width, row_height), Sense::click());
                    let focused = selected == Some(index);
                    if focused || response.hovered() || response.has_focus() {
                        ui.painter().rect_filled(
                            rect,
                            3,
                            if focused { p.list_active_selection_bg } else { p.list_hover_bg },
                        );
                    } else if n % 2 == 1 {
                        ui.painter().rect_filled(rect, 0, p.foreground.gamma_multiply(0.036));
                    }
                    paint_row(ui, &p, rect, Some(row), focused);
                    if response.clicked() {
                        self.error = None;
                        self.edit = Some(Edit::new(index, &row.keys));
                    }
                    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(
                        format!(
                            "{}\n{}\n{}\n{}\n{}",
                            row.label,
                            if row.keys.is_empty() { "Unassigned" } else { &row.keys },
                            row.command,
                            row.when.as_deref().unwrap_or("Always"),
                            row.source.name()
                        ),
                    );
                }
            });
        });
    }
}

enum Decision {
    Wait,
    Apply(Change),
    Cancel,
}

impl Edit {
    fn render(&mut self, doc: &Document, ui: &mut Ui, p: &ThemePalette) -> Decision {
        let Some(row) = doc.rows.get(self.row) else { return Decision::Cancel };
        let height = (ui.available_height() - 8.).max(48.);
        egui::ScrollArea::vertical()
            .max_height(height)
            .id_salt(("edit-binding", self.row))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                egui::Frame::NONE
                    .fill(p.side_bar_bg)
                    .stroke(egui::Stroke::new(1.0_f32, p.border))
                    .inner_margin(8)
                    .show(ui, |ui| self.fields(doc, row, ui, p))
                    .inner
            })
            .inner
    }

    fn fields(&mut self, doc: &Document, row: &Row, ui: &mut Ui, p: &ThemePalette) -> Decision {
        ui.set_min_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(&row.label).strong()).truncate())
            .on_hover_text(format!("{}\n{}", row.command, row.when.as_deref().unwrap_or("Always")));
        if ui.available_width() >= 300. {
            ui.add(
                egui::Label::new(RichText::new(row.command.as_str()).small().color(p.muted_fg))
                    .truncate(),
            );
        }
        if let Some(keys) = &self.recording {
            let caption = if keys.is_empty() {
                String::from("Press a key combination. Esc cancels.")
            } else {
                format!("{}   Press Enter or a second chord. Esc cancels.", format_sequence(keys))
            };
            ui.colored_label(p.foreground, caption);
            if ui.button("Stop recording").clicked() {
                self.recording = None;
            }
            return Decision::Wait;
        }
        if let Some(change) = self.confirm.clone() {
            let msg = if change == Change::Remove {
                format!("Remove {} from this command?", row.keys)
            } else {
                "Remove all user bindings and restore the defaults for this command?".to_owned()
            };
            ui.label(msg);
            return ui
                .horizontal_wrapped(|ui| {
                    if ui.button("Confirm").clicked() {
                        return Decision::Apply(change);
                    }
                    if ui.button("Back").clicked() {
                        self.confirm = None;
                    }
                    Decision::Wait
                })
                .inner;
        }
        let mut submit = false;
        ui.horizontal_wrapped(|ui| {
            let width = (ui.available_width() - 65.).max(48.);
            let input = ui.add_sized(
                [width, 24.],
                egui::TextEdit::singleline(&mut self.text)
                    .margin(vec2(5., 4.))
                    .hint_text("Ctrl+K Ctrl+S"),
            );
            if std::mem::take(&mut self.focus_input) {
                use egui::text::{CCursor, CCursorRange};
                input.request_focus();
                let mut field = egui::TextEdit::load_state(ui.ctx(), input.id).unwrap_or_default();
                field.cursor.set_char_range(Some(CCursorRange::two(
                    CCursor::new(0),
                    CCursor::new(self.text.chars().count()),
                )));
                field.store(ui.ctx(), input.id);
            } else {
                submit = input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            }
            if input.changed() {
                self.conflict_confirmed = false;
            }
            if ui.button("Record").on_hover_text("Press a shortcut to record it").clicked() {
                ui.memory_mut(|m| m.stop_text_input());
                self.conflict_confirmed = false;
                self.recording = Some(Vec::new());
            }
        });
        let valid = self.recording.is_none() && self.assignment_ready(doc, row, ui, p);
        ui.horizontal_wrapped(|ui| {
            let apply =
                egui::Button::new(RichText::new("Apply").color(p.accent_foreground)).fill(p.accent);
            if ui.add_enabled(valid, apply).clicked() || (valid && submit) {
                return Decision::Apply(Change::Assign(self.text.clone()));
            }
            if ui.button("Cancel").clicked() {
                return Decision::Cancel;
            }
            if row.source != Source::Unassigned && ui.button("Remove").clicked() {
                self.confirm = Some(Change::Remove);
            }
            if row.customized
                && ui
                    .button("Reset")
                    .on_hover_text("Reset all shortcuts for this command")
                    .clicked()
            {
                self.confirm = Some(Change::Reset);
            }
            Decision::Wait
        })
        .inner
    }

    fn assignment_ready(
        &mut self,
        doc: &Document,
        row: &Row,
        ui: &mut Ui,
        p: &ThemePalette,
    ) -> bool {
        let keys = match parse_keys(&self.text) {
            Ok(keys) if keys != row.sequence => keys,
            Err(e) if !self.text.trim().is_empty() => {
                ui.colored_label(p.error_fg, e.to_string());
                return false;
            }
            _ => return false,
        };
        let others = doc.conflicts(self.row, &keys);
        let first = &keys[0];
        let mods = first.modifiers;
        let typing = !(mods.ctrl || mods.alt || mods.meta)
            && (first.key.chars().count() == 1
                || matches!(first.key.as_str(), "space" | "enter" | "tab" | "backspace"));
        if typing {
            ui.colored_label(p.warning_fg, "This shortcut can intercept normal typing.");
        }
        if let Some(other) = others.first() {
            let more = if others.len() > 1 {
                format!(" and {} more", others.len() - 1)
            } else {
                String::new()
            };
            let label = format!("Overlaps {} ({}){}", other.label, other.keys, more);
            let details = others
                .iter()
                .take(12)
                .map(|r| {
                    format!("{} • {} • {}", r.label, r.keys, r.when.as_deref().unwrap_or("Always"))
                })
                .collect::<Vec<_>>()
                .join("\n");
            ui.colored_label(p.warning_fg, label).on_hover_text(details);
        }
        if others.is_empty() && !typing {
            return true;
        }
        ui.checkbox(&mut self.conflict_confirmed, "Assign anyway");
        self.conflict_confirmed
    }
}

fn paint_row(ui: &Ui, p: &ThemePalette, rect: Rect, row: Option<&Row>, focused: bool) {
    let painter = ui.painter_at(rect);
    let width = rect.width();
    let compact = width < 530.;
    let fg = if focused { p.list_active_selection_fg } else { p.foreground };
    let secondary = if focused { fg } else { p.muted_fg };
    let pad = if compact { 6. } else { 10. };
    let source = rect.right() - 85.;
    let key = if compact { rect.left() + pad } else { rect.left() + width * 0.38 };
    let when = if compact { source } else { (key + width * 0.275).min(source - 65.) };
    let x = rect.left() + pad;
    let center = rect.center().y;
    let label = |left: f32, right: f32, y: f32, s: &str, color: Color32, size: f32| {
        if right <= left {
            return;
        }
        let mut job = egui::text::LayoutJob::simple_singleline(
            s.to_owned(),
            FontId::proportional(size),
            color,
        );
        job.wrap.max_width = right - left;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = painter.layout_job(job);
        let pos = pos2(left, y - galley.size().y * 0.5);
        painter.galley(pos, galley, color);
    };
    let Some(row) = row else {
        painter.hline(rect.x_range(), rect.bottom() - 1., egui::Stroke::new(1.0_f32, p.border));
        if compact {
            label(x, rect.right() - 4., center, "Command and keybinding", fg, 12.);
        } else {
            label(x, key - 4., center, "Command", fg, 12.);
            label(key, when - 4., center, "Keybinding", fg, 12.);
            label(when, source - 4., center, "When", fg, 12.);
            label(source, rect.right() - 4., center, "Source", fg, 12.);
        }
        return;
    };
    let top = if compact { rect.top() + 12. } else { center };
    let bottom = if compact { rect.bottom() - 13. } else { center };
    let edit = focused || ui.rect_contains_pointer(rect);
    let start = if compact { x } else { x + 20. };
    if edit && !compact {
        icons::codicon(&painter, pos2(x + 6., top), '\u{ea73}', 13., fg);
    }
    label(start, if compact { rect.right() - 6. } else { key - 9. }, top, &row.label, fg, 13.);
    if !compact {
        label(when, source - 8., center, row.when.as_deref().unwrap_or("—"), secondary, 12.);
    }
    if width >= 230. {
        label(source, rect.right() - 2., bottom, row.source.name(), secondary, 12.);
    }
    let right = if width >= 230. { when - 8. } else { rect.right() - 2. };
    if row.keys.is_empty() {
        label(key, right, bottom, "—", secondary, 12.);
    } else {
        let area = Rect::from_min_max(pos2(key, bottom - 10.), pos2(right, bottom + 10.));
        if paint_caps(&painter, area, &row.keys, false, fg).is_none() {
            label(key, right, bottom, &row.keys, fg, 12.);
        }
    }
}

/// Draw a compact chord sequence only if the complete group fits. In narrow
/// panes a single textual label uses less room than several individual caps.
pub(crate) fn paint_caps(
    painter: &egui::Painter,
    rect: Rect,
    text: &str,
    right_align: bool,
    fg: Color32,
) -> Option<f32> {
    if text.is_empty() || text.len() > 64 || rect.width() < 16. {
        return None;
    }
    let mut caps = Vec::new();
    let mut width = 0.;
    for (index, chord) in text.split_whitespace().enumerate() {
        if index > 0 {
            width += 10.;
        }
        let mut remaining = chord;
        let mut first = true;
        loop {
            let split = remaining.split_once('+').filter(|(a, _)| !a.is_empty());
            let word = split.map_or(remaining, |(name, _)| name);
            if word.is_empty() {
                return None;
            }
            if !first {
                width += 9.;
            }
            let label = painter.layout_no_wrap(word.to_owned(), FontId::proportional(11.), fg);
            let size = (label.size().x + 8.).max(17.);
            caps.push((width, size, label, !first));
            width += size;
            let Some((_, suffix)) = split else { break };
            remaining = suffix;
            first = false;
        }
    }
    if width > rect.width() || caps.is_empty() {
        return None;
    }
    let left = if right_align { rect.right() - width } else { rect.left() };
    let center = rect.center().y;
    for (x, w, galley, plus) in caps {
        if plus {
            painter.text(
                pos2(left + x - 4.5, center),
                egui::Align2::CENTER_CENTER,
                "+",
                FontId::proportional(11.),
                fg,
            );
        }
        let cap = Rect::from_min_size(pos2(left + x, center - 9.), vec2(w, 18.));
        painter.rect(
            cap,
            3,
            fg.gamma_multiply(0.06),
            egui::Stroke::new(1_f32, fg.gamma_multiply(0.3)),
            egui::StrokeKind::Inside,
        );
        painter.galley(cap.center() - galley.size() * 0.5, galley, fg);
    }
    Some(width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_intercepts_quit_accepts_a_second_chord_and_allows_escape() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        state.open_shortcuts_tab();
        let tab = id(state.active_tab.unwrap());
        let ctx = Context::default();
        let start = || {
            let mut edit = Edit::new(0, "Ctrl+P");
            edit.recording = Some(Vec::new());
            ctx.data_mut(|d| d.insert_temp(tab, Page { edit: Some(edit), ..Default::default() }));
        };
        let press = |key, ctrl| {
            let modifiers = egui::Modifiers { ctrl, command: ctrl, ..Default::default() };
            let event =
                Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
            let input = egui::RawInput { events: vec![event], modifiers, ..Default::default() };
            let _ = ctx.run(input, |cx| {
                assert!(capture(&state, cx));
                assert!(cx.input(|i| i.events.is_empty()));
            });
            ctx.data_mut(|d| d.get_temp::<Page>(tab)).unwrap().edit.unwrap()
        };
        start();
        let edit = press(Key::Q, true);
        assert_eq!(edit.recording.as_ref().unwrap().len(), 1);
        let edit = press(Key::Enter, false);
        assert!(edit.recording.is_none());
        assert_eq!(edit.text, "Ctrl+Q");
        assert!(!state.should_quit);
        assert!(!capture(&state, &ctx));
        start();
        press(Key::K, true);
        assert_eq!(press(Key::S, true).text, "Ctrl+K Ctrl+S");
        start();
        press(Key::Q, true);
        let cancelled = press(Key::Escape, false);
        assert_eq!(cancelled.text, "Ctrl+P");
        assert!(cancelled.recording.is_none());
        assert!(!state.paths.keybindings_path().exists());
        Ok(())
    }
}
