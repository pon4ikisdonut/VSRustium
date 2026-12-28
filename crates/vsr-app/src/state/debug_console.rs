//! All producers share one bounded history, including REPL and adapter errors.
use std::collections::VecDeque;

const MAX_LINES: usize = 10_000;
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugConsole {
    lines: VecDeque<String>,
    bytes: usize,
}

impl DebugConsole {
    pub fn push(&mut self, mut line: String) {
        if line.len() > MAX_LINE_BYTES {
            let end = line.floor_char_boundary(MAX_LINE_BYTES - '…'.len_utf8());
            line.truncate(end);
            line.push('…');
        }
        // Do not retain a large backing allocation after truncation.
        line.shrink_to_fit();
        while self.lines.len() >= MAX_LINES || self.bytes + line.len() > MAX_BYTES {
            self.bytes -= self.lines.pop_front().unwrap().len();
        }
        self.bytes += line.len();
        self.lines.push_back(line);
    }

    pub(super) fn append_output(&mut self, output: &str) {
        // Skip any prefix that cannot survive even in an empty console.
        let mut lines = output.lines().rev().take(MAX_LINES).collect::<Vec<_>>();
        while let Some(line) = lines.pop() {
            self.push(line.to_owned());
        }
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.bytes = 0;
    }

    #[cfg(test)]
    pub(crate) fn join(&self, separator: &str) -> String {
        self.lines.iter().map(String::as_str).collect::<Vec<_>>().join(separator)
    }
}

impl FromIterator<String> for DebugConsole {
    fn from_iter<T: IntoIterator<Item = String>>(iter: T) -> Self {
        let mut console = Self::default();
        for line in iter {
            console.push(line);
        }
        console
    }
}

// Read-only access for the virtualized console view. Mutations must account for bytes.
impl std::ops::Deref for DebugConsole {
    type Target = VecDeque<String>;

    fn deref(&self) -> &Self::Target {
        &self.lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noisy_output_keeps_only_the_latest_lines() {
        let mut console = DebugConsole::default();
        console.push("[event] started".into());
        console.append_output(&format!("first\r\n{}last\n", "middle\r\n".repeat(MAX_LINES)));
        assert_eq!(console.len(), MAX_LINES);
        assert_eq!(console.front().unwrap(), "middle");
        assert_eq!(console.back().unwrap(), "last");
        console.push("[error] recent".into());
        assert_eq!(console.len(), MAX_LINES);
        assert_eq!(console.back().unwrap(), "[error] recent");
    }

    #[test]
    fn oversized_entries_are_utf8_safe_and_evicted_by_bytes() {
        let mut console = DebugConsole::default();
        console.append_output(&"界".repeat(MAX_LINE_BYTES));
        assert!(console[0].ends_with('…'));
        assert!(console[0].len() <= MAX_LINE_BYTES);
        for _ in 0..MAX_BYTES / MAX_LINE_BYTES {
            console.push("x".repeat(MAX_LINE_BYTES));
        }
        assert_eq!(console.bytes, MAX_BYTES);
        assert_eq!(console.len(), MAX_BYTES / MAX_LINE_BYTES);
        console.clear();
        assert_eq!(console.bytes, 0);
        assert!(console.is_empty());
        console.append_output("fresh\n");
        assert_eq!(console.join("\n"), "fresh");
    }
}
