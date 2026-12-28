/// Modifier flags for encoding terminal key events into ANSI/VT escape sequences.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct TerminalKeyMods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl TerminalKeyMods {
    pub const NONE: Self = Self { ctrl: false, alt: false, shift: false };

    #[must_use]
    pub const fn new(ctrl: bool, alt: bool, shift: bool) -> Self {
        Self { ctrl, alt, shift }
    }

    #[must_use]
    pub const fn ctrl() -> Self {
        Self::new(true, false, false)
    }

    #[must_use]
    pub const fn alt() -> Self {
        Self::new(false, true, false)
    }

    #[must_use]
    pub const fn shift() -> Self {
        Self::new(false, false, true)
    }

    /// Returns the xterm CSI modifier parameter (`1 + shift(1) + alt(2) + ctrl(4)`),
    /// or `None` when no modifiers are pressed.
    #[must_use]
    const fn xterm_param(self) -> Option<u8> {
        let mut mask = 0u8;
        if self.shift {
            mask |= 1;
        }
        if self.alt {
            mask |= 2;
        }
        if self.ctrl {
            mask |= 4;
        }
        if mask == 0 {
            None
        } else {
            Some(1 + mask)
        }
    }
}

/// Logical key input understood by [`encode_key_event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerminalKey {
    Char(char),
    Enter,
    Backspace,
    Tab,
    BackTab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// Function key `F1`–`F12` (values outside `1..=12` produce no bytes).
    F(u8),
}

/// Encodes a logical terminal key press into xterm-compatible UTF-8 / ANSI / VT byte sequences.
///
/// Honors `app_cursor_mode` (`DECCKM`, `\x1b[?1h`) for unmodified arrows, `Home`, and `End`.
#[must_use]
pub fn encode_key_event(key: TerminalKey, mods: TerminalKeyMods, app_cursor_mode: bool) -> Vec<u8> {
    match key {
        TerminalKey::Char(ch) => encode_char(ch, mods),
        TerminalKey::Enter => {
            if mods.alt {
                vec![0x1b, b'\r']
            } else {
                vec![b'\r']
            }
        }
        TerminalKey::Backspace => {
            if mods.alt {
                vec![0x1b, 0x7f]
            } else if mods.ctrl {
                vec![0x08]
            } else {
                vec![0x7f]
            }
        }
        TerminalKey::Tab => {
            if mods.shift {
                b"\x1b[Z".to_vec()
            } else if mods.alt {
                vec![0x1b, b'\t']
            } else {
                vec![b'\t']
            }
        }
        TerminalKey::BackTab => b"\x1b[Z".to_vec(),
        TerminalKey::Escape => vec![0x1b],
        TerminalKey::Up => encode_cursor_key(b'A', mods, app_cursor_mode),
        TerminalKey::Down => encode_cursor_key(b'B', mods, app_cursor_mode),
        TerminalKey::Right => encode_cursor_key(b'C', mods, app_cursor_mode),
        TerminalKey::Left => encode_cursor_key(b'D', mods, app_cursor_mode),
        TerminalKey::Home => encode_cursor_key(b'H', mods, app_cursor_mode),
        TerminalKey::End => encode_cursor_key(b'F', mods, app_cursor_mode),
        TerminalKey::Insert => encode_tilde_key(2, mods),
        TerminalKey::Delete => encode_tilde_key(3, mods),
        TerminalKey::PageUp => encode_tilde_key(5, mods),
        TerminalKey::PageDown => encode_tilde_key(6, mods),
        TerminalKey::F(n) => encode_function_key(n, mods),
    }
}

/// Wraps pasted text in bracketed-paste markers (`\x1b[200~ ... \x1b[201~`) when `bracketed`
/// is enabled. Embedded closing markers (`\x1b[201~`) are stripped in bracketed mode so pasted
/// text cannot prematurely terminate the paste sequence.
#[must_use]
pub fn wrap_paste(text: &str, bracketed: bool) -> Vec<u8> {
    if !bracketed {
        return text.as_bytes().to_vec();
    }
    const START: &[u8] = b"\x1b[200~";
    const END: &[u8] = b"\x1b[201~";
    let mut out = Vec::with_capacity(text.len() + START.len() + END.len());
    out.extend_from_slice(START);
    for &byte in text.as_bytes() {
        out.push(byte);
        // Check each appended byte so removing a marker cannot create a new one.
        if byte == b'~' && out[START.len()..].ends_with(END) {
            out.truncate(out.len() - END.len());
        }
    }
    out.extend_from_slice(END);
    out
}

fn encode_char(ch: char, mods: TerminalKeyMods) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    if mods.alt {
        out.push(0x1b);
    }

    if mods.ctrl {
        if let Some(ctrl_byte) = encode_ctrl_char(ch) {
            out.push(ctrl_byte);
            return out;
        }
    }

    let mut utf8 = [0u8; 4];
    out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
    out
}

const fn encode_ctrl_char(ch: char) -> Option<u8> {
    match ch {
        '@' | ' ' | '2' => Some(0x00),
        'a'..='z' => Some((ch as u8) - b'a' + 1),
        'A'..='Z' => Some((ch as u8) - b'A' + 1),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '/' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

fn encode_cursor_key(final_byte: u8, mods: TerminalKeyMods, app_cursor_mode: bool) -> Vec<u8> {
    if let Some(param) = mods.xterm_param() {
        return format!("\x1b[1;{param}{}", char::from(final_byte)).into_bytes();
    }
    let intro = if app_cursor_mode { b'O' } else { b'[' };
    vec![0x1b, intro, final_byte]
}

fn encode_tilde_key(code: u8, mods: TerminalKeyMods) -> Vec<u8> {
    if let Some(param) = mods.xterm_param() {
        format!("\x1b[{code};{param}~").into_bytes()
    } else {
        format!("\x1b[{code}~").into_bytes()
    }
}

fn encode_function_key(n: u8, mods: TerminalKeyMods) -> Vec<u8> {
    match n {
        1..=4 => {
            let final_byte = match n {
                1 => b'P',
                2 => b'Q',
                3 => b'R',
                _ => b'S',
            };
            if let Some(param) = mods.xterm_param() {
                format!("\x1b[1;{param}{}", char::from(final_byte)).into_bytes()
            } else {
                vec![0x1b, b'O', final_byte]
            }
        }
        5..=12 => {
            let code = match n {
                5 => 15,
                6 => 17,
                7 => 18,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                _ => 24,
            };
            encode_tilde_key(code, mods)
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_printable_ctrl_and_alt_chars() {
        assert_eq!(encode_key_event(TerminalKey::Char('a'), TerminalKeyMods::NONE, false), b"a");
        assert_eq!(
            encode_key_event(TerminalKey::Char('é'), TerminalKeyMods::NONE, false),
            "é".as_bytes()
        );
        assert_eq!(
            encode_key_event(TerminalKey::Char('c'), TerminalKeyMods::ctrl(), false),
            [0x03]
        );
        assert_eq!(
            encode_key_event(TerminalKey::Char('Z'), TerminalKeyMods::ctrl(), false),
            [0x1a]
        );
        assert_eq!(
            encode_key_event(TerminalKey::Char(' '), TerminalKeyMods::ctrl(), false),
            [0x00]
        );
        assert_eq!(
            encode_key_event(TerminalKey::Char('b'), TerminalKeyMods::alt(), false),
            b"\x1bb"
        );
        assert_eq!(
            encode_key_event(
                TerminalKey::Char('c'),
                TerminalKeyMods::new(true, true, false),
                false
            ),
            [0x1b, 0x03]
        );
    }

    #[test]
    fn encodes_arrows_and_nav_in_normal_and_app_cursor_modes() {
        assert_eq!(encode_key_event(TerminalKey::Up, TerminalKeyMods::NONE, false), b"\x1b[A");
        assert_eq!(encode_key_event(TerminalKey::Up, TerminalKeyMods::NONE, true), b"\x1bOA");
        assert_eq!(encode_key_event(TerminalKey::Home, TerminalKeyMods::NONE, false), b"\x1b[H");
        assert_eq!(encode_key_event(TerminalKey::Home, TerminalKeyMods::NONE, true), b"\x1bOH");
        assert_eq!(encode_key_event(TerminalKey::End, TerminalKeyMods::NONE, true), b"\x1bOF");
        assert_eq!(
            encode_key_event(TerminalKey::Left, TerminalKeyMods::ctrl(), true),
            b"\x1b[1;5D"
        );
        assert_eq!(
            encode_key_event(TerminalKey::Right, TerminalKeyMods::shift(), false),
            b"\x1b[1;2C"
        );
        assert_eq!(encode_key_event(TerminalKey::Tab, TerminalKeyMods::shift(), false), b"\x1b[Z");
        assert_eq!(encode_key_event(TerminalKey::BackTab, TerminalKeyMods::NONE, false), b"\x1b[Z");
        assert_eq!(encode_key_event(TerminalKey::Enter, TerminalKeyMods::NONE, false), b"\r");
        assert_eq!(encode_key_event(TerminalKey::Backspace, TerminalKeyMods::NONE, false), [0x7f]);
        assert_eq!(encode_key_event(TerminalKey::Escape, TerminalKeyMods::NONE, false), [0x1b]);
    }

    #[test]
    fn encodes_paging_editing_and_function_keys() {
        assert_eq!(encode_key_event(TerminalKey::Insert, TerminalKeyMods::NONE, false), b"\x1b[2~");
        assert_eq!(encode_key_event(TerminalKey::Delete, TerminalKeyMods::NONE, false), b"\x1b[3~");
        assert_eq!(encode_key_event(TerminalKey::PageUp, TerminalKeyMods::NONE, false), b"\x1b[5~");
        assert_eq!(
            encode_key_event(TerminalKey::PageDown, TerminalKeyMods::shift(), false),
            b"\x1b[6;2~"
        );
        assert_eq!(encode_key_event(TerminalKey::F(1), TerminalKeyMods::NONE, false), b"\x1bOP");
        assert_eq!(
            encode_key_event(TerminalKey::F(4), TerminalKeyMods::ctrl(), false),
            b"\x1b[1;5S"
        );
        assert_eq!(encode_key_event(TerminalKey::F(5), TerminalKeyMods::NONE, false), b"\x1b[15~");
        assert_eq!(encode_key_event(TerminalKey::F(12), TerminalKeyMods::NONE, false), b"\x1b[24~");
        assert!(encode_key_event(TerminalKey::F(13), TerminalKeyMods::NONE, false).is_empty());
    }

    #[test]
    fn wraps_and_sanitizes_bracketed_paste() {
        assert_eq!(wrap_paste("echo hi", false), b"echo hi");
        assert_eq!(wrap_paste("echo hi", true), b"\x1b[200~echo hi\x1b[201~");
        assert_eq!(wrap_paste("a\x1b[201~b", true), b"\x1b[200~ab\x1b[201~");
    }
}
