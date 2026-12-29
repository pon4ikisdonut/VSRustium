//! Keep ANSI handling and regex work off the PTY reader thread. The reader
//! only appends a bounded prefix of the exact step's raw bytes.
use std::sync::{Arc, Mutex};
use vsr_terminal::TerminalSpawnOptions;
use vsr_workspace::task_matcher::MAX_LINE;

const MAX_OUTPUT: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Output {
    pub bytes: Vec<u8>,
    pub complete: bool,
    pub overflow: bool,
}

impl Output {
    pub fn observe(options: &mut TerminalSpawnOptions) -> Arc<Mutex<Self>> {
        let output = Arc::new(Mutex::new(Self::default()));
        let weak = Arc::downgrade(&output);
        options.output_tap = Some(Arc::new(move |chunk| {
            let Some(output) = weak.upgrade() else { return };
            let Ok(mut output) = output.lock() else { return };
            if let Some(chunk) = chunk {
                let count = chunk.len().min(MAX_OUTPUT - output.bytes.len());
                output.bytes.extend_from_slice(&chunk[..count]);
                output.overflow |= count != chunk.len();
            } else {
                output.complete = true;
            }
        }));
        output
    }

    /// Suppress incomplete lines at the byte limit. A PTY may stay open if
    /// another process inherits the slave after the approved child exits.
    pub fn lines(&self) -> impl Iterator<Item = String> + '_ {
        let end = if self.complete && !self.overflow {
            self.bytes.len()
        } else {
            self.bytes.iter().rposition(|&b| b == b'\n').map_or(0, |n| n + 1)
        };
        // A rejected or empty line is still a boundary between captures.
        // Do not join the surrounding records into a multiline diagnostic.
        self.bytes[..end]
            .split_inclusive(|b| *b == b'\n')
            .map(|raw| clean_line(raw.strip_suffix(b"\n").unwrap_or(raw)).unwrap_or_default())
    }
}

fn clean_line(raw: &[u8]) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_LINE * 2 {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len().min(MAX_LINE));
    let mut bytes = raw.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        match byte {
            // Keep the last version of a progress line and tolerate CR CR LF.
            b'\r' => {
                while bytes.next_if_eq(&b'\r').is_some() {}
                if bytes.peek().is_some() {
                    out.clear();
                }
            }
            0x1b => match bytes.next()? {
                b'[' => {
                    // CSI (style, erase, cursor and mode sequences).
                    bytes.find(|ch| (0x40..=0x7e).contains(ch))?;
                }
                b']' | b'P' | b'_' | b'^' => {
                    // Do not treat terminal title or hyperlink payloads as output.
                    loop {
                        match bytes.next()? {
                            7 => break,
                            0x1b if bytes.next_if_eq(&b'\\').is_some() => break,
                            _ => {}
                        }
                    }
                }
                _ => return None,
            },
            b'\t' | 0x20..=0x7e | 0x80..=0xff => out.push(byte),
            _ => return None,
        }
    }
    if out.is_empty() || out.len() > MAX_LINE {
        return None;
    }
    let line = String::from_utf8(out).ok()?;
    (!line.chars().any(|ch| ch.is_control() && ch != '\t'
        || matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')))
    .then_some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_preserve_utf8_strip_controls_and_never_reuse_truncated_tails() {
        let mut options = TerminalSpawnOptions::default();
        let output = Output::observe(&mut options);
        let tap = options.output_tap.take().unwrap();
        let line = "progress\r\u{1b}]0;not a diagnostic\u{7}\u{1b}[31mфайл.c\u{1b}[0m:2:4: warning: message\r\r\nnext";
        for byte in line.as_bytes() {
            tap(Some(std::slice::from_ref(byte)));
        }
        assert_eq!(
            output.lock().unwrap().lines().collect::<Vec<_>>(),
            ["файл.c:2:4: warning: message"]
        );
        tap(None);
        assert_eq!(output.lock().unwrap().lines().count(), 2);
        let mut limited = TerminalSpawnOptions::default();
        let raw = Output::observe(&mut limited);
        let tap = limited.output_tap.take().unwrap();
        tap(Some(b"valid\n"));
        tap(Some(&vec![b'x'; MAX_OUTPUT]));
        tap(None);
        let raw = raw.lock().unwrap();
        assert!(raw.overflow);
        assert_eq!(raw.bytes.len(), MAX_OUTPUT);
        assert_eq!(raw.lines().collect::<Vec<_>>(), ["valid"]);
        assert!(clean_line(b"\x1b]title:3:2: error: hiding").is_none());
        assert!(clean_line(b"nul\0path").is_none());
    }
}
