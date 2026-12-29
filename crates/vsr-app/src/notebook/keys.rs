//! Notebook-only shortcuts, consumed before TextEdit or a focused button.
use egui::{Event, Key, Ui};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Run,
    ApplyNext,
    Previous,
    Next,
}

pub(super) fn take(ui: &Ui, ready: bool) -> Option<Action> {
    ui.input_mut(|input| {
        let mut action = None;
        let mut blocked = !ready || !input.focused || input.viewport().close_requested();
        input.events.retain(|event| {
            let Event::Key { key, pressed: true, repeat, modifiers: m, .. } = event else {
                // Never race a draft mutation, pointer action or IME commit
                // against an execution request delivered in the same frame.
                blocked |= matches!(
                    event,
                    Event::PointerButton { .. }
                        | Event::Ime(_)
                        | Event::Paste(_)
                        | Event::Text(_)
                        | Event::Cut
                );
                return true;
            };
            let primary = m.ctrl || m.command || m.mac_cmd;
            let requested = match key {
                Key::Enter if primary && !m.alt && !m.shift => Action::Run,
                Key::Enter if m.shift && !m.alt && !primary => Action::ApplyNext,
                Key::ArrowUp if m.alt && !primary && !m.shift => Action::Previous,
                Key::ArrowDown if m.alt && !primary && !m.shift => Action::Next,
                _ => {
                    blocked = true;
                    // A modified Enter must not activate a focused trust button.
                    return !(*key == Key::Enter
                        && ((!ready && *repeat) || primary || m.alt || m.shift));
                }
            };
            blocked |= *repeat || action.is_some();
            action = Some(requested);
            false
        });
        if blocked {
            None
        } else {
            action
        }
    })
}
