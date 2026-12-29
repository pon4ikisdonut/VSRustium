//! egui-winit replaces the press of Ctrl+C, Windows Ctrl+Insert and
//! dedicated Copy keys with the same event. Only the release identifies C.
use egui::{Context, Event, Id, Key, Modifiers};
use vsr_terminal::TerminalId;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Forward,
    Copy { clear: bool },
    Interrupt,
    Ignore,
}

impl Action {
    pub(super) fn bytes(self, event: &Event, app_cursor: bool) -> Option<Vec<u8>> {
        match self {
            Self::Interrupt => Some(vec![0x03]),
            Self::Forward => super::encode_terminal_event(event, app_cursor),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Platform {
    Windows,
    Mac,
    Other,
}

#[derive(Clone, Copy)]
pub(super) struct Shortcut {
    platform: Platform,
    terminal: TerminalId,
    pass: u64,
    last_copy: f64,
    release: Option<Action>,
}

fn slot() -> Id {
    Id::new("terminal-copy-press")
}

impl Shortcut {
    pub(super) fn begin(ctx: &Context, terminal: TerminalId) -> Self {
        let platform = if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::Mac
        } else {
            Platform::Other
        };
        let pass = ctx.cumulative_pass_nr();
        let (now, untouched, pressed) = ctx.input(|i| {
            (i.time, i.raw.events.len() == i.events.len(), i.events.contains(&Event::Copy))
        });
        // A missing pass means the terminal was hidden or lost input focus.
        // A shortcut already consumed by another widget breaks the pair too.
        let mut current = ctx
            .data_mut(|d| d.remove_temp::<Option<Self>>(slot()).flatten())
            .filter(|s| {
                untouched
                    && s.terminal == terminal
                    && s.pass + 1 == pass
                    && (0.0..=2.0).contains(&(now - s.last_copy))
            })
            .unwrap_or(Self { platform, terminal, pass, last_copy: now, release: None });
        current.pass = pass;
        if pressed {
            current.last_copy = now;
        }
        current
    }

    pub(super) fn finish(self, ctx: &Context) {
        if self.release.is_some() {
            ctx.data_mut(|d| d.insert_temp(slot(), Some(self)));
        }
    }

    pub(super) fn route(&mut self, event: &Event, frame: Modifiers, selected: bool) -> Action {
        let copy = Action::Copy { clear: false };
        let ctrl_c = |m: Modifiers| m.ctrl && !m.mac_cmd && !m.shift && !m.alt;
        let primary = if self.platform == Platform::Windows && selected {
            Action::Copy { clear: true }
        } else {
            Action::Interrupt
        };
        let pending = self.release.take();
        match event {
            Event::Copy if self.platform != Platform::Mac && ctrl_c(frame) => {
                // Remember an already-copied selection across auto-repeat.
                // Clearing it must not turn a held Ctrl+C into an interrupt.
                if primary != Action::Interrupt {
                    self.release = Some(Action::Ignore);
                    return primary;
                }
                self.release = pending.or(Some(Action::Interrupt));
                Action::Ignore
            }
            Event::Key { key: Key::C, pressed: false, .. } => {
                // Ctrl can be released first. Trust the original press only.
                pending.unwrap_or(Action::Ignore)
            }
            Event::PointerMoved(_) | Event::MouseMoved(_) => {
                self.release = pending;
                Action::Forward
            }
            Event::Copy | Event::Key { key: Key::Copy, pressed: true, .. } => copy,
            Event::Key { key: Key::Copy, pressed: false, .. } if pending.is_some() => copy,
            Event::Key { key: Key::Insert, pressed: true, modifiers, .. }
                if self.platform == Platform::Windows && modifiers.ctrl =>
            {
                copy
            }
            Event::Key { key: Key::C, modifiers, pressed: true, repeat, .. }
                if modifiers.ctrl || modifiers.command || modifiers.mac_cmd =>
            {
                if *repeat || modifiers.alt {
                    Action::Ignore
                } else if ctrl_c(*modifiers) {
                    primary
                } else {
                    copy
                }
            }
            _ => Action::Forward,
        }
    }
}
