//! Hit-test the same cells and scrollback offset that the grid paints.
use crate::state::terminal_link::Target;
use egui::{pos2, Event, Modifiers, PointerButton, Pos2, Rect, Response, Ui, Vec2};
use std::ops::Range;
use std::path::Path;
use vsr_terminal::TerminalSnapshot;

#[cfg(all(test, unix))]
mod tests;

#[derive(Clone, PartialEq)]
struct Hit {
    target: Target,
    cells: Range<usize>,
}

fn hit(snap: &TerminalSnapshot, root: &Path, row: u16, col: u16) -> Option<Hit> {
    let rows = snap.logical_rows(row)?;
    let width = usize::from(snap.cols);
    if col >= snap.cols || rows.len() * width > 4096 {
        return None;
    }
    let start = usize::from(rows.start) * width;
    let cells = snap.cells.get(start..start + rows.len() * width)?;
    let text: String = cells.iter().filter(|c| !c.is_wide_continuation).map(|c| c.ch).collect();
    // Do not recover a suffix of an external path, quoted filename or URL.
    // Accept one complete token with optional compiler diagnostic prefix.
    let mut token = text.trim_matches(' ');
    for prefix in ["--> ", "::: ", "error: ", "warning: ", "at "] {
        if let Some(tail) = token.strip_prefix(prefix) {
            token = tail.trim_start_matches(' ');
            break;
        }
    }
    let target = Target::parse(token, root)?;
    // All removed characters are single-cell ASCII. The token can contain
    // wide glyphs, including clicks on their continuation cells.
    let trimmed = text.trim_end_matches(' ').len();
    let end = start + cells.len() - (text.len() - trimmed);
    let first = start + trimmed - token.len();
    let index = usize::from(row) * width + usize::from(col);
    let cells = first..end;
    cells.contains(&index).then_some(Hit { target, cells })
}

fn command(mods: Modifiers) -> bool {
    !mods.alt
        && !mods.shift
        && if cfg!(target_os = "macos") {
            mods.mac_cmd && !mods.ctrl
        } else {
            mods.ctrl && !mods.mac_cmd
        }
}

#[derive(Clone, PartialEq)]
struct Surface {
    revision: u64,
    offset: usize,
    rect: Rect,
    cell: Vec2,
}

#[derive(Clone)]
struct Frame {
    pass: u64,
    surface: Surface,
    pressed: Option<Hit>,
}

pub(super) fn interact(
    ui: &Ui,
    resp: &Response,
    snap: &TerminalSnapshot,
    root: &Path,
    origin: Pos2,
    cell: Vec2,
    badge: Rect,
) -> Option<Target> {
    let key = resp.id.with("file-link");
    let pass = ui.ctx().cumulative_pass_nr();
    let surface =
        Surface { revision: snap.revision, offset: snap.scrollback_offset, rect: resp.rect, cell };
    let previous = ui
        .data(|d| d.get_temp::<Frame>(key))
        .filter(|f| f.pass + 1 == pass && f.surface == surface);
    let stable = previous.is_some();
    let mut frame = Frame { pass, surface, pressed: previous.and_then(|f| f.pressed) };
    let mut result = None;
    if stable
        && resp.hovered()
        && !resp.dragged()
        && ui.input(|i| i.focused)
        && !ui.memory(|m| m.any_popup_open())
    {
        let link = ui.input(|i| i.pointer.hover_pos()).and_then(|pos| {
            let point = pos - origin;
            if point.x < 0. || point.y < 0. {
                return None;
            }
            let hit = hit(snap, root, (point.y / cell.y) as u16, (point.x / cell.x) as u16)?;
            let cols = usize::from(snap.cols);
            let mut first = hit.cells.start;
            let mut spans = Vec::new();
            while first < hit.cells.end {
                let row = first / cols;
                let end = hit.cells.end.min((row + 1) * cols);
                let rect = Rect::from_min_size(
                    pos2(origin.x + (first % cols) as f32 * cell.x, origin.y + row as f32 * cell.y),
                    egui::vec2((end - first) as f32 * cell.x, cell.y),
                );
                if !resp.rect.intersect(ui.clip_rect()).contains_rect(rect)
                    || (snap.scrollback_offset > 0 && badge.intersects(rect)) {
                    return None;
                }
                spans.push(rect);
                first = end;
            }
            for rect in &spans {
                ui.painter().hline(
                    rect.x_range(),
                    rect.bottom() - 1.,
                    egui::Stroke::new(1.0_f32, ui.visuals().hyperlink_color),
                );
            }
            let modifier = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };
            resp.clone().on_hover_text(format!(
                "{modifier}+click to open a local file\nTerminal start folder: {}\nRelative paths stay anchored here after cd.",
                crate::ui::review::text(&root.to_string_lossy())
            ));
            Some((hit, spans))
        });
        if let Some((link, spans)) = link {
            if ui.input(|i| command(i.modifiers)) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let clicked = resp.clicked();
            ui.input(|i| {
                for event in &i.events {
                    let Event::PointerButton {
                        button: PointerButton::Primary,
                        pressed,
                        modifiers,
                        pos,
                    } = event
                    else {
                        continue;
                    };
                    // A fast click may deliver both events in one frame,
                    // whose final hover position need not be the press point.
                    if !spans
                        .iter()
                        .any(|r| r.contains(*pos) && pos.x < r.right() && pos.y < r.bottom())
                    {
                        frame.pressed = None;
                        continue;
                    }
                    if *pressed {
                        frame.pressed = command(*modifiers).then(|| link.clone());
                    } else if clicked
                        && command(*modifiers)
                        && frame.pressed.as_ref() == Some(&link)
                    {
                        result = Some(link.target.clone());
                    }
                }
            });
        } else {
            frame.pressed = None;
        }
    } else {
        frame.pressed = None;
    }
    if !ui.input(|i| i.pointer.primary_down()) {
        frame.pressed = None;
    }
    ui.data_mut(|d| d.insert_temp(key, frame));
    result
}
