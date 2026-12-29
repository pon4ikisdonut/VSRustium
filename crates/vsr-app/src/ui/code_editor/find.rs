//! Editor find widget. Navigation and single replacements share the cached highlights.

use std::ops::Range;
use std::sync::Arc;

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, FontId, Id, Key, Modifiers, Rect, Sense, Stroke,
    StrokeKind, Ui,
};
use vsr_core::NotificationLevel;
use vsr_editor::{Cursor, EditorDocument, FindEngine, FindIndex, FindMatch};

use crate::state::{FindBarState, TabContent, VsrAppState};
use crate::theme::ThemePalette;
use crate::ui::icons::codicon;

mod scope;
pub(crate) use scope::{open, Selection};

type Results = Arc<Result<FindIndex, String>>;

/// Seek to the first visible hit and measure each tab or character at most
/// once. Recounting from column zero per hit is quadratic on minified text.
pub(super) fn highlights<'a>(
    matches: &'a FindIndex,
    text: &'a str,
    row: Range<usize>,
    first_cell: usize,
    tab: usize,
) -> impl Iterator<Item = (usize, Range<usize>)> + 'a {
    let mut chars = text.chars().peekable();
    let mut position = row.start;
    let mut cells = 0;
    if !matches.is_empty() {
        while cells < first_cell {
            let Some(&ch) = chars.peek() else { break };
            let next = cells + super::rows::cell_width(ch, cells, tab);
            if next > first_cell {
                break;
            }
            chars.next();
            position += 1;
            cells = next;
        }
    }
    let first = position;
    let mut advance = move |end| {
        while position < end {
            let Some(ch) = chars.next() else { break };
            cells += super::rows::cell_width(ch, cells, tab);
            position += 1;
        }
        cells
    };
    matches
        .iter_from_char(first)
        .take_while(move |(_, span)| span.start < row.end)
        .filter(move |(_, span)| span.end > first)
        .map(move |(i, span)| (i, advance(span.start)..advance(span.end.min(row.end))))
}

#[cfg(test)]
mod select_tests;

fn scan_key(doc: &EditorDocument, options: &vsr_editor::FindOptions) -> Id {
    Id::new((
        doc.id,
        doc.version,
        &options.query,
        options.case_sensitive,
        options.whole_word,
        options.use_regex,
    ))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Previous,
    Next,
    SelectAll,
    Replace,
    ReplaceAll,
}

fn pending_slot() -> Id {
    Id::new("editor-find-select-all")
}

// Keep a single intent across consecutive paints, never the text or matches.
// Check events before the fields consume them, including edits that happen to
// leave the query unchanged.
fn resume_selection(ui: &Ui) -> Option<Id> {
    let (pass, request) = ui.data_mut(|d| d.remove_temp::<Option<(u64, Id)>>(pending_slot()))??;
    if ui.ctx().cumulative_pass_nr().saturating_sub(pass) > 1
        || ui.input(|i| {
            !i.focused
                || i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key { pressed: true, .. }
                            | egui::Event::PointerButton { pressed: true, .. }
                            | egui::Event::Text(_)
                            | egui::Event::Paste(_)
                            | egui::Event::Cut
                            | egui::Event::Ime(_)
                            | egui::Event::WindowFocused(false)
                    )
                })
        })
    {
        return None;
    }
    Some(request)
}

pub(super) fn show_find_bar(
    state: &mut VsrAppState,
    ui: &Ui,
    tab_idx: usize,
    pane: Id,
    bounds: Rect,
    primary: bool,
) -> Option<Results> {
    let font_size = state.tab_options(tab_idx).editor_font_size;
    let accepts_input = state.terminal_find.is_none()
        && !crate::app::modal_input_active(state, ui.ctx())
        && !ui.memory(|m| m.any_popup_open());
    let TabContent::Editor(doc) = &mut state.tabs.get_mut(tab_idx)?.content else {
        return None;
    };
    let bar = &mut state.find_bar;
    let mut action = None;
    let mut pending = None;
    let focus = accepts_input && bar.request_focus;
    if primary {
        bar.selection.sync(doc);
        pending = resume_selection(ui).filter(|_| accepts_input && !focus);
        let label = bar.selection.label(doc);
        action = widget(ui, bounds, bar, &state.palette, accepts_input, pending.is_some(), &label);
        if !bar.open {
            state.editor_focused = true;
            state.debug_console_focused = false;
            return None;
        }
    }
    if bar.selection.active && !primary {
        return None;
    }
    if bar.selection.blocked() {
        bar.total_matches = 0;
        bar.current_match = 0;
        bar.error = None;
        return None;
    }

    let options = bar.options();
    let range = bar.selection.range();
    let mut key = scan_key(doc, &options);
    let mut search = pane.with("search");
    if let Some(selected) = &range {
        key = key.with(selected);
        search = pane.with("search-selection");
    }
    let results = if options.query.is_empty() {
        None
    } else {
        super::cached_scan(ui, &state.runtime, search, key, &doc.buffer, move |buffer| {
            match range {
                Some(scope) => FindEngine::index_in_selection(buffer, &options, scope),
                None => FindEngine::index(buffer, &options),
            }
            .map_err(|e| e.to_string())
        })
    };
    if !primary {
        return results;
    }

    // Only the primary pane owns the counter, current selection and error message.
    let slot = pane.with("find-selection");
    let empty = FindIndex::default();
    let matches = results.as_deref().and_then(|r| r.as_ref().ok()).unwrap_or(&empty);
    let error = results.as_deref().and_then(|r| r.as_ref().err());
    if bar.total_matches != matches.len() || bar.error.as_ref() != error {
        bar.total_matches = matches.len();
        bar.error = error.cloned();
        ui.ctx().request_repaint();
    }
    let request = Id::new((pane, key, bar.show_replace, ui.memory(|m| m.focused())));
    let select_all =
        action == Some(Action::SelectAll) || (action.is_none() && pending == Some(request));
    if matches.is_empty() {
        bar.current_match = 0;
        ui.data_mut(|d| d.remove::<Id>(slot));
        if select_all && results.is_none() && !bar.query.is_empty() {
            // cached_scan will request the next paint when its worker returns.
            let pass = ui.ctx().cumulative_pass_nr();
            ui.data_mut(|d| d.insert_temp(pending_slot(), Some((pass, request))));
            if pending.is_none() {
                ui.ctx().request_repaint();
            }
        } else if pending.is_some() {
            // Replace "Searching…" even when the counter stays at zero.
            ui.ctx().request_repaint();
        }
        return results;
    }

    let fresh = focus
        || bar.current_match >= matches.len()
        || ui.data(|d| d.get_temp::<Id>(slot)) != Some(key);
    if fresh {
        ui.data_mut(|d| d.insert_temp(slot, key));
        let from = if bar.selection.active {
            bar.selection.restart.take().unwrap_or_else(|| doc.primary_cursor().start())
        } else {
            doc.primary_cursor().start()
        };
        bar.current_match = first_at(matches, from);
    }
    if select_all {
        // Validate the entire set before even navigating to its first match.
        // In particular a rejected query must preserve the previous selection.
        match doc.select_index_matches(matches) {
            Ok(true) => {
                bar.open = false;
                bar.request_focus = false;
                ui.memory_mut(|m| m.stop_text_input());
                state.editor_focused = true;
                state.terminal_focused = false;
                state.debug_console_focused = false;
                state.reveal_target = Some((doc.id, doc.version, doc.cursor_position()));
                state.cursor_blink_epoch = std::time::Instant::now();
                state.invalidate_snippet_session();
                ui.ctx().request_repaint();
                return None;
            }
            Err(error) => state.toast(NotificationLevel::Warning, error.to_string()),
            Ok(false) => {}
        }
        return results;
    }
    if matches!(action, Some(Action::Replace | Action::ReplaceAll)) {
        let options = bar.options();
        let result = if let Some(scope) = bar.selection.range() {
            let current = if action == Some(Action::Replace) {
                Some(matches.get(&doc.buffer, bar.current_match)?)
            } else {
                None
            };
            let old_len = doc.buffer.len_chars();
            doc.replace_in_selection(&options, scope, current.as_ref(), &bar.replace_text).map(
                |count| {
                    if count > 0 {
                        let empty =
                            current.as_ref().is_some_and(|hit| hit.char_start == hit.char_end);
                        bar.selection.replaced(doc, old_len, empty);
                        ui.data_mut(|d| d.remove::<Id>(slot));
                    }
                    current.is_none().then_some(count)
                },
            )
        } else if action == Some(Action::ReplaceAll) {
            doc.replace_all(&options, &bar.replace_text).map(Some)
        } else {
            let current = matches.get(&doc.buffer, bar.current_match)?;
            doc.replace_one(&options, &current, &bar.replace_text).map(|_| None)
        };
        match result {
            Ok(Some(n)) => {
                state.toast(NotificationLevel::Info, format!("Replaced {n} occurrence(s)"))
            }
            Ok(None) => {}
            Err(err) => state.toast(NotificationLevel::Error, err.to_string()),
        }
        // The indices just used belong to the previous buffer version.
        ui.ctx().request_repaint();
        return None;
    }
    if fresh || action.is_some() {
        bar.current_match = navigate(bar.current_match, matches.len(), action);
        let current = matches.get(&doc.buffer, bar.current_match)?;
        select(doc, &current, bounds.height(), font_size);
        bar.selection.automatic = Some(doc.primary_cursor());
        super::rows::request_unfold(ui, pane, doc);
        ui.ctx().request_repaint();
    }
    results
}

fn first_at(matches: &FindIndex, caret: usize) -> usize {
    matches.at_or_after(caret).map_or(0, |(index, _)| index)
}

fn navigate(current: usize, total: usize, action: Option<Action>) -> usize {
    match action {
        Some(Action::Next) => (current + 1) % total,
        Some(Action::Previous) => (current + total - 1) % total,
        _ => current,
    }
}

fn select(doc: &mut EditorDocument, hit: &FindMatch, height: f32, font_size: f32) {
    doc.cursors = vec![Cursor { anchor: hit.char_start, head: hit.char_end, preferred_col: None }];
    let line = hit.range.start.line;
    let row = (font_size.clamp(9., 36.) * 1.35).round();
    let visible = (height / row) as usize;
    let top = doc.scroll.first_visible_line;
    if line < top + 3 || line >= top + visible {
        doc.scroll.first_visible_line = line.saturating_sub(visible / 2);
        doc.scroll.offset_y = doc.scroll.first_visible_line as f32 * row;
    }
}

fn keyboard(ui: &Ui, bar: &mut FindBarState, replace: bool) -> Option<Action> {
    ui.input_mut(|input| {
        if crate::ui::consume_alt_letter(input, Key::C) {
            bar.case_sensitive ^= true;
        }
        if crate::ui::consume_alt_letter(input, Key::W) {
            bar.whole_word ^= true;
        }
        if crate::ui::consume_alt_letter(input, Key::R) {
            bar.use_regex ^= true;
        }
        if input.consume_key(Modifiers::SHIFT, Key::Enter) {
            Some(Action::Previous)
        } else if input.consume_key(Modifiers::ALT, Key::Enter) {
            Some(Action::SelectAll)
        } else if replace && input.consume_key(Modifiers::COMMAND, Key::Enter) {
            Some(Action::ReplaceAll)
        } else if input.consume_key(Modifiers::NONE, Key::Enter) {
            Some(if replace { Action::Replace } else { Action::Next })
        } else {
            None
        }
    })
}

fn widget(
    ui: &Ui,
    bounds: Rect,
    bar: &mut FindBarState,
    p: &ThemePalette,
    accepts_input: bool,
    waiting: bool,
    selection_label: &str,
) -> Option<Action> {
    let id = ui.id().with("editor_find_bar");
    let query = id.with("query");
    let replace = id.with("replace");
    let width = (bounds.width() - 8.).clamp(1., 420.);
    let narrow = width < 236.;
    let right = (bounds.right() - 28.).max(bounds.left() + width + 4.);
    let origin = pos2(right - width, bounds.top());
    let mut action = None;
    egui::Area::new(id)
        .fixed_pos(origin)
        .order(egui::Order::Foreground)
        .fade_in(false)
        .constrain(false)
        .show(ui.ctx(), |ui| {
            if !accepts_input {
                ui.disable();
            } else if bar.request_focus && !ui.is_sizing_pass() {
                let target =
                    if bar.show_replace && !bar.query.is_empty() { replace } else { query };
                let value = if target == query { &bar.query } else { &bar.replace_text };
                focus_field(ui, target, value);
                bar.request_focus = false;
            }
            if let Some(focused) = ui.memory(|m| m.focused()).filter(|_| accepts_input) {
                if focused == query || focused == replace {
                    action = keyboard(ui, bar, focused == replace);
                }
            }

            let expanded = bar.show_replace;
            let height = 34. + if expanded { 28. } else { 0. } + if narrow { 24. } else { 0. };
            let rect = Rect::from_min_size(origin, vec2(width, height + 24.));
            ui.set_clip_rect(bounds);
            ui.set_min_size(rect.size());
            let corners = CornerRadius { sw: 4, se: 4, ..Default::default() };
            let shadow = egui::epaint::Shadow {
                offset: [0, 3],
                blur: 10,
                spread: 0,
                color: Color32::from_black_alpha(95),
            }
            .as_shape(rect, corners);
            ui.painter().add(shadow);
            ui.painter().rect(
                rect,
                corners,
                p.side_bar_bg,
                Stroke::new(1.0_f32, p.border),
                StrokeKind::Inside,
            );

            let button = |ui: &mut Ui,
                          x: f32,
                          y: f32,
                          glyph: char,
                          tip: &str,
                          active: bool,
                          enabled: bool| {
                let center = origin + vec2(x, y);
                let r = Rect::from_center_size(center, vec2(20., 20.));
                let response = ui.interact(
                    r,
                    id.with(glyph),
                    if enabled { Sense::click() } else { Sense::hover() },
                );
                if active {
                    ui.painter().rect(
                        r,
                        3.,
                        p.list_active_selection_bg,
                        Stroke::new(1.0_f32, p.focus_border),
                        StrokeKind::Inside,
                    );
                } else if response.hovered() && enabled {
                    ui.painter().rect_filled(r, 3., p.list_hover_bg);
                }
                codicon(
                    ui.painter(),
                    center,
                    glyph,
                    16.,
                    if enabled { p.foreground } else { p.foreground.gamma_multiply(0.45) },
                );
                response.on_hover_text(tip).clicked() && enabled
            };
            if button(
                ui,
                11.,
                height / 2.,
                if expanded { '\u{eab4}' } else { '\u{eab6}' },
                "Toggle Replace",
                false,
                true,
            ) {
                bar.show_replace = !expanded;
                ui.memory_mut(|m| m.request_focus(query));
            }

            let controls_y = if narrow { 42. } else { 17. };
            let count_width = if width >= 320. { 78. } else { 0. };
            let end = if narrow { width - 6. } else { width - 76. - count_width };
            let field = Rect::from_min_max(origin + vec2(22., 4.), origin + vec2(end, 30.));
            let opts = if narrow { 32. } else { end - 56. };
            let response =
                input(ui, p, field, query, &mut bar.query, "Find", if narrow { 0. } else { 68. });
            if let Some(error) = &bar.error {
                ui.painter().rect_stroke(
                    field,
                    3.,
                    Stroke::new(1.0_f32, p.error_fg),
                    StrokeKind::Inside,
                );
                response.on_hover_text(error);
            } else {
                response.on_hover_text("Select All Matches (Alt+Enter)");
            }
            // egui follows widget creation order for Tab and Shift+Tab. Keep
            // these fields adjacent without trapping focus in the Find bar.
            let replacement = expanded.then(|| {
                let mut second = field.translate(vec2(0., height - 34.));
                second.max.x = second.max.x.min(rect.right() - 54.);
                input(ui, p, second, replace, &mut bar.replace_text, "Replace", 0.)
                    .on_hover_text("Select All Matches (Alt+Enter)");
                second
            });
            for (i, (glyph, tip, value)) in [
                ('\u{eab1}', "Match Case (Alt+C)", &mut bar.case_sensitive),
                ('\u{eb7e}', "Match Whole Word (Alt+W)", &mut bar.whole_word),
                ('\u{eb38}', "Use Regular Expression (Alt+R)", &mut bar.use_regex),
            ]
            .into_iter()
            .enumerate()
            {
                if button(ui, opts + 22. * i as f32, controls_y, glyph, tip, *value, true) {
                    *value ^= true;
                    ui.memory_mut(|m| m.request_focus(query));
                }
            }

            let found = bar.total_matches > 0 && !bar.selection.blocked();
            if count_width > 0. && !bar.query.is_empty() {
                let count = if waiting {
                    "Searching…".to_owned()
                } else if found {
                    format!("{} of {}", bar.current_match + 1, bar.total_matches)
                } else if bar.selection.blocked() {
                    "Paused".to_owned()
                } else if bar.error.is_some() {
                    "Invalid regex".to_owned()
                } else {
                    "No results".to_owned()
                };
                let count_rect =
                    Rect::from_min_size(origin + vec2(end + 3., 4.), vec2(count_width - 6., 26.));
                ui.painter_at(count_rect).text(
                    count_rect.center(),
                    Align2::CENTER_CENTER,
                    count,
                    FontId::proportional(12.),
                    if waiting || found { p.foreground } else { p.error_fg },
                );
            }
            for (x, glyph, tip, command) in [
                (62., '\u{eaa1}', "Previous Match (Shift+Enter)", Action::Previous),
                (38., '\u{ea9a}', "Next Match (Enter)", Action::Next),
            ] {
                if button(ui, width - x, controls_y, glyph, tip, false, found) {
                    action = Some(command);
                    ui.memory_mut(|m| m.request_focus(query));
                }
            }
            if button(ui, width - 14., controls_y, '\u{ea76}', "Close (Escape)", false, true) {
                bar.open = false;
                ui.memory_mut(|m| {
                    m.surrender_focus(query);
                    m.surrender_focus(replace);
                });
            }
            if let Some(second) = replacement {
                for (offset, glyph, tip, command) in [
                    (14., '\u{eb3d}', "Replace (Enter)", Action::Replace),
                    (38., '\u{eb3c}', "Replace All (Ctrl+Enter)", Action::ReplaceAll),
                ] {
                    if button(
                        ui,
                        second.right() - origin.x + offset,
                        height - 17.,
                        glyph,
                        tip,
                        false,
                        found,
                    ) {
                        action = Some(command);
                        ui.memory_mut(|m| m.request_focus(replace));
                    }
                }
            }
            let button = Rect::from_min_size(origin + vec2(5., height), vec2(86., 21.));
            let mut active = bar.selection.active;
            let toggle = ui.put(button, egui::Checkbox::new(&mut active, "Selection"));
            if toggle
                .on_hover_ui(|ui| {
                    if ui.is_sizing_pass() {
                        ui.ctx().request_discard("Measure selection tooltip");
                    }
                    ui.label("Toggle Find in Selection");
                })
                .changed()
            {
                scope::toggle_scope(bar);
                action = None;
                ui.memory_mut(|m| m.request_focus(query));
                ui.ctx().request_repaint();
            }
            let label = Rect::from_min_max(origin + vec2(96., height), rect.max - vec2(4., 3.));
            if label.is_positive() {
                let color = if bar.selection.blocked() { p.error_fg } else { p.foreground };
                ui.put(
                    label,
                    egui::Label::new(egui::RichText::new(selection_label).color(color).size(12.))
                        .truncate(),
                )
                .on_hover_text(selection_label);
            }
        });
    action
}

fn focus_field(ui: &Ui, id: Id, value: &str) {
    use egui::text::{CCursor, CCursorRange};
    ui.memory_mut(|m| m.request_focus(id));
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    state.cursor.set_char_range(Some(CCursorRange::two(
        CCursor::new(0),
        CCursor::new(value.chars().count()),
    )));
    state.store(ui.ctx(), id);
}

fn input(
    ui: &mut Ui,
    p: &ThemePalette,
    rect: Rect,
    id: Id,
    value: &mut String,
    hint: &str,
    padding: f32,
) -> egui::Response {
    let focus = ui.memory(|m| m.has_focus(id));
    ui.painter().rect(
        rect,
        3.,
        p.input_bg,
        Stroke::new(1.0_f32, if focus { p.focus_border } else { p.input_border }),
        StrokeKind::Inside,
    );
    let mut text = rect.shrink2(vec2(5., 3.));
    text.max.x = (text.right() - padding).max(text.left() + 1.);
    ui.put(
        text,
        egui::TextEdit::singleline(value)
            .id(id)
            .hint_text(hint)
            .font(FontId::proportional(13.))
            .text_color(p.input_fg)
            .return_key(None)
            .frame(false)
            .margin(0)
            .desired_width(text.width()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_core::{DocumentId, LanguageId};

    #[test]
    fn find_index_horizontal_scroll_keeps_tab_stops_row_boundaries_and_absolute_match_numbers() {
        let b = vsr_editor::TextBuffer::from_text("x\n\tαx\txx\nxx");
        let options = vsr_editor::FindOptions { query: "x".into(), ..Default::default() };
        let hits = FindEngine::index(&b, &options).unwrap();
        let visible = |left| highlights(&hits, "\tαx\txx", 2..8, left, 4).collect::<Vec<_>>();
        assert_eq!(visible(0), [(1, 5..6), (2, 8..9), (3, 9..10)]);
        assert_eq!(visible(7), [(2, 8..9), (3, 9..10)]);
        assert_eq!(visible(9), [(3, 9..10)]);
        assert!(visible(10).is_empty());
        let options = vsr_editor::FindOptions { query: "x\n\tαx".into(), ..Default::default() };
        let hits = FindEngine::index(&b, &options).unwrap();
        assert_eq!(highlights(&hits, "\tαx\txx", 2..8, 0, 4).collect::<Vec<_>>(), [(0, 0..6)]);
    }

    #[test]
    fn navigation_wraps_at_both_ends_and_after_replacement() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "я x x");
        let options = FindBarState { query: "x".into(), ..Default::default() }.options();
        let hits = FindEngine::index(&doc.buffer, &options).unwrap();
        assert_eq!(first_at(&hits, 3), 1);
        assert_eq!(first_at(&hits, 5), 0);
        assert_eq!(navigate(0, 2, Some(Action::Previous)), 1);
        assert_eq!(navigate(1, 2, Some(Action::Next)), 0);
        let hit = hits.get(&doc.buffer, 1).unwrap();
        select(&mut doc, &hit, 300., 14.);
        assert_eq!(doc.primary_cursor().range(), (4, 5));
        doc.replace_one(&options, &hit, "xx").unwrap();
        let hits = FindEngine::index(&doc.buffer, &options).unwrap();
        assert_eq!(first_at(&hits, doc.primary_cursor().start()), 0);
    }

    #[test]
    fn enter_shortcuts_are_consumed_by_the_field() {
        for (modifiers, replace, expected) in [
            (Modifiers::NONE, false, Action::Next),
            (Modifiers::SHIFT, false, Action::Previous),
            (Modifiers::NONE, true, Action::Replace),
            (Modifiers::COMMAND, true, Action::ReplaceAll),
            (Modifiers::ALT, false, Action::SelectAll),
            (Modifiers::ALT, true, Action::SelectAll),
        ] {
            egui::__run_test_ui(|ui| {
                ui.input_mut(|input| {
                    input.events.push(egui::Event::Key {
                        key: Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    })
                });
                assert_eq!(keyboard(ui, &mut FindBarState::default(), replace), Some(expected));
                assert!(!ui.input(|i| i.key_pressed(Key::Enter)));
            });
        }
    }
}
