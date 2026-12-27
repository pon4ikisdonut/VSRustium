//! Global shortcuts run before widgets in a frame. When the OS batches input
//! after a slow frame, a save, focus switch or close must not jump ahead of
//! earlier edits. Give the widgets their input before dispatching that command.

use super::{has_rule_or_prefix, key_event_specs, KeybindingMatcher, Overlay, VsrAppState};
use egui::{Context, Event, Key, Modifiers, RawInput, ViewportCommand};
use std::collections::VecDeque;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct OrderedInput {
    pending: VecDeque<Event>,
    deferred_close: bool,
}

impl OrderedInput {
    pub(super) fn prepare(&mut self, input: &mut RawInput, bindings: &KeybindingMatcher) {
        if self.pending.is_empty() && input.events.len() < 2 {
            return;
        }
        self.pending.extend(input.events.drain(..));
        let mut keyboard = false;
        let mut pointer = false;
        let mut released = false;
        while let Some(event) = self.pending.front() {
            let mut submit = false;
            match event {
                Event::PointerButton { pressed, .. } => {
                    if keyboard || (pointer && *pressed) {
                        break;
                    }
                    pointer = true;
                    released = !pressed;
                }
                Event::PointerMoved(_) if released => break,
                Event::Key { key, pressed: true, modifiers, .. } => {
                    if pointer || (keyboard && starts_shortcut(*key, *modifiers, bindings)) {
                        break;
                    }
                    keyboard = true;
                    // Accepting a file or dismissing an overlay transfers text
                    // focus. Give the current widget the key before typing on.
                    submit = matches!(key, Key::Enter | Key::Escape);
                }
                Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Copy | Event::Ime(_) => {
                    if pointer {
                        break;
                    }
                    keyboard = true;
                }
                _ => {}
            }
            input.events.push(self.pending.pop_front().unwrap());
            if submit {
                break;
            }
        }
    }

    /// Check for dirty documents after this frame's edits. A native window
    /// close can arrive in the same batch as the final keystrokes.
    pub(super) fn finish(&mut self, ctx: &Context, state: &mut VsrAppState) {
        let close = ctx.input(|i| i.viewport().close_requested()) && !state.should_quit;
        if !self.pending.is_empty() {
            ctx.request_repaint();
            if close {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.deferred_close = true;
            }
        } else if std::mem::take(&mut self.deferred_close) && !close {
            crate::actions::execute_command(state, ctx, "workbench.action.quit");
        } else if close
            && state.has_dirty_tabs()
            && (!state.hot_exit_enabled || crate::session::save(state).is_err())
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            state.overlay = Overlay::ConfirmQuit;
        }
    }
}

// Keep ordinary typing in one frame. Include unmodified user bindings and
// legacy Ctrl/Alt shortcuts even if their focus conditions change this frame.
fn starts_shortcut(key: Key, mods: Modifiers, bindings: &KeybindingMatcher) -> bool {
    mods.ctrl
        || mods.command
        || mods.alt
        || mods.mac_cmd
        || key_event_specs(key, mods)
            .iter()
            .any(|spec| has_rule_or_prefix(bindings, std::slice::from_ref(spec)))
}
