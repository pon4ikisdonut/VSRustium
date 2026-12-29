//! Line coverage snapshots. Imports stay read-only and independent of test execution.
mod editor;
mod selection;
use super::{Source, VsrAppState};
use crate::file_access::verify_file;
use anyhow::{bail, ensure, Context as _, Result};
pub(super) use editor::Stamp;
pub(crate) use editor::{editor_coverage, visit_missed};
use egui::{Button, Context, ScrollArea, Ui};
pub(super) use selection::{eligible, NodeSource, Selection};
use std::{
    cmp::Reverse,
    collections::BTreeMap,
    fs::{File, Metadata},
    io::Read,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use tokio::sync::oneshot;

const DEFAULT_REPORT: &str = "coverage/lcov.info";
pub(super) const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PATH: usize = 4096;
const MAX_RECORDS: usize = 8192;
const MAX_ENTRIES: usize = 500_000;

#[derive(Debug)]
struct FileCoverage {
    relative: PathBuf,
    total: usize,
    missed: Vec<usize>,
    covered: Vec<usize>,
    stamp: Option<Stamp>,
}

#[derive(Debug)]
pub(super) struct Report {
    name: PathBuf,
    files: Vec<Arc<FileCoverage>>,
    by_missed: Vec<usize>,
    by_rate: Vec<usize>,
    total: usize,
    missed: usize,
    complete: usize,
    unmeasured: usize,
}

// Reject absolute paths outside the root before touching them. On Windows the
// canonical workspace uses a verbatim prefix, but LCOV usually stores drive paths.
pub(super) fn local_file(root: &Path, path: &Path) -> Result<PathBuf> {
    Ok(inspect_local(root, path)?.0)
}

pub(super) fn inspect_local(root: &Path, path: &Path) -> Result<(PathBuf, Metadata)> {
    ensure!(path.as_os_str().len() <= MAX_PATH, "Path is too long");
    let relative = if path.is_absolute() {
        #[cfg(windows)]
        let (root_path, input) = {
            use crate::tasks::variables::command_path;
            (
                PathBuf::from(command_path(root).map_err(anyhow::Error::msg)?.as_ref()),
                PathBuf::from(command_path(path).map_err(anyhow::Error::msg)?.as_ref()),
            )
        };
        #[cfg(not(windows))]
        let (root_path, input) = (root, path);
        input.strip_prefix(root_path).context("File outside the active folder")?.to_owned()
    } else {
        path.to_owned()
    };
    let mut file = root.to_owned();
    let mut last = None;
    for (depth, part) in relative.components().enumerate() {
        ensure!(depth < 64, "Path is too deep");
        let name = match part {
            Component::Normal(name) => name,
            Component::CurDir => continue,
            _ => bail!("Expected a file inside the active folder"),
        };
        #[cfg(windows)]
        ensure!(!name.to_string_lossy().contains(':'), "Unexpected Windows stream");
        file.push(name);
        let metadata = file.symlink_metadata().context("Missing report or source file")?;
        ensure!(!metadata.is_symlink(), "Symbolic links are not supported");
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(metadata.file_attributes() & 0x400 == 0, "Unexpected reparse point");
        }
        last = Some(metadata);
    }
    let before = last.context("Expected a file name")?;
    let resolved = file.canonicalize()?;
    ensure!(
        resolved.starts_with(root) && before.is_file() && resolved.is_file(),
        "Expected a local regular file"
    );
    Ok((resolved, before))
}

fn open_checked(path: &Path, before: &Metadata) -> Result<File> {
    let file = crate::file_access::open_regular(path)?;
    verify_file(path, before, &file)?;
    Ok(file)
}

pub(super) fn read_checked(
    path: &Path,
    before: &Metadata,
    limit: u64,
    message: &'static str,
) -> Result<Vec<u8>> {
    ensure!(before.len() <= limit, message);
    let file = open_checked(path, before)?;
    let mut bytes = Vec::new();
    (&file).take(before.len() + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == before.len(), "File changed while reading");
    verify_file(path, before, &file)?;
    Ok(bytes)
}

fn read(root: &Path, path: &Path, cancelled: impl Fn() -> bool) -> Result<Report> {
    ensure!(root.canonicalize()? == root, "Active folder changed");
    let (path, before) = inspect_local(root, path)?;
    let bytes = read_checked(&path, &before, MAX_BYTES, "LCOV report exceeds 16 MiB")?;
    let text = std::str::from_utf8(&bytes).context("Expected UTF-8 LCOV")?;
    let name = path.strip_prefix(root)?.to_owned();
    parse_at(root, name, text.trim_start_matches('\u{feff}'), cancelled, before.modified().ok())
}

#[derive(Default)]
struct Record {
    source: PathBuf,
    lines: BTreeMap<usize, bool>,
    found: Option<usize>,
    hit: Option<usize>,
}

fn number(value: &str) -> Result<u64> {
    ensure!(value.bytes().all(|b| b.is_ascii_digit()), "Expected a non-negative integer");
    value.parse().context("Invalid LCOV number")
}

impl Record {
    fn field(&mut self, tag: &str, data: &str) -> Result<()> {
        match tag {
            "DA" => {
                let mut fields = data.split(',');
                let line = number(fields.next().unwrap_or_default())?;
                ensure!((1..=i32::MAX as u64).contains(&line), "Invalid source line number");
                let hit = number(fields.next().context("Missing execution count")?)? > 0;
                // The optional line checksum is opaque. A repeated line across
                // tests is covered if at least one test executed it.
                if let Some(checksum) = fields.next() {
                    ensure!(!checksum.is_empty() && fields.next().is_none(), "Invalid DA record");
                }
                *self.lines.entry(line as usize).or_default() |= hit;
            }
            "LF" | "LH" => {
                let slot = if tag == "LF" { &mut self.found } else { &mut self.hit };
                ensure!(slot.is_none(), "Duplicate {tag} counter");
                *slot = Some(number(data)?.try_into()?);
            }
            // Function and branch coverage are independent of line coverage.
            "VER" | "FN" | "FNDA" | "FNL" | "FNA" | "FNF" | "FNH" | "BRDA" | "BRF" | "BRH"
            | "MCDC" | "MCDCF" | "MCDCH" => {}
            _ => bail!("Unknown LCOV field"),
        }
        Ok(())
    }

    fn merge(self, files: &mut BTreeMap<PathBuf, BTreeMap<usize, bool>>) -> Result<()> {
        ensure!(self.found.is_none_or(|n| n == self.lines.len()), "LF disagrees with line data");
        ensure!(
            self.hit.is_none_or(|n| n == self.lines.values().filter(|&&hit| hit).count()),
            "LH disagrees with line data"
        );
        let lines = files.entry(self.source).or_default();
        for (line, hit) in self.lines {
            *lines.entry(line).or_default() |= hit;
        }
        Ok(())
    }
}

pub(super) fn parse(
    root: &Path,
    name: PathBuf,
    text: &str,
    cancelled: impl Fn() -> bool,
) -> Result<Report> {
    parse_at(root, name, text, cancelled, None)
}

fn parse_at(
    root: &Path,
    name: PathBuf,
    text: &str,
    cancelled: impl Fn() -> bool,
    report_time: Option<std::time::SystemTime>,
) -> Result<Report> {
    ensure!(text.len() as u64 <= MAX_BYTES, "LCOV report exceeds 16 MiB");
    let mut data = BTreeMap::new();
    let mut stamps = BTreeMap::new();
    let mut current: Option<Record> = None;
    let (mut records, mut entries) = (0, 0);
    for (index, line) in text.lines().enumerate() {
        let row = index + 1;
        ensure!(line.len() <= 65_536, "LCOV field too long at row {row}");
        if index % 1024 == 0 && cancelled() {
            bail!("Import cancelled");
        }
        if line.is_empty() {
            continue;
        }
        if line == "end_of_record" {
            let record = current.take().context("Unexpected end_of_record")?;
            record.merge(&mut data).with_context(|| format!("LCOV row {row}"))?;
            continue;
        }
        let (tag, value) =
            line.split_once(':').with_context(|| format!("Invalid LCOV row {row}"))?;
        match tag {
            "TN" if current.is_none() => {}
            "SF" => {
                ensure!(current.is_none(), "Unterminated record before row {row}");
                records += 1;
                ensure!(records <= MAX_RECORDS, "Too many LCOV source records");
                ensure!(!value.chars().any(char::is_control), "Invalid source path at row {row}");
                let (path, metadata) = inspect_local(root, Path::new(value))
                    .with_context(|| format!("Invalid source at row {row}"))?;
                let source = path.strip_prefix(root)?.to_owned();
                let stamp = Stamp::capture(&metadata, report_time);
                stamps
                    .entry(source.clone())
                    .and_modify(|previous| {
                        if *previous != stamp {
                            *previous = None;
                        }
                    })
                    .or_insert(stamp);
                current = Some(Record { source, ..Record::default() });
            }
            _ => {
                if tag == "DA" {
                    entries += 1;
                    ensure!(entries <= MAX_ENTRIES, "Too many LCOV line records");
                }
                let record = current.as_mut().context("Missing SF before LCOV data")?;
                record.field(tag, value).with_context(|| format!("LCOV row {row}"))?;
            }
        }
    }
    ensure!(current.is_none(), "Missing end_of_record");
    assemble(name, data, stamps)
}

pub(super) fn assemble(
    name: PathBuf,
    data: BTreeMap<PathBuf, BTreeMap<usize, bool>>,
    mut stamps: BTreeMap<PathBuf, Option<Stamp>>,
) -> Result<Report> {
    let mut files = Vec::new();
    let mut unmeasured = 0;
    for (relative, lines) in data {
        if lines.is_empty() {
            unmeasured += 1;
            continue;
        }
        let total = lines.len();
        let mut missed = Vec::new();
        let mut covered = Vec::new();
        for (line, hit) in lines {
            if hit {
                covered.push(line);
            } else {
                missed.push(line);
            }
        }
        let stamp = stamps.remove(&relative).flatten();
        files.push(Arc::new(FileCoverage { relative, total, missed, covered, stamp }));
    }
    ensure!(!files.is_empty(), "No line coverage data in this report");
    // Keep path order and precompute the alternative order off the UI thread.
    let mut by_missed: Vec<_> = (0..files.len()).collect();
    by_missed.sort_by_key(|&i| Reverse(files[i].missed.len()));
    // Compare exact missed fractions before rounding for display. Equal rates
    // keep path order, even if one file has many more executable lines.
    let mut by_rate: Vec<_> = (0..files.len()).collect();
    by_rate.sort_by(|&a, &b| {
        let (a, b) = (&files[a], &files[b]);
        (b.missed.len() as u64 * a.total as u64).cmp(&(a.missed.len() as u64 * b.total as u64))
    });
    Ok(Report {
        name,
        total: files.iter().map(|file| file.total).sum(),
        missed: files.iter().map(|file| file.missed.len()).sum(),
        complete: files.iter().filter(|file| file.missed.is_empty()).count(),
        files,
        by_missed,
        by_rate,
        unmeasured,
    })
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
enum FileOrder {
    #[default]
    MostMissed,
    LowestRate,
    Path,
}

#[derive(Default)]
pub(super) struct Panel {
    pending: Option<oneshot::Receiver<Result<Report>>>,
    report: Option<Report>,
    error: Option<String>,
    order: FileOrder,
    selected: usize,
    generated: bool,
    reveal: bool,
    hide_gutter: bool,
}

impl Panel {
    pub(super) fn importing(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn clear_generated(&mut self) {
        if self.generated {
            *self = Self::default();
        }
    }

    pub(super) fn measured_file(&self, path: &Path) -> bool {
        self.generated
            && self.report.as_ref().is_some_and(|report| {
                report.files.binary_search_by(|f| f.relative.as_path().cmp(path)).is_ok()
            })
    }

    pub(super) fn generated(&mut self, result: Option<Result<Report, String>>, output: &str) {
        *self = Self { generated: true, reveal: true, ..Self::default() };
        match result {
            Some(Ok(report)) => {
                self.selected = report.by_missed[0];
                self.report = Some(report);
            }
            Some(Err(error)) => self.error = Some(error),
            None => {
                let message = output
                    .lines()
                    .rev()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("Coverage unavailable. See test output.");
                self.error = Some(message.chars().take(512).collect());
            }
        }
    }

    fn import(&mut self, state: &VsrAppState, ctx: &Context, root: &Path, path: PathBuf) {
        if self.pending.is_some() || state.active_root().map(PathBuf::as_path) != Some(root) {
            return;
        }
        let root = root.to_owned();
        let ctx = ctx.clone();
        let (tx, rx) = oneshot::channel();
        *self = Self { pending: Some(rx), ..Self::default() };
        state.runtime.spawn_blocking(move || {
            let report = read(&root, &path, || tx.is_closed());
            if tx.send(report).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn poll(&mut self) {
        let Some(pending) = self.pending.as_mut() else { return };
        match pending.try_recv() {
            Ok(Ok(report)) => {
                self.selected = report.by_missed[0];
                self.report = Some(report);
            }
            Ok(Err(error)) => self.error = Some(format!("{error:#}")),
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(_) => self.error = Some("Coverage reader stopped".into()),
        }
        self.pending = None;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        state: &VsrAppState,
        root: &Path,
        measuring: bool,
    ) -> Option<Source> {
        let mut open = None;
        let reveal = std::mem::take(&mut self.reveal);
        egui::CollapsingHeader::new("Code Coverage").open(reveal.then_some(true)).show(ui, |ui| {
            if measuring {
                ui.weak("Collecting line coverage…");
                return;
            }
            if self.pending.is_some() {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Reading LCOV…");
                    if ui.small_button("Cancel").clicked() {
                        *self = Self::default();
                    }
                });
                return;
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .small_button("Load LCOV")
                    .on_hover_text("Read coverage/lcov.info from the active folder")
                    .clicked()
                {
                    self.import(state, ui.ctx(), root, DEFAULT_REPORT.into());
                }
                if ui
                    .small_button("Browse…")
                    .on_hover_text("Choose an LCOV file inside the active folder")
                    .clicked()
                {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_directory(root)
                        .add_filter("LCOV", &["info", "lcov", "dat"])
                        .add_filter("All files", &["*"])
                        .pick_file()
                    {
                        self.import(state, ui.ctx(), root, path);
                    }
                }
                if (self.report.is_some() || self.error.is_some())
                    && ui.small_button("Clear").clicked()
                {
                    *self = Self::default();
                }
            });
            if let Some(error) = &self.error {
                ui.colored_label(state.palette.error_fg, error);
            }
            if let Some(report) = &self.report {
                let mut show = !self.hide_gutter;
                ui.checkbox(&mut show,"Show in editor")
                    .on_hover_text("Saved files only. A long mark means covered, a short mark means missed. An imported report may describe an earlier revision.");
                self.hide_gutter = !show;
                if let Some(source) = report.show(ui, root, &mut self.order, &mut self.selected) {
                    match local_file(root, &source.path) {
                        Ok(path) if path == source.path => open = Some(source),
                        _ => self.error = Some("Source changed. Import coverage again.".into()),
                    }
                }
            } else if self.error.is_none() {
                ui.weak("Read a local report without running tests.");
            }
        });
        open
    }
}

fn percent(total: usize, missed: usize) -> String {
    // Truncate instead of rounding a near-perfect score to 100%.
    let tenths = (total - missed) * 1000 / total;
    format!("{}.{}%", tenths / 10, tenths % 10)
}

impl Report {
    fn show(
        &self,
        ui: &mut Ui,
        root: &Path,
        order: &mut FileOrder,
        selected: &mut usize,
    ) -> Option<Source> {
        let mut open = None;
        ui.add(egui::Label::new(self.name.display().to_string()).truncate())
            .on_hover_text("Line coverage snapshot from saved files.");
        let hit = self.total - self.missed;
        ui.add(
            egui::ProgressBar::new(hit as f32 / self.total as f32)
                .desired_width(ui.available_width())
                .text(format!("{} · {hit}/{} lines", percent(self.total, self.missed), self.total)),
        );
        ui.weak(format!("{}/{} files fully covered", self.complete, self.files.len()));
        if self.unmeasured > 0 {
            ui.weak(format!("Files without line data · {}", self.unmeasured));
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(order, FileOrder::MostMissed, "Most missed");
            ui.selectable_value(order, FileOrder::LowestRate, "Lowest %")
                .on_hover_text("Show files with the lowest line coverage first");
            ui.selectable_value(order, FileOrder::Path, "Path");
        });

        let height = ui.spacing().interact_size.y.max(20.);
        ScrollArea::vertical()
            .id_salt(("coverage-files", root, *order))
            .max_height(6. * height)
            .show_rows(ui, height, self.files.len(), |ui, range| {
                for index in range {
                    let i = match *order {
                        FileOrder::MostMissed => self.by_missed[index],
                        FileOrder::LowestRate => self.by_rate[index],
                        FileOrder::Path => index,
                    };
                    let file = &self.files[i];
                    let name = file.relative.display();
                    let label = format!("{} · {name}", percent(file.total, file.missed.len()));
                    if ui
                        .add_sized(
                            [ui.available_width(), height],
                            Button::new(label).frame(false).selected(*selected == i).truncate(),
                        )
                        .on_hover_text(format!(
                            "{name}\n{} of {} lines missed",
                            file.missed.len(),
                            file.total
                        ))
                        .clicked()
                    {
                        *selected = i;
                    }
                }
            });

        let file = &self.files[*selected];
        ui.add(egui::Label::new(file.relative.display().to_string()).truncate())
            .on_hover_text(file.relative.display().to_string());
        ui.weak(format!("{} of {} lines missed", file.missed.len(), file.total));
        if !file.missed.is_empty() {
            let line_height = ui.text_style_height(&egui::TextStyle::Body);
            ScrollArea::vertical()
                .id_salt(("coverage-lines", root, &file.relative))
                .max_height(6. * line_height)
                .show_rows(ui, line_height, file.missed.len(), |ui, range| {
                    for &line in &file.missed[range] {
                        if ui.link(format!("Line {line}")).clicked() {
                            open = Some(Source { path: root.join(&file.relative), line });
                        }
                    }
                });
        }
        open
    }
}

#[cfg(test)]
mod tests;
