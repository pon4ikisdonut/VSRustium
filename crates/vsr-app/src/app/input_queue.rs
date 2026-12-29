//! Global shortcuts run before widgets in a frame. When the OS batches input
//! after a slow frame, a save, focus switch or close must not jump ahead of
//! earlier edits. Give the widgets their input before dispatching that command.

use super::{has_rule_or_prefix, key_event_specs, KeybindingMatcher, VsrAppState};
use egui::{Context, Event, Key, Modifiers, RawInput, ViewportCommand};
use std::collections::VecDeque;

mod chord_copy;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct OrderedInput {
    pending: VecDeque<(Event, Modifiers)>,
    shortcut_tab: Option<(usize, Event)>,
    pub(super) tab_owned_by_widget: bool,
    deferred_close: bool,
    saw_v_press: bool,
    chord_copy: Option<chord_copy::Candidate>,
}

impl OrderedInput {
    // egui decides Tab focus traversal before widgets or shortcut dispatch
    // can consume the event. Park only the workbench shortcut, then return
    // it at its original position for binding lookup and shortcut recording.
    pub(super) fn park_tab(&mut self, input: &mut RawInput) {
        if let Some(i) = input.events.iter().position(super::mru::is_tab) {
            self.shortcut_tab = Some((i, input.events.remove(i)));
        }
    }

    pub(super) fn restore_tab(&mut self, ctx: &Context) {
        if let Some((index, event)) = self.shortcut_tab.take() {
            ctx.input_mut(|i| i.events.insert(index.min(i.events.len()), event));
        }
    }

    // RawInput.modifiers describes the end of the OS batch. Multiple presses
    // with Ctrl held can still be waiting behind the first one.
    pub(super) fn more_switch_input(&self) -> bool {
        self.pending
            .iter()
            .find(|(event, _)| {
                !matches!(event, Event::Key { pressed: false, .. } | Event::PointerMoved(_))
            })
            .is_some_and(|(event, _)| {
                matches!(event, Event::Key { modifiers, .. } if modifiers.ctrl)
                    || matches!(
                        event,
                        Event::Key { key: Key::Escape, .. } | Event::WindowFocused(false)
                    )
            })
    }

    pub(super) fn closing(&self) -> bool {
        self.deferred_close
    }

    // With no clipboard text egui-winit 0.31 can swallow Ctrl+Shift+V
    // entirely except for the release. Observe every delivered batch before
    // modal and text-field handling: a Paste in another widget still owns
    // its release, even if the widget has lost focus in the meantime.
    pub(super) fn unpaired_preview_release(&mut self, ctx: &Context) -> Option<usize> {
        ctx.input(|input| {
            let mut candidate = None;
            let mut isolated = input.focused && !input.viewport().close_requested();
            for (index, event) in input.events.iter().enumerate() {
                match event {
                    Event::Key { key: Key::V, pressed: true, .. } | Event::Paste(_) => {
                        self.saw_v_press = true;
                        isolated = false;
                    }
                    Event::Key { key: Key::V, pressed: false, modifiers, repeat, .. } => {
                        let paired = std::mem::take(&mut self.saw_v_press);
                        if !paired
                            && !repeat
                            && modifiers.ctrl
                            && !modifiers.mac_cmd
                            && super::shifted_clipboard(*modifiers)
                            && candidate.is_none()
                        {
                            candidate = Some(index);
                        } else {
                            isolated = false;
                        }
                    }
                    // A click or another edit in the same frame can still
                    // change the active document or its focus. Do not guess.
                    Event::Key { pressed: true, .. }
                    | Event::WindowFocused(_)
                    | Event::PointerButton { .. }
                    | Event::Text(_)
                    | Event::Ime(_)
                    | Event::Copy
                    | Event::Cut => isolated = false,
                    _ => {}
                }
            }
            candidate.filter(|_| isolated)
        })
    }

    pub(super) fn prepare(&mut self, input: &mut RawInput, bindings: &KeybindingMatcher) {
        if self.pending.is_empty() && input.events.len() < 2 {
            return;
        }
        // egui-winit 0.31 replaces Command+X/C/V presses with modifier-less
        // clipboard events even with Shift held. Save the original modifiers
        // before splitting the batch. A repaint may have different modifiers.
        let mut events = input.events.drain(..).peekable();
        while let Some(event) = events.next() {
            let clipboard =
                clipboard_key(&event).map_or(Modifiers::NONE, |key| match events.peek() {
                    Some(Event::Key { key: released, pressed: false, modifiers, .. })
                        if *released == key =>
                    {
                        *modifiers
                    }
                    None => input.modifiers,
                    // A later unrelated action's modifiers cannot identify this press.
                    _ => Modifiers::NONE,
                });
            self.pending.push_back((event, clipboard));
        }
        drop(events);
        let mut keyboard = false;
        let mut pointer = false;
        let mut released = false;
        while let Some((event, clipboard)) = self.pending.front() {
            let mut submit = false;
            let mut paired_text = false;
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
                    let bound = super::bracket_shortcut(event).is_some()
                        || key_event_specs(*key, *modifiers)
                            .iter()
                            .any(|spec| has_rule_or_prefix(bindings, std::slice::from_ref(spec)));
                    if pointer
                        || (keyboard
                            && (bound
                                || modifiers.ctrl
                                || modifiers.command
                                || modifiers.alt
                                || modifiers.mac_cmd))
                    {
                        break;
                    }
                    keyboard = true;
                    // A shortcut can create a TextEdit (e.g. Quick Open). It
                    // needs a layout pass to receive focus before typing starts.
                    // Enter and Escape can return focus to a different document.
                    submit = bound || matches!(key, Key::Enter | Key::Escape);
                    paired_text = bound && can_emit_text(*key, *modifiers);
                }
                Event::Paste(_) | Event::Cut | Event::Copy => {
                    if pointer || keyboard {
                        break;
                    }
                    input.modifiers = *clipboard;
                    submit = true;
                }
                Event::Text(_) | Event::Ime(_) => {
                    if pointer {
                        break;
                    }
                    keyboard = true;
                }
                _ => {}
            }
            input.events.push(self.pending.pop_front().unwrap().0);
            if submit {
                // Keep a printable user binding with its own character. This
                // also preserves the input if its when-clause is inactive.
                if paired_text && matches!(self.pending.front(), Some((Event::Text(_), _))) {
                    input.events.push(self.pending.pop_front().unwrap().0);
                }
                break;
            }
        }
    }

    /// Check for dirty documents after this frame's edits. A native window
    /// close can arrive in the same batch as the final keystrokes.
    pub(super) fn finish(&mut self, ctx: &Context, state: &mut VsrAppState) {
        crate::ui::code_editor::commands::discard_stale_selection(state, ctx);
        let close = ctx.input(|i| i.viewport().close_requested()) && !state.should_quit;
        if !self.pending.is_empty() {
            ctx.request_repaint();
            if close {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.deferred_close = true;
            }
        } else if std::mem::take(&mut self.deferred_close) && !close {
            // Both paths use the same quit guard, including drafts that live
            // only in the notebook or merge widget. Check after input drains.
            crate::actions::execute_command(state, ctx, "workbench.action.quit");
        } else if close && crate::multi::guard::intercept_quit(state, ctx, false) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
    }
}

pub(super) fn clipboard_key(event: &Event) -> Option<Key> {
    match event {
        Event::Cut => Some(Key::X),
        Event::Copy => Some(Key::C),
        Event::Paste(_) => Some(Key::V),
        _ => None,
    }
}

// egui-winit omits text for Ctrl/Cmd and non-printable keys. An immediately
// following Text event in those cases is the next edit, not part of the key.
pub(super) fn can_emit_text(key: Key, mods: Modifiers) -> bool {
    !(mods.ctrl || mods.command || mods.mac_cmd)
        && (matches!(key, Key::Space | Key::Minus | Key::Quote) || key.symbol_or_name().len() == 1)
}
