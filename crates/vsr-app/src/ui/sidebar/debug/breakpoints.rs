use super::{controls, explorer_button, section, ThemePalette, VsrAppState, ROW};
use crate::state::{breakpoints::Mode, TabContent};
use crate::ui::review::text as review_text;
use egui::{Button, ComboBox, Key, RichText, TextEdit, Ui, UiBuilder};
use vsr_core::NotificationLevel;
use vsr_editor::document::{Breakpoint, Breakpoints};

pub(super) fn editor(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette) {
    let Some(mut draft) = state.debug.breakpoints.draft.take() else { return };
    let mut accept = false;
    let mut cancel = false;
    egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 4)).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 4.;
        let title = format!("Line {} · {}", draft.line + 1, review_text(&draft.name));
        let tooltip = draft
            .path
            .as_ref()
            .map(|path| review_text(&path.to_string_lossy()).into_owned())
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
            accept = !draft.needs_review() && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if draft.needs_review() && matches!(draft.mode, Mode::Expression | Mode::Log) {
                ui.colored_label(p.warning_fg, "Disabled until you review and apply. Only enable code you trust.");
                egui::ScrollArea::vertical()
                    .id_salt(("review-breakpoint", draft.id, draft.line))
                    .max_height(110.)
                    .show(ui, |ui| {
                        if let Some(path) = &draft.path {
                            ui.add(egui::Label::new(review_text(&path.to_string_lossy()).into_owned()).wrap());
                        }
                        ui.add(egui::Label::new(RichText::new(review_text(&draft.text)).monospace()).wrap());
                    });
            }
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
            ui.weak("The debugger evaluates expressions in the program. Breakpoints are stored as plain text in your local profile.");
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
        state.clear_all_breakpoints();
    }
    if !open {
        return;
    }
    let off = state.debug.breakpoints.deactivated;
    let label = if off { "Activate Breakpoints" } else { "Deactivate Breakpoints" };
    if ui.button(label)
        .on_hover_text("Temporarily switch all breakpoints and logpoints in this window. Saved expressions still require individual review.")
        .clicked() {
        state.toggle_breakpoints_active();
    }
    if let Some((path, message)) = state.debug.breakpoints.failed.first_key_value() {
        ui.colored_label(
            p.warning_fg,
            "Some updates failed. Previous breakpoints may still be active.",
        )
        .on_hover_text(format!(
            "{}\n{}",
            review_text(&path.to_string_lossy()),
            review_text(message)
        ));
        if ui.button("Retry Breakpoint Updates").clicked() {
            state.retry_breakpoints();
        }
    }
    if let Some(warning) = state.debug.breakpoints.catalog.warning {
        ui.colored_label(p.warning_fg, warning);
    }
    if state.debug.breakpoints.detached {
        ui.colored_label(
            p.warning_fg,
            "Workspace changed. Restart debugging to use its breakpoints.",
        );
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
    #[derive(Clone, Copy)]
    enum Action {
        Open,
        Edit,
        Remove,
    }
    let mut choice = None;
    let mut empty = true;
    let mut pending = false;
    let mut rows = |index: Option<usize>,
                    path: Option<&std::path::Path>,
                    name: &str,
                    points: &Breakpoints,
                    changed: bool| {
        let issues = path.and_then(|path| state.debug.breakpoints.issues.get(path));
        for (line, point) in points.entries() {
            empty = false;
            pending |= point.needs_review();
            let issue = issues.and_then(|issues| issues.get(&line));
            let kind = match point {
                Breakpoint::Line => "Line",
                Breakpoint::Condition(_) => "If",
                Breakpoint::HitCount(_) => "Hit",
                Breakpoint::Log(_) => "Log",
                Breakpoint::PendingCondition(_) => "If off",
                Breakpoint::PendingLog(_) => "Log off",
            };
            let status = if changed { "Changed" } else { kind };
            let title = format!("{status} {} · {name}", line + 1);
            let source = path.map(|p| p.display().to_string()).unwrap_or_else(|| name.to_owned());
            let color = if changed || issue.is_some() || point.needs_review() {
                p.warning_fg
            } else if state.debug.breakpoints.deactivated {
                p.muted_fg
            } else {
                p.side_bar_fg
            };
            ui.push_id((index, path, line), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.;
                    let mut select = |action| {
                        choice = Some((action, index, path.map(std::path::Path::to_owned), line))
                    };
                    let row =
                        Button::new(RichText::new(title).color(color)).frame(false).truncate();
                    let response = ui.add_sized([(ui.available_width() - 68.).max(20.), ROW], row);
                    if response
                        .on_hover_text(format!(
                            "{source}:{}\n{}",
                            line + 1,
                            crate::state::breakpoints::description(point)
                        ))
                        .clicked()
                    {
                        select(Action::Open);
                    }
                    if ui.small_button("Edit").on_hover_text("Edit Breakpoint").clicked() {
                        select(Action::Edit);
                    }
                    if ui.small_button("×").on_hover_text("Remove Breakpoint").clicked() {
                        select(Action::Remove);
                    }
                });
                if let Some(issue) = issue {
                    ui.colored_label(p.warning_fg, issue);
                }
            });
        }
    };
    for (index, tab) in state.tabs.iter().enumerate() {
        let TabContent::Editor(doc) = &tab.content else { continue };
        let changed = doc.path.as_ref().is_some_and(|path| {
            state.conflict_states.contains_key(path)
                || state
                    .debug
                    .breakpoints
                    .catalog
                    .files
                    .get(path)
                    .is_some_and(|entry| entry.changed())
        });
        rows(Some(index), doc.path.as_deref(), &doc.display_name(), &doc.breakpoints, changed);
    }
    for (path, entry) in &state.debug.breakpoints.catalog.files {
        if !entry.unbound() && state.has_breakpoint_editor(path) {
            continue;
        }
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
        rows(None, Some(path), &name, &entry.points, entry.changed());
    }
    if pending {
        ui.weak("Saved expressions are off. Choose Edit to review each one before debugging.");
    }
    if state.debug.breakpoints.catalog.files.values().any(|entry| entry.unbound()) {
        ui.colored_label(
            p.warning_fg,
            "Source changed. Remove its saved markers to store new ones for this revision.",
        );
    }
    if empty {
        super::super::panel_message(
            ui,
            "Click the gutter to toggle a breakpoint. Right-click to edit.",
        );
    }
    let Some((action, index, path, line)) = choice else { return };
    let index = if let Some(index) = index {
        index
    } else if let Some(path) = path {
        if matches!(action, Action::Remove) {
            state.remove_saved_breakpoint(&path, line);
            return;
        }
        let Some(index) = state.open_saved_breakpoint(&path, line) else { return };
        index
    } else {
        return;
    };
    match action {
        Action::Remove => {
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
        }
        Action::Edit => state.edit_breakpoint(index, line),
        Action::Open => {
            state.invalidate_snippet_session();
            state.select_tab(state.tabs[index].id);
            if let Some(doc) = state.active_doc_mut() {
                doc.set_cursor_position(vsr_core::Position { line, character: 0 });
                doc.scroll.first_visible_line = line.saturating_sub(5);
            }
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
        click(&mut state, "Deactivate Breakpoints");
        assert!(state.debug.breakpoints.deactivated);
        assert_eq!(state.active_doc().unwrap().breakpoints.get(0), Some(&expected));
        click(&mut state, "Activate Breakpoints");
        assert!(!state.debug.breakpoints.deactivated && !state.dap_host.has_session());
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

        let expression = "x\u{200f} == 2";
        let pending = Breakpoint::PendingCondition(expression.into());
        state.active_doc_mut().unwrap().breakpoints.set(0, pending.clone());
        click(&mut state, "Edit");
        let preview = frame(&mut state, Vec::new());
        assert!(preview.shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == r"x\u{200f} == 2")
        }));
        assert_eq!(state.debug.breakpoints.draft.as_ref().unwrap().text, expression);
        click(&mut state, "Cancel");
        assert_eq!(state.active_doc().unwrap().breakpoints.get(0), Some(&pending));
    }
}
