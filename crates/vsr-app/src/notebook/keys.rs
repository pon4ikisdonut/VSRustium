//! Notebook-only shortcuts, consumed before TextEdit or a focused button.
use egui::{Event, Key, Ui};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Run,
    ApplyNext,
    Previous,
    Next,
    CopyUp,
    CopyDown,
    Split,
    JoinPrevious,
    JoinNext,
}

pub(super) fn take(
    ui: &Ui,
    ready: bool,
    cell_actions: bool,
    source: bool,
    split_chord: &mut Option<f64>,
) -> Option<Action> {
    ui.input_mut(|input| {
        let mut action = None;
        let mut blocked =
            !(ready || cell_actions) || !input.focused || input.viewport().close_requested();
        let now = input.time;
        let mut chord = split_chord.take().filter(|deadline| *deadline >= now && source && ready);
        input.events.retain(|event| {
            let Event::Key { key, pressed: true, repeat, modifiers: m, physical_key } = event
            else {
                // Never race a draft mutation, pointer action or IME commit
                // against an execution request delivered in the same frame.
                blocked |= matches!(
                    event,
                    Event::PointerButton { .. }
                        | Event::Ime(_)
                        | Event::Paste(_)
                        | Event::Text(_)
                        | Event::Cut
                        | Event::WindowFocused(false)
                );
                return true;
            };
            let primary = m.ctrl || m.command || m.mac_cmd;
            // TextEdit otherwise consumes Ctrl+K as a delete-to-end command.
            if source && primary && !m.alt && !m.shift && *key == Key::K {
                blocked |= *repeat || action.is_some() || chord.is_some();
                chord = Some(now + 2.);
                return false;
            }
            let pending = chord.take().is_some();
            let split = pending
                && primary
                && !m.alt
                && m.shift
                && (*key == Key::Backslash
                    || *physical_key == Some(Key::Backslash)
                    || (*key == Key::Pipe && physical_key.is_none()));
            // An incomplete chord must never fall through to Run or Apply.
            if pending && !split {
                blocked = true;
                return !matches!(key, Key::Enter | Key::Escape);
            }
            let requested = match key {
                _ if split => Action::Split,
                // Keep AltGr combinations available for typing in source.
                Key::J if cell_actions && m.ctrl && m.alt && !m.mac_cmd => {
                    if m.shift {
                        Action::JoinPrevious
                    } else {
                        Action::JoinNext
                    }
                }
                Key::Enter if primary && !m.alt && !m.shift => Action::Run,
                Key::Enter if m.shift && !m.alt && !primary => Action::ApplyNext,
                Key::ArrowUp if m.alt && !primary && !m.shift => Action::Previous,
                Key::ArrowDown if m.alt && !primary && !m.shift => Action::Next,
                // Alt+Shift+arrows remain available to the source editor.
                Key::ArrowUp if cell_actions && m.alt && !primary && m.shift => Action::CopyUp,
                Key::ArrowDown if cell_actions && m.alt && !primary && m.shift => Action::CopyDown,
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
            *split_chord = chord;
            action
        }
    })
}
