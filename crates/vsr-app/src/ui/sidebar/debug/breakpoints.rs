use super::{controls, explorer_button, section, ThemePalette, VsrAppState, ROW};
use crate::state::{breakpoints::Mode, TabContent};
use egui::{Button, ComboBox, Key, RichText, TextEdit, Ui, UiBuilder};
use vsr_core::NotificationLevel;
use vsr_editor::document::Breakpoint;

pub(super) fn editor(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette) {
    let Some(mut draft) = state.debug.breakpoints.draft.take() else { return };
    let mut accept = false;
    let mut cancel = false;
    egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 4)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 4.;
        let title = format!("Line {} · {}", draft.line + 1, draft.name);
        let tooltip = draft
            .path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "Save the file to send this breakpoint to an adapter.".into());
        ui.add(egui::Label::new(RichText::new(title).strong()).truncate()).on_hover_text(tooltip);
        let previous = draft.mode;
        ComboBox::from_id_salt("breakpoint-mode")
            .selected_text(draft.mode.label())
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for mode in [Mode::Expression, Mode::HitCount, Mode::Log, Mode::Line] {
                    ui.selectable_value(&mut draft.mode, mode, mode.label());
                }
            });
        if draft.mode != previous {
            draft.text.clear();
            draft.focus = true;
        }
        if draft.mode != Mode::Line {
            let hint = match draft.mode {
                Mode::Expression => "e.g. x > 0",
                Mode::HitCount => "e.g. 3",
                Mode::Log => "e.g. Value is {x}",
                Mode::Line => "",
            };
            let field = ui.add(
                TextEdit::singleline(&mut draft.text)
                    .id_salt(("breakpoint", draft.id, draft.line, draft.mode.label()))
                    .hint_text(hint)
                    .desired_width(ui.available_width()),
            );
            if std::mem::take(&mut draft.focus) {
                field.request_focus();
            }
            if field.has_focus() {
                controls::take_keyboard(state);
            }
            accept = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        }
        let valid = draft.mode.validate(&draft.text);
        if let Err(error) = &valid {
            if !draft.text.is_empty() {
                ui.colored_label(p.error_fg, *error);
            }
        }
        ui.horizontal_wrapped(|ui| {
            accept |= ui
                .add_enabled(valid.is_ok(), Button::new("Apply"))
                .on_disabled_hover_text(valid.err().unwrap_or_default())
                .clicked();
            cancel = ui.button("Cancel").clicked();
        });
        if matches!(draft.mode, Mode::Expression | Mode::Log) {
            ui.weak("The debugger evaluates expressions in the program.");
        }
    });
    if cancel || (ui.input(|i| i.key_pressed(Key::Escape)) && !ui.memory(|m| m.any_popup_open())) {
        return;
    }
    if accept && draft.mode.validate(&draft.text).is_ok() {
        if let Err(message) = draft.apply(state) {
            state.toast(NotificationLevel::Warning, message);
        }
    } else {
        state.debug.breakpoints.draft = Some(draft);
    }
}

pub(super) fn list(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette) {
    let (open, actions) = section(ui, p, "BREAKPOINTS", 50.0);
    let mut bar = ui.new_child(
        UiBuilder::new().max_rect(actions).layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    bar.spacing_mut().item_spacing.x = 0.0;
    bar.spacing_mut().interact_size.y = ROW;
    if explorer_button(&mut bar, p, '\u{ea97}', "Toggle Breakpoint (F9)").clicked() {
        crate::actions::execute_command(state, ui.ctx(), "editor.debug.action.toggleBreakpoint");
    }
    if explorer_button(&mut bar, p, '\u{eac1}', "Remove All Breakpoints").clicked() {
        for tab in &mut state.tabs {
            if let TabContent::Editor(doc) = &mut tab.content {
                doc.clear_breakpoints();
            }
        }
        state.debug.breakpoints.draft = None;
        state.sync_all_breakpoints();
    }
    if !open {
        return;
    }
    let cursor = state
        .tabs
        .iter()
        .position(|tab| Some(tab.id) == state.active_tab)
        .zip(state.active_doc().map(|doc| doc.cursor_position().line));
    if ui
        .add_enabled(cursor.is_some(), Button::new("Edit at Cursor"))
        .on_hover_text(
            "Set a condition, hit count or log message. You can also right-click the gutter.",
        )
        .clicked()
    {
        if let Some((index, line)) = cursor {
            state.edit_breakpoint(index, line);
        }
    }
    let (mut target, mut edit, mut remove) = (None, None, None);
    let mut empty = true;
    for (index, tab) in state.tabs.iter().enumerate() {
        let TabContent::Editor(doc) = &tab.content else { continue };
        let issues = doc.path.as_ref().and_then(|path| state.debug.breakpoints.issues.get(path));
        for (line, point) in doc.breakpoints.entries() {
            empty = false;
            let issue = issues.and_then(|issues| issues.get(&line));
            let kind = match point {
                Breakpoint::Line => "Line",
                Breakpoint::Condition(_) => "If",
                Breakpoint::HitCount(_) => "Hit",
                Breakpoint::Log(_) => "Log",
            };
            let title = format!("{kind} {} · {}", line + 1, doc.display_name());
            let path = doc
                .path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| doc.display_name());
            let color = if issue.is_some() { p.warning_fg } else { p.side_bar_fg };
            ui.push_id((tab.id, line), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.;
                    let row =
                        Button::new(RichText::new(title).color(color)).frame(false).truncate();
                    let response = ui.add_sized([(ui.available_width() - 68.).max(20.), ROW], row);
                    if response
                        .on_hover_text(format!(
                            "{path}:{}\n{}",
                            line + 1,
                            crate::state::breakpoints::description(point)
                        ))
                        .clicked()
                    {
                        target = Some((tab.id, line));
                    }
                    if ui.small_button("Edit").on_hover_text("Edit Breakpoint").clicked() {
                        edit = Some((index, line));
                    }
                    if ui.small_button("×").on_hover_text("Remove Breakpoint").clicked() {
                        remove = Some((index, line));
                    }
                });
                if let Some(issue) = issue {
                    ui.colored_label(p.warning_fg, issue);
                }
            });
        }
    }
    if empty {
        super::super::panel_message(
            ui,
            "Click the gutter to toggle a breakpoint. Right-click to edit.",
        );
    }
    if let Some((index, line)) = remove {
        if let TabContent::Editor(doc) = &mut state.tabs[index].content {
            let draft = &mut state.debug.breakpoints.draft;
            if draft.as_ref().is_some_and(|d| d.id == doc.id && d.line == line) {
                *draft = None;
            }
            doc.breakpoints.remove(&line);
            if let Some(path) = doc.path.clone() {
                state.sync_breakpoints_for_file(&path);
            }
        }
    } else if let Some((index, line)) = edit {
        state.edit_breakpoint(index, line);
    } else if let Some((id, line)) = target {
        state.invalidate_snippet_session();
        state.select_tab(id);
        if let Some(doc) = state.active_doc_mut() {
            doc.set_cursor_position(vsr_core::Position { line, character: 0 });
            doc.scroll.first_visible_line = line.saturating_sub(5);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect};

    #[test]
    fn narrow_sidebar_creates_edits_cancels_and_removes_a_breakpoint() {
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        ctx.style_mut(|style| style.animation_time = 0.);
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let mut state =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
        state.new_untitled_tab();
        let frame = |state: &mut VsrAppState, events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 620.))),
                events,
                ..Default::default()
            };
            let p = state.palette.clone();
            ctx.run(input, |ctx| {
                egui::SidePanel::left("narrow").frame(egui::Frame::NONE).exact_width(190.).show(
                    ctx,
                    |ui| {
                        editor(state, ui, &p);
                        list(state, ui, &p);
                    },
                );
            })
        };
        let click = |state: &mut VsrAppState, label: &str| {
            frame(state, Vec::new());
            let output = frame(state, Vec::new());
            let pos = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        let pos = t.visual_bounding_rect().center();
                        assert!(s.clip_rect.contains(pos) && pos.x < 190., "clipped {label}");
                        Some(pos)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing control {label}"));
            for pressed in [true, false] {
                frame(
                    state,
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                );
            }
        };
        click(&mut state, "Edit at Cursor");
        frame(&mut state, Vec::new());
        frame(&mut state, vec![Event::Text("i == 2".into())]);
        click(&mut state, "Apply");
        let expected = Breakpoint::Condition("i == 2".into());
        assert_eq!(state.active_doc().unwrap().breakpoints.get(0), Some(&expected));
        click(&mut state, "Edit");
        frame(&mut state, Vec::new());
        frame(&mut state, vec![Event::Text(" + 1".into())]);
        click(&mut state, "Cancel");
        assert!(state.debug.breakpoints.draft.is_none());
        assert_eq!(state.active_doc().unwrap().breakpoints.get(0), Some(&expected));
        click(&mut state, "Edit");
        click(&mut state, "×");
        assert!(state.debug.breakpoints.draft.is_none());
        assert!(state.active_doc().unwrap().breakpoints.is_empty());
    }
}
