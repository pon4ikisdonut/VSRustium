//! Temporary window layout. Nothing here belongs to editor or recovery state.
use super::{context_keys, find_dispatch, key_event_spec, VsrApp, VsrAppState, KEY_CHORD_TIMEOUT};
use egui::{Context, Event, Key, Modifiers, ViewportCommand};
use std::time::Instant;

pub(crate) const TOGGLE: &str = "workbench.action.toggleZenMode";

pub(crate) struct Mode {
    sidebar: bool,
    panel: bool,
    entered_full_screen: bool,
    escape: Option<Instant>,
}

fn full_screen(state: &mut VsrAppState, ctx: &Context, value: bool) {
    state.full_screen = value;
    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(value));
}

pub(crate) fn toggle_full_screen(state: &mut VsrAppState, ctx: &Context) {
    if let Some(mode) = &mut state.zen {
        // A later explicit F11 takes precedence over our automatic transition.
        mode.entered_full_screen = false;
    }
    let value = !state.full_screen;
    full_screen(state, ctx, value);
}

pub(crate) fn toggle(state: &mut VsrAppState, ctx: &Context) {
    let panel = state.panel_visible;
    // Drop focus and find widgets owned by a panel that may be hidden, never
    // the terminal sessions themselves. Leave document selections untouched.
    state.hide_panel();
    ctx.memory_mut(|m| {
        m.close_popup();
        m.stop_text_input();
    });
    state.find_bar.request_focus = state.find_bar.open;
    if let Some(mode) = state.zen.take() {
        state.sidebar_visible = mode.sidebar;
        state.panel_visible = mode.panel;
        if mode.entered_full_screen {
            full_screen(state, ctx, false);
        }
    } else {
        let already_full =
            state.full_screen || ctx.input(|i| i.viewport().fullscreen == Some(true));
        state.zen = Some(Mode {
            sidebar: state.sidebar_visible,
            panel,
            entered_full_screen: !already_full,
            escape: None,
        });
        state.sidebar_visible = false;
        if already_full {
            state.full_screen = true;
        } else {
            full_screen(state, ctx, true);
        }
    }
    ctx.request_repaint();
}

impl VsrApp {
    pub(super) fn cancel_zen_escape(&mut self) {
        if let Some(mode) = &mut self.state.zen {
            mode.escape = None;
        }
    }

    /// Leave the first Escape available to the editor. Only a second distinct
    /// press without an intervening action or focus change can exit Zen.
    pub(super) fn zen_escape(&mut self, ctx: &Context) {
        if self.state.zen.is_none() {
            return;
        }
        if !self.pending_chords.is_empty()
            || !self.can_switch(ctx)
            // A column drag can restore several previous carets. Cancelling
            // the drag and then collapsing those carets both belong to the editor.
            || ctx.input(|i| i.pointer.primary_down())
            || (self.state.editor_focused
                && self.state.snippet_session.is_none()
                && self.state.active_doc().is_some_and(|doc| doc.cursors.len() > 1))
            || self.state.completion_popup.open
            || self.state.signature_help.as_ref().is_some_and(|s| s.open)
            || self.state.hover_popup.is_some()
        {
            self.cancel_zen_escape();
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape))
            && find_dispatch(
                &self.state.keybindings,
                &[],
                &[key_event_spec(Key::Escape, Modifiers::NONE)],
                &context_keys(&self.state),
            )
            .is_some()
        {
            self.cancel_zen_escape();
            return;
        }
        let Some(mode) = &mut self.state.zen else { return };
        let exit = ctx.input_mut(|input| {
            for (index, event) in input.events.iter().enumerate() {
                match event {
                    Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } if *modifiers == Modifiers::NONE => {
                        let now = Instant::now();
                        if mode
                            .escape
                            .replace(now)
                            .is_some_and(|t| now.duration_since(t) <= KEY_CHORD_TIMEOUT)
                        {
                            input.events.remove(index);
                            return true;
                        }
                    }
                    Event::Key { pressed: true, .. }
                    | Event::PointerButton { pressed: true, .. }
                    | Event::WindowFocused(_)
                    | Event::MouseWheel { .. }
                    | Event::Text(_)
                    | Event::Paste(_)
                    | Event::Ime(_)
                    | Event::Cut
                    | Event::Copy => mode.escape = None,
                    _ => {}
                }
            }
            false
        });
        if exit {
            toggle(&mut self.state, ctx);
        }
    }
}
