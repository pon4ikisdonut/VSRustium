use egui::{Align2, ComboBox, FontId, Response, TextEdit, UiBuilder};
use vsr_lsp::{DapState, DiscoveredDebugAdapter};

use super::{
    controls, explorer_button, header_bar, icons, section_header, vec2, Rect, RichText, ScrollArea,
    Sense, Ui, VsrAppState, INDENT, ROW,
};
use crate::launch::Selection;
use crate::state::{PanelTab, TabContent};
use crate::theme::ThemePalette;

pub(super) fn show_debug(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    ui.spacing_mut().item_spacing.y = 0.0;
    header_bar(ui, &p, "RUN AND DEBUG", |ui| {
        if explorer_button(ui, &p, '\u{eb9b}', "Open Debug Console").clicked() {
            state.panel_visible = true;
            state.active_panel_tab = PanelTab::DebugConsole;
            controls::take_keyboard(state);
            ui.memory_mut(|m| m.request_focus(egui::Id::new("vsr_debug_console_repl")));
        }
    });
    ui.add_space(5.0);
    let active = state.dap_host.has_session();
    if active {
        toolbar(state, ui, &p);
    } else {
        launch_picker(state, ui, &p);
    }
    ui.add_space(8.0);
    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if active {
            super::panel_message(ui, &state.debug.status_message);
            if section(ui, &p, "VARIABLES", 0.0).0 {
                for scope in &state.debug.scopes {
                    if variable(ui, state, &p, 0, &scope.name, scope.variables_reference) {
                        children(ui, state, &p, scope.variables_reference, 1);
                    }
                }
            }
            if section(ui, &p, "CALL STACK", 0.0).0 {
                call_stack(state, ui, &p);
            }
        } else if state.debug.launch.loading() {
            ui.spinner();
            super::panel_message(ui, "Loading launch configurations…");
        } else if state.debug.launch.reviewing() {
            launch_review(state, ui, &p);
        } else {
            let manual = !matches!(state.debug.launch.selection, Selection::Named(_));
            if section(ui, &p, "CONFIGURATION", 0.0).0 {
                configuration(state, ui, &p, manual);
            }
            if manual {
                adapters(state, ui, &p);
            }
        }
        breakpoints(state, ui, &p);
    });
}

fn section(ui: &mut Ui, p: &ThemePalette, title: &str, actions: f32) -> (bool, Rect) {
    let id = ui.id().with(title);
    let mut expanded = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(true);
    let (rect, clicked) = section_header(ui, p, title, expanded, actions, true);
    if clicked {
        expanded = !expanded;
        ui.data_mut(|d| d.insert_temp(id, expanded));
    }
    (expanded, rect.with_min_x(rect.right() - actions))
}

fn launch_picker(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 26.0));
    let mut bar = ui.new_child(
        UiBuilder::new()
            .max_rect(rect.shrink2(vec2(8.0, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    bar.spacing_mut().item_spacing.x = 2.0;
    let (button, start) = bar.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    if start.hovered() {
        bar.painter().rect_filled(button, 4, p.list_hover_bg);
    }
    icons::codicon(bar.painter(), button.center(), '\u{ead3}', 16.0, p.git_added);
    let start =
        start.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Start Debugging (F5)");
    let launch = &mut state.debug.launch;
    let mut selection = launch.selection.clone();
    bar.add_enabled_ui(!launch.loading(), |bar| {
        ComboBox::from_id_salt("debug_launch_profile")
            .selected_text(launch.selected_name())
            .truncate()
            .width((bar.available_width() - 24.0).max(24.0))
            .show_ui(bar, |ui| {
                ui.selectable_value(&mut selection, Selection::Manual, "Manual");
                for (choice, name) in launch.choices() {
                    ui.selectable_value(&mut selection, choice, name);
                }
            });
    });
    if selection != launch.selection {
        launch.cancel_review();
        launch.selection = selection;
        state.debug.status_message.clear();
    }
    if explorer_button(&mut bar, p, '\u{eb37}', "Reload Launch Configurations").clicked() {
        state.reload_launch_profiles();
    }
    if start.clicked() {
        state.start_debug_session();
    }
}

fn launch_review(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette) {
    let Some((source, adapter, config)) = state.debug.launch.review() else { return };
    let (run, cancel) = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            ui.strong("Review launch");
            ui.label(RichText::new(&config.name).color(p.side_bar_fg));
            ui.label(RichText::new(source.display().to_string()).size(12.0).color(p.muted_fg));
            for (label, value) in [
                ("Adapter", adapter.command.to_owned()),
                ("Program", format!("{:?}", config.program)),
                (
                    "Working directory",
                    config.cwd.as_ref().map(|path| format!("{path:?}")).unwrap_or_default(),
                ),
                ("Arguments", format!("{:?}", config.args)),
            ] {
                ui.label(RichText::new(label).size(12.0).color(p.muted_fg));
                ui.monospace(value);
            }
            if !config.env.is_empty() {
                ui.collapsing(format!("Environment ({})", config.env.len()), |ui| {
                    for (key, value) in &config.env {
                        ui.monospace(format!("{key:?} = {value:?}"));
                    }
                });
            }
            if config.stop_on_entry {
                ui.label("Stop on entry");
            }
            ui.label("Only launch a trusted program. It runs locally with your permissions.");
            ui.horizontal_wrapped(|ui| {
                (ui.button("Trust and Start").clicked(), ui.button("Cancel").clicked())
            })
            .inner
        })
        .inner;
    if cancel {
        state.debug.launch.cancel_review();
    } else if run {
        state.debug.launch.approve();
        state.start_debug_session();
    }
}

fn configuration(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette, manual: bool) {
    let debug = &mut state.debug;
    let mut focused = false;
    egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 6)).show(ui, |ui| {
        if let Some(error) = &debug.launch.error {
            ui.label(RichText::new(error).size(12.0).color(p.error_fg));
        }
        ui.label(RichText::new(&debug.status_message).size(12.0).color(p.muted_fg));
        if manual {
            for (name, value, hint) in [
                ("Adapter command", &mut debug.selected_adapter, "lldb-dap"),
                ("Program path", &mut debug.program_path, "./target/debug/my-app"),
                ("Arguments", &mut debug.args_text, "arg1 arg2 --flag"),
            ] {
                ui.add_space(6.0);
                ui.label(RichText::new(name).size(12.0).color(p.side_bar_fg));
                ui.add_space(2.0);
                let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 25.0));
                ui.painter().rect_filled(rect, 3, p.input_bg);
                let input = ui.put(
                    rect,
                    TextEdit::singleline(value)
                        .frame(false)
                        .margin(egui::Margin::symmetric(6, 0))
                        .vertical_align(egui::Align::Center)
                        .font(FontId::proportional(13.0))
                        .hint_text(RichText::new(hint).color(p.muted_fg))
                        .desired_width(rect.width()),
                );
                controls::focus_border(ui, p, rect, input.has_focus());
                focused |= input.has_focus();
            }
        }
    });
    if focused {
        controls::take_keyboard(state);
    }
}

fn adapters(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette) {
    let (open, actions) = section(ui, p, "DETECTED ADAPTERS", 28.0);
    let mut bar = ui.new_child(UiBuilder::new().max_rect(actions));
    let refresh = explorer_button(&mut bar, p, '\u{eb37}', "Rescan Debug Adapters").clicked();
    if !open && !refresh {
        return;
    }
    let id = ui.id().with("debug_adapters");
    let cached = ui.data(|d| d.get_temp::<Vec<DiscoveredDebugAdapter>>(id));
    let adapters = if let Some(entries) = cached.filter(|_| !refresh) {
        entries
    } else {
        let entries = vsr_lsp::discover_debug_adapters();
        ui.data_mut(|d| d.insert_temp(id, entries.clone()));
        entries
    };
    if open {
        for entry in adapters {
            let command = entry.spec.command;
            let supported = entry.spec.uses_stdio();
            let (status, color) = if !supported {
                ("TCP unsupported", p.muted_fg)
            } else if entry.is_available() {
                ("Found", p.git_added)
            } else {
                ("Missing", p.muted_fg)
            };
            let selected = state.debug.selected_adapter == command;
            let row = ui
                .add_enabled_ui(supported, |ui| item(ui, p, 0, '\u{ead8}', command, selected, 98.0))
                .inner;
            if supported && row.clicked() {
                state.debug.selected_adapter = command.to_owned();
            }
            ui.painter().text(
                row.rect.right_center() - vec2(12.0, 0.0),
                Align2::RIGHT_CENTER,
                status,
                FontId::proportional(11.0),
                if selected { p.list_active_selection_fg } else { color },
            );
        }
    }
}

fn toolbar(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette) {
    let stopped = state.debug.dap_state == Some(DapState::Stopped);
    let ready = state.debug.selected_thread.is_some();
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 26.0));
    let mut bar = ui.new_child(
        UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    bar.spacing_mut().item_spacing.x = 2.0;
    bar.spacing_mut().interact_size.y = 22.0;
    bar.add_space(8.0);
    let action = if stopped {
        ('\u{eacf}', "Continue (F5)", "continue")
    } else {
        ('\u{ead1}', "Pause", "pause")
    };
    for (glyph, tip, command) in [
        action,
        ('\u{ead6}', "Step Over (F10)", "next"),
        ('\u{ead4}', "Step Into (F11)", "stepIn"),
        ('\u{ead5}', "Step Out (Shift+F11)", "stepOut"),
    ] {
        let enabled = ready && (stopped || (command == "pause" && state.debug.running));
        let response = bar.add_enabled_ui(enabled, |ui| explorer_button(ui, p, glyph, tip));
        if response.inner.clicked() {
            state.debug_control(command);
        }
    }
    if explorer_button(&mut bar, p, '\u{ead7}', "Stop Debugging (Shift+F5)").clicked() {
        state.stop_debug_session();
    }
}

fn item(
    ui: &mut Ui,
    p: &ThemePalette,
    depth: usize,
    glyph: char,
    label: &str,
    selected: bool,
    reserve: f32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    let mut color = p.side_bar_fg;
    if selected {
        ui.painter().rect_filled(rect, 0, p.list_active_selection_bg);
        color = p.list_active_selection_fg;
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0, p.list_hover_bg);
    }
    let center = rect.left_center() + vec2(13.0 + depth as f32 * INDENT * 2.0, 0.0);
    let painter = ui.painter_at(rect.with_max_x(rect.right() - reserve));
    let icon_color = if glyph == '\u{ea71}' { p.error_fg } else { color };
    icons::codicon(&painter, center, glyph, 16.0, icon_color);
    painter.text(
        center + vec2(12.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        color,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label)
}

fn call_stack(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette) {
    let debug = &mut state.debug;
    for thread in &debug.threads {
        let selected = debug.selected_thread == Some(thread.id);
        if item(ui, p, 0, '\u{ea7a}', &thread.name, selected, 0.0).clicked()
            && !selected
            && debug.dap_state == Some(DapState::Stopped)
        {
            debug.selected_thread = Some(thread.id);
            debug.stack_frames.clear();
            debug.selected_frame = None;
            debug.scopes.clear();
            debug.variables.clear();
            debug.expanded_vars.clear();
            state.dap_host.request_stack_trace(thread.id);
        }
    }
    let mut location = None;
    for frame in &debug.stack_frames {
        let name = frame
            .source_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|file| format!("{}  {}:{}", frame.name, file.to_string_lossy(), frame.line))
            .unwrap_or_else(|| frame.name.clone());
        if item(ui, p, 1, '\u{eb8b}', &name, debug.selected_frame == Some(frame.id), 0.0).clicked()
        {
            debug.selected_frame = Some(frame.id);
            debug.scopes.clear();
            debug.variables.clear();
            debug.expanded_vars.clear();
            state.dap_host.request_scopes(frame.id);
            location =
                frame.source_path.as_ref().map(|path| (path.clone(), frame.line, frame.column));
        }
    }
    if let Some((path, line, column)) = location {
        state.open_file_at(&path, line, column);
    }
}

fn variable(
    ui: &mut Ui,
    state: &VsrAppState,
    p: &ThemePalette,
    depth: usize,
    label: &str,
    reference: i64,
) -> bool {
    let id = ui.id().with((state.dap_host.generation(), state.debug.selected_frame, reference));
    let mut expanded = ui
        .data(|d| d.get_temp::<bool>(id))
        .unwrap_or(depth == 0 && state.debug.variables.contains_key(&reference));
    let glyph = if expanded { '\u{eab4}' } else { '\u{eab6}' };
    if item(ui, p, depth, glyph, label, false, 0.0).clicked() {
        expanded = !expanded;
        ui.data_mut(|d| d.insert_temp(id, expanded));
        if expanded && !state.debug.variables.contains_key(&reference) {
            state.dap_host.request_variables(reference);
        }
    }
    expanded
}

fn children(ui: &mut Ui, state: &VsrAppState, p: &ThemePalette, reference: i64, depth: usize) {
    let Some(vars) = state.debug.variables.get(&reference) else { return };
    for var in vars {
        let text = format!("{} = {}", var.name, var.value);
        if var.variables_reference > 0 && depth < 12 {
            if variable(ui, state, p, depth, &text, var.variables_reference) {
                children(ui, state, p, var.variables_reference, depth + 1);
            }
        } else {
            let (rect, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
            ui.painter_at(rect).text(
                rect.left_center() + vec2(25.0 + depth as f32 * INDENT * 2.0, 0.0),
                Align2::LEFT_CENTER,
                &text,
                FontId::proportional(13.0),
                p.side_bar_fg,
            );
            response.on_hover_text(text);
        }
    }
}

fn breakpoints(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette) {
    let (open, actions) = section(ui, p, "BREAKPOINTS", 50.0);
    let mut bar = ui.new_child(
        UiBuilder::new().max_rect(actions).layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    bar.spacing_mut().item_spacing.x = 0.0;
    bar.spacing_mut().interact_size.y = ROW;
    if explorer_button(&mut bar, p, '\u{ea97}', "Toggle Breakpoint (F9)").clicked() {
        super::execute_command(state, ui.ctx(), "editor.debug.action.toggleBreakpoint");
    }
    let remove_all = explorer_button(&mut bar, p, '\u{eac1}', "Remove All Breakpoints").clicked();
    let mut target = None;
    let mut empty = true;
    let mut changed = Vec::new();
    for tab in &mut state.tabs {
        let TabContent::Editor(doc) = &mut tab.content else { continue };
        if doc.breakpoints.is_empty() {
            continue;
        }
        let mut remove = Vec::new();
        if remove_all {
            doc.breakpoints.clear();
        } else if open {
            for &line in &doc.breakpoints {
                let title = format!("{}  {}", doc.display_name(), line + 1);
                let row = item(ui, p, 0, '\u{ea71}', &title, false, 28.0);
                let close = row.rect.with_min_x(row.rect.right() - 28.0);
                let button = ui.interact(close, row.id.with("remove"), Sense::click());
                if row.hovered() || button.hovered() {
                    icons::codicon(ui.painter(), close.center(), '\u{ea76}', 16.0, p.side_bar_fg);
                }
                if button.on_hover_text("Remove Breakpoint").clicked() {
                    remove.push(line);
                } else if row.clicked() {
                    target = Some((tab.id, line));
                }
            }
        }
        for line in &remove {
            doc.toggle_breakpoint(*line);
        }
        if remove_all || !remove.is_empty() {
            changed.extend(doc.path.clone());
        }
        empty &= doc.breakpoints.is_empty();
    }
    for path in changed {
        state.sync_breakpoints_for_file(&path);
    }
    if empty && open {
        super::panel_message(ui, "Click the editor gutter to toggle breakpoints.");
    }
    if let Some((id, line)) = target {
        state.invalidate_snippet_session();
        state.active_tab = Some(id);
        controls::take_keyboard(state);
        state.editor_focused = true;
        if let Some(doc) = state.active_doc_mut() {
            doc.set_cursor_position(vsr_core::Position { line, character: 0 });
            doc.scroll.first_visible_line = line.saturating_sub(5);
        }
    }
}
