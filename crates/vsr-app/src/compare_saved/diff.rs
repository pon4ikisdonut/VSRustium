//! Compare the captured editor text exactly, before any save-time cleanup.
use crate::file_access::{open_regular, verify_file};
use anyhow::{ensure, Context, Result};
use std::io::{Read, Seek};
use std::ops::Range;
use std::path::Path;
use vsr_editor::{EncodingInfo, TextBuffer};
use vsr_workspace::FileSnapshot;

pub(super) const MAX_BYTES: usize = 1024 * 1024;
const MAX_LINES: usize = 20_000;
const MAX_LINE_BYTES: usize = 4096;
const MAX_CELLS: usize = 1024 * 1024;

pub(super) struct Text {
    text: String,
    offsets: Vec<usize>,
    pub encoding: EncodingInfo,
}

impl Text {
    fn new(text: String, encoding: EncodingInfo) -> Result<Self> {
        ensure!(text.len() <= MAX_BYTES, "Comparison supports up to 1 MiB per side.");
        ensure!(!text.contains('\0'), "Cannot compare binary files.");
        // Keep terminators in the line identity. A final newline, a blank
        // line and a missing final newline are three different cases.
        let mut offsets = vec![0];
        let mut chars = text.char_indices().peekable();
        while let Some((index, c)) = chars.next() {
            if c == '\r' && chars.peek().is_some_and(|(_, next)| *next == '\n') {
                continue;
            }
            if matches!(c, '\r' | '\n' | '\x0b' | '\x0c' | '\u{85}' | '\u{2028}' | '\u{2029}') {
                ensure!(
                    offsets.len() <= MAX_LINES,
                    "Comparison supports up to 20,000 lines per side."
                );
                offsets.push(index + c.len_utf8());
            }
        }
        if offsets.last() != Some(&text.len()) {
            offsets.push(text.len());
        }
        ensure!(offsets.len() <= MAX_LINES + 1, "Comparison supports up to 20,000 lines per side.");
        ensure!(
            offsets.windows(2).all(|w| w[1] - w[0] <= MAX_LINE_BYTES),
            "Comparison supports lines up to 4 KiB."
        );
        Ok(Self { text, offsets, encoding })
    }

    fn len(&self) -> usize {
        self.offsets.len() - 1
    }

    fn line(&self, n: usize) -> &str {
        &self.text[self.offsets[n]..self.offsets[n + 1]]
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Change {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

pub(super) struct Diff {
    pub disk: Text,
    pub buffer: Text,
    pub changes: Vec<Change>,
    pub max_rows: usize,
    pub external: bool,
    pub approximate: bool,
}

impl Diff {
    pub(super) fn snapshots(before: &[u8], after: &[u8]) -> Result<Self> {
        Ok(Self::new(decode(before)?, decode(after)?, false))
    }

    fn new(disk: Text, buffer: Text, external: bool) -> Self {
        let mut changes = Vec::new();
        let approximate = crate::line_diff::align(
            0..disk.len(),
            0..buffer.len(),
            |i| disk.line(i),
            |i| buffer.line(i),
            MAX_CELLS,
            |old, new, changed| {
                if changed && (!old.is_empty() || !new.is_empty()) {
                    changes.push(Change { old, new });
                }
            },
        );
        let mut diff = Self { disk, buffer, changes, external, approximate, max_rows: 0 };
        // Include context in the height once, off the UI thread.
        diff.max_rows = (0..diff.changes.len()).map(|i| diff.rows(i).len()).max().unwrap_or(0);
        diff
    }

    /// Two unchanged context lines on each side, without including
    /// changes that belong to a different navigation target.
    pub fn rows(&self, index: usize) -> Rows<'_> {
        let change = &self.changes[index];
        let previous = index.checked_sub(1).map_or(0, |i| self.changes[i].old.end);
        let next = self.changes.get(index + 1).map_or(self.disk.len(), |c| c.old.start);
        Rows {
            diff: self,
            change,
            before: (change.old.start - previous).min(2),
            after: (next - change.old.end).min(2),
        }
    }
}

pub(super) struct Rows<'a> {
    diff: &'a Diff,
    change: &'a Change,
    before: usize,
    after: usize,
}

impl Rows<'_> {
    pub fn len(&self) -> usize {
        self.before + self.change.old.len() + self.change.new.len() + self.after
    }

    pub fn row(&self, index: usize) -> (Option<usize>, Option<usize>, &str) {
        let Change { old, new } = self.change;
        if index < self.before {
            let n = self.before - index;
            return (Some(old.start - n), Some(new.start - n), self.diff.disk.line(old.start - n));
        }
        let index = index - self.before;
        if index < old.len() {
            return (Some(old.start + index), None, self.diff.disk.line(old.start + index));
        }
        let index = index - old.len();
        if index < new.len() {
            return (None, Some(new.start + index), self.diff.buffer.line(new.start + index));
        }
        let n = index - new.len();
        (Some(old.end + n), Some(new.end + n), self.diff.disk.line(old.end + n))
    }
}

fn decode(bytes: &[u8]) -> Result<Text> {
    ensure!(bytes.len() <= MAX_BYTES, "Comparison supports up to 1 MiB per side.");
    let text = std::str::from_utf8(bytes).context("The comparison source is not valid UTF-8")?;
    let (text, source_encoding) = match text.strip_prefix('\u{feff}') {
        Some(body) => (body, EncodingInfo::Utf8Bom),
        None => (text, EncodingInfo::Utf8),
    };
    Text::new(text.to_owned(), source_encoding)
}

pub(super) fn compare(
    bytes: &[u8],
    buffer: TextBuffer,
    encoding: EncodingInfo,
    external: bool,
) -> Result<Diff> {
    Ok(Diff::new(decode(bytes)?, Text::new(buffer.text(), encoding)?, external))
}

pub(super) fn load(
    path: &Path,
    baseline: FileSnapshot,
    buffer: TextBuffer,
    encoding: EncodingInfo,
) -> Result<Diff> {
    let before = path.symlink_metadata().context("Cannot read the saved file")?;
    ensure!(crate::file_access::regular(&before, false), "Expected a regular saved file.");
    ensure!(before.len() <= MAX_BYTES as u64, "Comparison supports files up to 1 MiB.");
    ensure!(path.canonicalize()? == path, "The file path changed.");
    let mut file = open_regular(path)?;
    verify_file(path, &before, &file)?;
    let mut bytes = Vec::new();
    (&file).take(before.len() + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == before.len(), "The file changed while reading.");
    // A timestamp-only touch isn't a content change.
    let snapshot = FileSnapshot::from_bytes(&bytes, 0);
    let diff = compare(
        &bytes,
        buffer,
        encoding,
        baseline.size != snapshot.size || baseline.fnv1a_hash != snapshot.fnv1a_hash,
    )?;
    // Catch same-size rewrites even on coarse timestamp filesystems, and
    // verify the path still names this handle after computing the diff.
    file.rewind()?;
    let mut check = Vec::new();
    (&file).take(before.len() + 1).read_to_end(&mut check)?;
    ensure!(check == bytes, "The file changed during comparison. Refresh to try again.");
    verify_file(path, &before, &file)?;
    Ok(diff)
}
