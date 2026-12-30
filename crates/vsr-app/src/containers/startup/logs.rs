//! No PTY, follow mode, log attributes, raw CLI errors or clipboard actions.
use super::{ports, timestamp, Snapshot, STALE};
use egui::Ui;
use std::path::Path;
use tokio::process::Command;

pub(super) const LIMIT: u64 = 64 * 1024;
const ROWS: usize = 80;
const WIDTH: usize = 512;
const INVALID: &str = "Expected bounded, timestamped UTF-8 Docker logs in the requested interval.";

// Use the very same lower bound for Docker and the returned timestamps.
// The earlier interval is opt-in on every request. Never retry more broadly.
fn lower_bound(started: &str, earlier: bool) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    let start = timestamp(started)?;
    if earlier {
        start.checked_sub_signed(chrono::TimeDelta::seconds(1))
    } else {
        Some(start)
    }
}

pub(super) fn command(
    docker: &Path,
    snapshot: &Snapshot,
    earlier: bool,
) -> Result<Command, String> {
    let info = &snapshot.info;
    if !info.can_read() {
        return Err(STALE.into());
    }
    let mut command = ports::pinned(docker, &snapshot.endpoint, &info.id)?;
    let since = lower_bound(&info.started, earlier)
        .ok_or(STALE)?
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    command.args([
        "logs",
        "--timestamps",
        "--tail",
        &ROWS.to_string(),
        "--since",
        &since,
        &info.id,
    ]);
    Ok(command)
}

// Drop CSI sequences and string controls (including OSC 8 links and OSC 52
// clipboard data). Reject unterminated strings instead of showing the payload.
fn plain(line: &str) -> Result<String, &'static str> {
    let mut chars = line.chars().peekable();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        let control = match c {
            '\x1b' => chars.next().ok_or(INVALID)?,
            '\u{9b}' => '[',
            '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}' => ']',
            '\t' => {
                out.push_str("    ");
                continue;
            }
            _ => {
                out.push(c);
                continue;
            }
        };
        match control {
            '[' => {
                chars.find(|c| ('@'..='~').contains(c)).ok_or(INVALID)?;
            }
            ']' | 'P' | 'X' | '^' | '_' => loop {
                match chars.next().ok_or(INVALID)? {
                    '\x07' | '\u{9c}' => break,
                    '\x1b' if chars.next_if_eq(&'\\').is_some() => break,
                    _ => {}
                }
            },
            ' '..='/' => {
                chars.find(|c| ('0'..='~').contains(c)).ok_or(INVALID)?;
            }
            _ => {}
        }
    }
    let clean = crate::ui::review::text(&out);
    let mut chars = clean.chars();
    let mut text: String = chars.by_ref().take(WIDTH).collect();
    if chars.next().is_some() {
        text.push('…');
    }
    Ok(text)
}

pub(super) fn parse(
    started: &str,
    earlier: bool,
    out: &[u8],
    err: &[u8],
) -> Result<Vec<String>, &'static str> {
    let start = timestamp(started).ok_or(INVALID)?;
    let since = lower_bound(started, earlier).ok_or(INVALID)?;
    let mut rows = Vec::new();
    for (stream, bytes) in [("out", out), ("err", err)] {
        if bytes.len() > LIMIT as usize {
            return Err(INVALID);
        }
        for line in std::str::from_utf8(bytes).map_err(|_| INVALID)?.lines() {
            let (time, body) = line.split_once(' ').ok_or(INVALID)?;
            let stamp = timestamp(time).ok_or(INVALID)?;
            if stamp < since || rows.len() >= 2 * ROWS {
                return Err(INVALID);
            }
            let prefix = if stamp < start { "[before start] " } else { "" };
            rows.push((
                stamp,
                format!("{prefix}{} {stream}  {}", stamp.format("%H:%M:%S%.3f"), plain(body)?),
            ));
        }
    }
    rows.sort_by_key(|r| r.0);
    let skip = rows.len().saturating_sub(ROWS);
    Ok(rows.into_iter().skip(skip).map(|(_, text)| text).collect())
}

pub(super) fn show(ui: &mut Ui, result: &Result<Vec<String>, &'static str>) {
    match result {
        Err(message) => {
            ui.label(*message);
        }
        Ok(rows) if rows.is_empty() => {
            ui.weak("Docker returned no lines for this interval.");
        }
        Ok(rows) => {
            ui.weak("UTC · out / err · long lines shortened to 512 characters");
            egui::ScrollArea::vertical()
                .id_salt("startup-logs")
                .max_height(190.)
                .auto_shrink([false, true])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for row in rows {
                        ui.add(
                            egui::Label::new(egui::RichText::new(row).monospace())
                                .selectable(false)
                                .wrap(),
                        );
                    }
                });
        }
    }
}
