//! Editor find widget. Navigation and single replacements share the cached highlights.

use std::sync::Arc;

use egui::{
    pos2, vec2, Align2, Color32, CornerRadius, FontId, Id, Key, Modifiers, Rect, Sense, Stroke,
    StrokeKind, Ui,
};
use vsr_core::NotificationLevel;
use vsr_editor::{Cursor, EditorDocument, FindEngine, FindMatch};

use crate::state::{FindBarState, TabContent, VsrAppState};
use crate::theme::ThemePalette;
use crate::ui::icons::codicon;

type Results = Arc<Result<Vec<FindMatch>, String>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Previous,
    Next,
    Replace,
    ReplaceAll,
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
    let accepts_input = !crate::app::modal_input_active(state, ui.ctx());
    let TabContent::Editor(doc) = &mut state.tabs.get_mut(tab_idx)?.content else {
        return None;
    };
    let bar = &mut state.find_bar;
    let mut action = None;
    let focus = accepts_input && bar.request_focus;
    if primary {
        action = widget(ui, bounds, bar, &state.palette, accepts_input);
        if !bar.open {
            state.editor_focused = true;
            state.debug_console_focused = false;
            return None;
        }
    }

    let options = bar.options();
    let key = Id::new((
        doc.id,
        doc.version,
        &options.query,
        options.case_sensitive,
        options.whole_word,
        options.use_regex,
    ));
    let results = if options.query.is_empty() {
        None
    } else {
        super::cached_scan(
            ui,
            &state.runtime,
            pane.with("search"),
            key,
            &doc.buffer,
            move |buffer| FindEngine::find_all(buffer, &options).map_err(|e| e.to_string()),
        )
    };
    if !primary {
        return results;
    }

    // Only the primary pane owns the counter, current selection and error message.
    let slot = pane.with("find-selection");
    let matches = results.as_deref().and_then(|r| r.as_ref().ok()).map_or(&[][..], Vec::as_slice);
    let error = results.as_deref().and_then(|r| r.as_ref().err());
    if bar.total_matches != matches.len() || bar.error.as_ref() != error {
        bar.total_matches = matches.len();
        bar.error = error.cloned();
        ui.ctx().request_repaint();
    }
    if matches.is_empty() {
        bar.current_match = 0;
        ui.data_mut(|d| d.remove::<Id>(slot));
        return results;
    }

    let fresh = focus || ui.data(|d| d.get_temp::<Id>(slot)) != Some(key);
    if fresh {
        ui.data_mut(|d| d.insert_temp(slot, key));
        bar.current_match = first_at(matches, doc.primary_cursor().start());
    }
    if matches!(action, Some(Action::Replace | Action::ReplaceAll)) {
        let options = bar.options();
        let result = if action == Some(Action::ReplaceAll) {
            doc.replace_all(&options, &bar.replace_text).map(Some)
        } else {
            doc.replace_one(&options, &matches[bar.current_match], &bar.replace_text).map(|_| None)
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
        select(doc, &matches[bar.current_match], bounds.height(), font_size);
        ui.ctx().request_repaint();
    }
    results
}

fn first_at(matches: &[FindMatch], caret: usize) -> usize {
    let index = matches.partition_point(|m| m.char_start < caret);
    if index == matches.len() {
        0
    } else {
        index
    }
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
        if input.consume_key(Modifiers::ALT, Key::C) {
            bar.case_sensitive ^= true;
        }
        if input.consume_key(Modifiers::ALT, Key::W) {
            bar.whole_word ^= true;
        }
        if input.consume_key(Modifiers::ALT, Key::R) {
            bar.use_regex ^= true;
        }
        if input.consume_key(Modifiers::SHIFT, Key::Enter) {
            Some(Action::Previous)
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
            let rect = Rect::from_min_size(origin, vec2(width, height));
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
            }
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

            let found = bar.total_matches > 0;
            if count_width > 0. && !bar.query.is_empty() {
                let count = if found {
                    format!("{} of {}", bar.current_match + 1, bar.total_matches)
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
                    if found { p.foreground } else { p.error_fg },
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
            if expanded {
                let mut second = field.translate(vec2(0., height - 34.));
                second.max.x = second.max.x.min(rect.right() - 54.);
                input(ui, p, second, replace, &mut bar.replace_text, "Replace", 0.);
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
    fn navigation_wraps_at_both_ends_and_after_replacement() {
        let mut doc =
            EditorDocument::from_text(DocumentId::new(1), None, LanguageId::PlainText, "я x x");
        let options = FindBarState { query: "x".into(), ..Default::default() }.options();
        let hits = doc.find_matches(&options).unwrap();
        assert_eq!(first_at(&hits, 3), 1);
        assert_eq!(first_at(&hits, 5), 0);
        assert_eq!(navigate(0, 2, Some(Action::Previous)), 1);
        assert_eq!(navigate(1, 2, Some(Action::Next)), 0);
        select(&mut doc, &hits[1], 300., 14.);
        assert_eq!(doc.primary_cursor().range(), (4, 5));
        doc.replace_one(&options, &hits[1], "xx").unwrap();
        let hits = doc.find_matches(&options).unwrap();
        assert_eq!(first_at(&hits, doc.primary_cursor().start()), 0);
    }

    #[test]
    fn enter_shortcuts_are_consumed_by_the_field() {
        for (modifiers, replace, expected) in [
            (Modifiers::NONE, false, Action::Next),
            (Modifiers::SHIFT, false, Action::Previous),
            (Modifiers::NONE, true, Action::Replace),
            (Modifiers::COMMAND, true, Action::ReplaceAll),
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
