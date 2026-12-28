//! Parse only standard, column-zero Git markers. Store line offsets rather
//! than copies of each side. Offsets refer to the original UTF-8 bytes.
use std::{collections::HashMap, ops::Range};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Current,
    Incoming,
    Base,
}

impl Side {
    pub fn name(self) -> &'static str {
        match self {
            Self::Current => "Current",
            Self::Incoming => "Incoming",
            Self::Base => "Base",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Hunk {
    pub head: usize,
    pub base: Option<usize>,
    divider: usize,
    base_end: usize,
    pub tail: usize,
}

impl Hunk {
    pub fn lines(self, side: Side) -> Range<usize> {
        match side {
            Side::Current => self.head + 1..self.base.unwrap_or(self.divider).min(self.divider),
            Side::Incoming => self.divider + 1..self.tail,
            Side::Base => self.base.map_or(self.divider, |n| n + 1)..self.base_end,
        }
    }

    pub fn label(self, source: &Source, side: Side) -> &str {
        let line = match side {
            Side::Current => self.head,
            Side::Incoming => self.tail,
            Side::Base => match self.base {
                Some(n) => n,
                None => return "",
            },
        };
        source.line(line)[7..].trim()
    }
}

#[derive(Default)]
pub(super) struct Lines {
    starts: Vec<usize>,
    jumps: HashMap<usize, Vec<(usize, usize)>>,
    pub columns: usize,
    pub document_lines: usize,
}

impl Lines {
    pub fn index(text: &str, start: usize) -> Self {
        let mut starts = vec![start];
        let mut jumps = HashMap::new();
        let mut columns = 0;
        let mut offset = start;
        for line in text[start..].split_inclusive('\n') {
            if line.len() > 2048 {
                // Sparse (display column, UTF-8 byte) offsets bound the work
                // to reach a horizontally scrolled section of a long line.
                let mut points = Vec::new();
                let mut column = 0;
                let mut next = 512;
                for (byte, ch) in line.trim_end_matches(['\r', '\n']).char_indices() {
                    if column >= next {
                        points.push((column, byte));
                        next = column + 512;
                    }
                    column += if ch == '\t' { 4 } else { 1 };
                }
                jumps.insert(starts.len() - 1, points);
            }
            offset += line.len();
            starts.push(offset);
            // A conservative horizontal extent, including non-ASCII glyphs.
            columns = columns.max(line.len() + 3 * line.matches('\t').count());
        }
        Self { document_lines: starts.len() - 1, starts, jumps, columns }
    }

    pub fn len(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }

    pub fn line<'a>(&self, text: &'a str, i: usize) -> &'a str {
        text[self.starts[i]..self.starts[i + 1]].trim_end_matches(['\r', '\n'])
    }

    pub fn visible(&self, text: &str, row: usize, mut offset: usize, count: usize) -> String {
        let mut line = self.line(text, row);
        if let Some(points) = self.jumps.get(&row) {
            let end = points.partition_point(|&(column, _)| column <= offset);
            if let Some(&(column, byte)) = points[..end].last() {
                line = &line[byte..];
                offset -= column;
            }
        }
        line.chars()
            .flat_map(|ch| {
                if ch == '\t' {
                    std::iter::repeat_n(' ', 4)
                } else {
                    std::iter::repeat_n(ch, 1)
                }
            })
            .skip(offset)
            .take(count)
            .collect()
    }
}

pub(super) struct Source {
    pub text: String,
    pub rows: Lines,
    pub hunks: Vec<Hunk>,
    pub problem: Option<usize>,
}

enum Marker {
    Head,
    Base,
    Divider,
    Tail,
    Unknown,
}

fn marker(line: &str) -> Option<Marker> {
    let trimmed = line.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let first = *trimmed.as_bytes().first()?;
    if !matches!(first, b'<' | b'|' | b'=' | b'>') {
        return None;
    }
    let size = trimmed.bytes().take_while(|&b| b == first).count();
    let rest = &trimmed[size..];
    if size < 4 || (size < 7 && !rest.is_empty() && !rest.starts_with(char::is_whitespace)) {
        return None;
    }
    if line != trimmed || size != 7 || !(rest.trim().is_empty() || rest.starts_with(' ')) {
        return Some(Marker::Unknown);
    }
    Some(match first {
        b'<' => Marker::Head,
        b'|' => Marker::Base,
        b'=' if rest.trim().is_empty() => Marker::Divider,
        b'>' => Marker::Tail,
        _ => Marker::Unknown,
    })
}

pub(super) fn has_marker(text: &str) -> bool {
    text.split(['\n', '\r']).any(|line| marker(line).is_some())
}

impl Source {
    pub fn new(text: String) -> Self {
        let bom = if text.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
        let rows = Lines::index(&text, bom);
        let mut source = Self { text, rows, hunks: Vec::new(), problem: None };
        if let Err(line) = source.scan() {
            // Never offer a partial merge for a malformed file.
            source.problem = Some(line + 1);
            source.hunks.clear();
        }
        source
    }

    pub fn line(&self, i: usize) -> &str {
        self.rows.line(&self.text, i)
    }

    pub fn slice(&self, lines: Range<usize>) -> &str {
        &self.text[self.rows.starts[lines.start]..self.rows.starts[lines.end]]
    }

    pub fn original(&self) -> &str {
        &self.text[..self.rows.starts[self.rows.document_lines]]
    }

    /// Keep synthetic rows after every real row. Byte offsets, marker positions
    /// and adjacent context must stay identical to the document on disk.
    pub fn add_index_rows(&mut self, oid: &str, values: &[String]) -> bool {
        if self.hunks.len() != values.len()
            || self.problem.is_some()
            || self.rows.len() != self.rows.document_lines
            || self.hunks.iter().any(|h| h.base.is_some())
        {
            return false;
        }
        let start = self.text.len();
        let mut line = self.rows.document_lines;
        for (hunk, value) in self.hunks.iter_mut().zip(values) {
            hunk.base = Some(line);
            self.text.push_str("||||||| index ");
            self.text.push_str(oid);
            self.text.push('\n');
            self.text.push_str(value);
            line += 1 + value.lines().count();
            hunk.base_end = line;
        }
        let more = Lines::index(&self.text, start);
        let offset = self.rows.document_lines;
        self.rows.starts.extend(more.starts.into_iter().skip(1));
        self.rows.jumps.extend(more.jumps.into_iter().map(|(i, jumps)| (i + offset, jumps)));
        self.rows.columns = self.rows.columns.max(more.columns);
        debug_assert_eq!(line, self.rows.len());
        true
    }

    pub fn start(&self, hunk: Hunk) -> usize {
        self.rows.starts[hunk.head]
    }

    fn scan(&mut self) -> Result<(), usize> {
        let mut head = None;
        let mut base = None;
        let mut divider = None;
        for line in 0..self.rows.len() {
            let row = self.line(line);
            if row.contains('\r') && has_marker(row) {
                return Err(line);
            }
            match marker(row) {
                None => {}
                // A Setext heading can have a line of equals signs. A
                // standard seven-character divider remains ambiguous.
                Some(Marker::Unknown)
                    if head.is_none()
                        && row.trim().len() != 7
                        && row.trim().bytes().all(|c| c == b'=') => {}
                Some(Marker::Head) if head.is_none() => head = Some(line),
                Some(Marker::Base) if head.is_some() && base.is_none() && divider.is_none() => {
                    base = Some(line);
                }
                Some(Marker::Divider) if head.is_some() && divider.is_none() => {
                    divider = Some(line)
                }
                Some(Marker::Tail) => self.hunks.push(Hunk {
                    head: head.take().ok_or(line)?,
                    base: base.take(),
                    base_end: divider.ok_or(line)?,
                    divider: divider.take().ok_or(line)?,
                    tail: line,
                }),
                _ => return Err(line),
            }
        }
        if let Some(line) = head {
            return Err(line);
        }
        Ok(())
    }
}
