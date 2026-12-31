//! Shared actions for terminal tabs, split panes, the menu and the palette.
use crate::state::{Overlay, PanelTab, VsrAppState};
use crate::ui::review::text as review_text;
use egui::{Context, Id, Key};
use vsr_core::command::terminal;
use vsr_core::NotificationLevel;
use vsr_terminal::TerminalId;

pub(crate) fn command(state: &mut VsrAppState, ctx: &Context, action: &str) {
    if state.overlay != Overlay::None || state.lsp_picker_open() {
        return;
    }
    let Some(id) = state.terminal_manager.active_id() else {
        state.toast(NotificationLevel::Info, "No open terminals");
        return;
    };
    match action {
        terminal::SPLIT => split(state, ctx, id),
        terminal::KILL => kill(state, id),
        terminal::SWITCH => {
            let snapshot = state
                .terminal_manager
                .tabs()
                .iter()
                .map(|tab| (tab.id, tab.display_title().to_owned()))
                .collect();
            crate::actions::open_overlay(state, Overlay::SwitchTerminal(snapshot));
        }
        terminal::UNSPLIT => unsplit(state, ctx, id),
        terminal::NEXT_PANE | terminal::PREVIOUS_PANE => {
            let Some(group) = state.terminal_manager.panes(id) else {
                state.toast(NotificationLevel::Info, "The active terminal is not split");
                return;
            };
            if let Some(index) = group.iter().position(|&pane| pane == id) {
                let offset = if action == terminal::NEXT_PANE { 1 } else { group.len() - 1 };
                let target = group[(index + offset) % group.len()];
                select(state, ctx, target);
            }
        }
        _ => {}
    }
}

pub(super) fn unsplit(state: &mut VsrAppState, ctx: &Context, id: TerminalId) {
    if state.overlay != Overlay::None || state.lsp_picker_open() {
        return;
    }
    if state.terminal_manager.unsplit(id) {
        select(state, ctx, id);
    } else {
        state.toast(NotificationLevel::Info, "The selected terminal is not split");
    }
}

pub(super) fn split(state: &mut VsrAppState, ctx: &Context, id: TerminalId) {
    if state.overlay != Overlay::None
        || state.lsp_picker_open()
        || state.terminal_manager.get(id).is_none()
    {
        return;
    }
    // Use the ordinary New Terminal route. Never replay a task command or
    // copy arguments from the source process, even if it has already exited.
    let previous = state.terminal_manager.active_id();
    state.spawn_terminal_tab();
    if let Some(new) = state.terminal_manager.active_id().filter(|new| Some(*new) != previous) {
        state.terminal_manager.split(id, new);
        select(state, ctx, new);
    }
}

pub(crate) fn focus(state: &mut VsrAppState, ctx: &Context, next: bool) {
    let active = state.terminal_manager.active_id();
    let tabs = state.terminal_manager.tabs();
    let Some(index) = tabs.iter().position(|tab| Some(tab.id) == active) else {
        state.toast(NotificationLevel::Info, "No open terminals");
        return;
    };
    let target = if next { index + 1 } else { index + tabs.len() - 1 } % tabs.len();
    let id = tabs[target].id;
    select(state, ctx, id);
}

pub(crate) fn select(state: &mut VsrAppState, ctx: &Context, id: TerminalId) {
    if state.overlay != Overlay::None || state.lsp_picker_open() {
        return;
    }
    if Some(id) != state.terminal_manager.active_id() {
        if !state.terminal_manager.switch(id) {
            state.toast(NotificationLevel::Info, "The selected terminal was closed.");
            return;
        }
        state.terminal_selection = None;
        state.terminal_selecting = false;
    }
    ctx.memory_mut(|m| m.stop_text_input());
    state.panel_visible = true;
    state.active_panel_tab = PanelTab::Terminal;
    state.terminal_focused = true;
    state.editor_focused = false;
    state.debug_console_focused = false;
    state.debug_console_repl_id = None;
    ctx.request_repaint();
}

pub(super) fn kill(state: &mut VsrAppState, id: TerminalId) {
    if state.overlay != Overlay::None || state.lsp_picker_open() {
        return;
    }
    let Some(tab) = state.terminal_manager.get(id) else { return };
    if state.task_runner.owns_terminal(id) {
        state.toast(NotificationLevel::Warning,
            "A running task owns this terminal. Use Terminal → Terminate Task to stop the whole plan.");
        return;
    }
    let title = tab.display_title().to_owned();
    let active = state.terminal_manager.active_id();
    crate::actions::open_overlay(state, Overlay::ConfirmKillTerminal { id, title, active });
}

pub(crate) fn show_kill(
    state: &mut VsrAppState,
    ctx: &Context,
    id: TerminalId,
    title: &str,
    active: Option<TerminalId>,
) {
    let dialog_id = Id::new(("kill-terminal", id));
    let Some(tab) = state.terminal_manager.get(id).filter(|tab| {
        tab.display_title() == title
            && active == state.terminal_manager.active_id()
            && !state.task_runner.owns_terminal(id)
    }) else {
        dismiss(state, ctx, dialog_id);
        state.toast(NotificationLevel::Warning, "Terminal changed. No terminal was closed.");
        return;
    };
    let alive = tab.session.is_alive();
    let mut approve = false;
    let mut cancel = false;
    let dialog = egui::Modal::new(dialog_id).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 64.).clamp(180., 380.));
        let action = if alive { "Kill Terminal" } else { "Close Terminal" };
        ui.heading(format!("{action} #{}?", id.as_u64()));
        ui.label(review_text(title).into_owned());
        ui.weak(review_text(tab.session.shell()).into_owned());
        ui.label(if alive {
            "This will stop the process in this terminal and discard its output."
        } else {
            "The process has exited. Closing this terminal discards its output."
        });
        ui.horizontal_wrapped(|ui| {
            let back = ui.button("Cancel");
            if state.overlay_focus_requested && !ui.is_sizing_pass() {
                back.request_focus();
                state.overlay_focus_requested = false;
            }
            cancel = back.clicked();
            approve = ui.button(action).clicked();
        });
    });
    if cancel || dialog.should_close() || ctx.input(|i| i.key_pressed(Key::Escape)) {
        dismiss(state, ctx, dialog_id);
    } else if approve {
        dismiss(state, ctx, dialog_id);
        if let Some(tab) = state.terminal_manager.take(id) {
            // PTY shutdown can wait for a grace period or a reader thread.
            state.runtime.spawn_blocking(move || drop(tab));
            if active == Some(id) {
                state.terminal_selection = None;
                state.terminal_selecting = false;
                // Never route queued text to an implicitly selected neighbour.
                state.terminal_focused = false;
            }
            ctx.request_repaint();
        }
    }
}

fn valid(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && name.chars().count() <= 64
        && !name.contains(['\u{200b}', '\u{feff}'])
        && matches!(review_text(name), std::borrow::Cow::Borrowed(_))
}

pub(crate) fn rename(state: &mut VsrAppState, target: Option<TerminalId>) {
    if state.overlay != Overlay::None || state.lsp_picker_open() {
        return;
    }
    let Some(tab) = target.and_then(|id| state.terminal_manager.get(id)) else {
        state.toast(NotificationLevel::Info, "No open terminals");
        return;
    };
    let id = tab.id;
    let initial = tab.display_title();
    let draft = if valid(initial) { initial.to_owned() } else { String::new() };
    crate::actions::open_overlay(state, Overlay::RenameTerminal(id));
    state.overlay_query = draft;
}

fn dismiss(state: &mut VsrAppState, ctx: &Context, field: Id) {
    state.overlay = Overlay::None;
    state.overlay_query.clear();
    state.overlay_focus_requested = false;
    ctx.memory_mut(|m| m.surrender_focus(field));
}

pub(crate) fn show_rename(state: &mut VsrAppState, ctx: &Context, id: TerminalId) {
    let field = Id::new(("terminal-name", id));
    let Some(tab) = state.terminal_manager.get(id) else {
        dismiss(state, ctx, field);
        state.toast(NotificationLevel::Info, "The selected terminal was closed.");
        return;
    };
    let mut submit = false;
    let mut reset = false;
    let mut cancel = false;
    let dialog = egui::Modal::new(Id::new("rename-terminal")).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 64.).clamp(180., 380.));
        ui.heading(format!("Rename Terminal {}", id.as_u64()));
        ui.add(egui::Label::new(super::name(tab).into_owned()).truncate());
        if state.overlay_focus_requested {
            use egui::text::{CCursor, CCursorRange};
            let mut input = egui::text_edit::TextEditState::default();
            input.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0),
                CCursor::new(state.overlay_query.chars().count()),
            )));
            input.store(ctx, field);
            ui.memory_mut(|m| m.request_focus(field));
        }
        let enter = ui.is_enabled()
            && ui.memory(|m| m.has_focus(field))
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Enter));
        let response = ui.add(
            egui::TextEdit::singleline(&mut state.overlay_query)
                .id(field)
                .desired_width(f32::INFINITY)
                .char_limit(65)
                .hint_text("Terminal name"),
        );
        if state.overlay_focus_requested {
            state.overlay_focus_requested = ui.is_sizing_pass() || !response.has_focus();
        }
        let ok = valid(&state.overlay_query);
        if !ok {
            ui.colored_label(state.palette.error_fg,
                "Enter 1–64 visible characters without leading or trailing spaces or direction marks.");
        }
        ui.horizontal_wrapped(|ui| {
            submit = ui.add_enabled(ok, egui::Button::new("Rename")).clicked() || (ok && enter);
            reset = ui.button("Reset Name").on_hover_text("Restore the original terminal name").clicked();
            cancel = ui.button("Cancel").clicked();
        });
    });
    if dialog.should_close() || cancel || ctx.input(|i| i.key_pressed(Key::Escape)) {
        dismiss(state, ctx, field);
    } else if reset || submit {
        if reset {
            state.terminal_manager.reset_title(id);
        } else {
            state.terminal_manager.rename(id, std::mem::take(&mut state.overlay_query));
        }
        dismiss(state, ctx, field);
    }
}

#[cfg(test)]
mod tests;
