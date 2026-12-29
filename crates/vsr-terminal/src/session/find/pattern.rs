//! Search complete logical lines off the parser lock. One bounded worker per
//! Find bar is reused across edits. A revision owns its own reply channel.
use super::Point;
use regex::{Regex, RegexBuilder};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

const LINE_BYTES: usize = 8 * 1024;
const BATCH_BYTES: usize = 16 * 1024;
const UNAVAILABLE: &str = "Search unavailable";

type Hits = Vec<(Point, Point)>;
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Copy)]
struct Cell {
    line: usize,
    col: u16,
    end: u16,
}

#[derive(Default)]
struct Line {
    text: String,
    // Map UTF-8 bytes directly to cells, including combining marks and
    // both columns of wide characters.
    cells: Vec<Cell>,
}

#[derive(Default, PartialEq, Eq)]
struct Expression {
    base: String,
    word: bool,
}

impl Expression {
    fn compile(&self) -> std::result::Result<Regex, regex::Error> {
        let compile = |pattern: &str| {
            RegexBuilder::new(pattern)
                .case_insensitive(true)
                .size_limit(256 * 1024)
                .dfa_size_limit(256 * 1024)
                .nest_limit(32)
                .build()
        };
        // Validate independently. Unbalanced groups must not be able to
        // close and reopen the surrounding word-boundary group.
        let plain = compile(&self.base)?;
        if self.word {
            compile(&format!(r"\b(?:{})\b", self.base))
        } else {
            Ok(plain)
        }
    }
}

struct Job {
    expression: Arc<Expression>,
    lines: Vec<Line>,
    live: Weak<()>,
    reply: SyncSender<Result<Hits>>,
}

impl Job {
    fn scan(&self, regex: &Regex) -> Result<Hits> {
        let start = Instant::now();
        let mut hits = Vec::new();
        for line in &self.lines {
            // Iterating greedy alternatives can be quadratic. Check between
            // matches as well as lines, including zero-width matches.
            for hit in regex.find_iter(&line.text) {
                self.check(start)?;
                if hit.is_empty() {
                    continue;
                }
                let a = line.cells[hit.start()];
                let b = line.cells[hit.end() - 1];
                hits.push((Point { line: a.line, col: a.col }, Point { line: b.line, col: b.end }));
            }
            self.check(start)?;
        }
        Ok(hits)
    }

    fn check(&self, start: Instant) -> Result<()> {
        if self.live.strong_count() == 0 || start.elapsed() > Duration::from_millis(250) {
            return Err("Search timed out");
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Worker(Option<SyncSender<Job>>);

impl Worker {
    fn sender(&mut self) -> Result<&SyncSender<Job>> {
        if self.0.is_none() {
            let (tx, rx) = mpsc::sync_channel::<Job>(1);
            std::thread::Builder::new()
                .name("terminal-find".into())
                .spawn(move || {
                    let mut cached = None;
                    for job in rx {
                        if job.live.strong_count() == 0 {
                            continue;
                        }
                        if !matches!(&cached, Some((source, _)) if source == &job.expression) {
                            cached = Some((job.expression.clone(), job.expression.compile()));
                        }
                        let result = match &cached {
                            Some((_, Ok(regex))) => job.scan(regex),
                            _ => Err("Invalid regex"),
                        };
                        let _ = job.reply.send(result);
                    }
                })
                .map_err(|_| UNAVAILABLE)?;
            self.0 = Some(tx);
        }
        self.0.as_ref().ok_or(UNAVAILABLE)
    }
}

#[derive(Default)]
pub(super) struct Pattern {
    expression: Arc<Expression>,
    live: Arc<()>,
    waiting: Option<Receiver<Result<Hits>>>,
    submitted: bool,
    lines: Vec<Line>,
    bytes: usize,
    partial: Line,
    overflow: bool,
    pub(super) skipped: bool,
}

impl Pattern {
    pub(super) fn new(query: &str, word: bool, regex: bool) -> Self {
        let base = if regex { query.to_owned() } else { regex::escape(query) };
        Self { expression: Arc::new(Expression { base, word }), ..Self::default() }
    }

    pub(super) fn reset(&mut self) {
        *self = Self { expression: self.expression.clone(), ..Self::default() };
    }

    pub(super) fn full(&self) -> bool {
        self.bytes >= BATCH_BYTES
    }

    pub(super) fn push(&mut self, ch: char, line: usize, col: u16, end: u16) {
        if self.overflow {
            return;
        }
        if self.partial.text.len() + ch.len_utf8() > LINE_BYTES {
            self.overflow = true;
            self.skipped = true;
            self.partial = Line::default();
            return;
        }
        self.partial.text.push(ch);
        self.partial.cells.resize(self.partial.text.len(), Cell { line, col, end });
    }

    pub(super) fn end_line(&mut self) {
        if !self.partial.text.is_empty() {
            self.bytes += self.partial.text.len();
            self.lines.push(std::mem::take(&mut self.partial));
        }
        self.overflow = false;
    }

    pub(super) fn receive(&mut self) -> Result<Option<Hits>> {
        let Some(rx) = &self.waiting else { return Ok(Some(Vec::new())) };
        match rx.try_recv() {
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(UNAVAILABLE),
            Ok(result) => {
                self.waiting = None;
                result.map(Some)
            }
        }
    }

    pub(super) fn submit(&mut self, worker: &mut Worker) -> Result<bool> {
        if self.lines.is_empty() && self.submitted {
            return Ok(false);
        }
        let (reply, rx) = mpsc::sync_channel(1);
        let job = Job {
            expression: self.expression.clone(),
            live: Arc::downgrade(&self.live),
            lines: std::mem::take(&mut self.lines),
            reply,
        };
        match worker.sender()?.try_send(job) {
            Ok(()) => {
                self.waiting = Some(rx);
                self.bytes = 0;
                self.submitted = true;
            }
            // A cancelled revision still occupies the queue. Retry next frame.
            Err(TrySendError::Full(job)) => self.lines = job.lines,
            Err(TrySendError::Disconnected(_)) => return Err(UNAVAILABLE),
        }
        Ok(true)
    }
}
