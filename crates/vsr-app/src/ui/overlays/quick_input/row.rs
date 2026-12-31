//! Lay out only painted rows. Primary text, path, shortcut and action buttons
//! have disjoint clip rectangles, including when a result is very narrow.
use super::{highlights, Action, Item, VsrAppState};
use crate::ui::icons;
use crate::ui::review::text;
use egui::{pos2, vec2, Color32, FontId, Id, Painter, Rect, Stroke, Ui};
use std::{ops::Range, path::Path};

pub(super) fn command_icon(category: Option<&str>) -> char {
    match category {
        Some("File" | "Explorer") => '\u{eaf0}',
        Some("Search") => '\u{ea6d}',
        Some("Git") => '\u{ea68}',
        Some("Debug") => '\u{eb91}',
        Some("Testing") => '\u{ea79}',
        Some("Tasks") => '\u{eb67}',
        Some("Extensions") => '\u{eae6}',
        Some("Go") => '\u{ea9c}',
        Some("Preferences") => '\u{eb52}',
        Some("View" | "Workspace") => '\u{eb7f}',
        Some("Remote") => '\u{eb3a}',
        Some("Markdown") => '\u{eb1d}',
        Some("Help") => '\u{eb32}',
        Some("Terminal") => '\u{ea85}',
        _ => '\u{eac4}',
    }
}

// The same list slot can be reused between pointer down and pointer up.
// Use the actual target, even for equal-looking paths and contributed titles.
pub(super) fn target(slot: Id, item: &Item) -> Id {
    let id = slot.with(std::mem::discriminant(&item.action));
    match &item.action {
        Action::File(path, pos) => id.with((path, pos)),
        Action::Tab(tab) => id.with(tab),
        Action::Terminal(tab) => id.with(tab),
        Action::Line(pos) => id.with(pos),
        // A replacement extension host can register the same ID under a
        // different owner between pointer down and pointer up.
        Action::Command(name) => id.with((name, &item.label)),
        Action::Checkout(name) => id.with(name),
        Action::Activate { package, command } => id.with((package, command)),
        Action::Folder(entry) => id.with(&entry.path),
        Action::Browse(picker, index) => id.with(picker.folders().get(*index)),
        Action::Theme(Some(theme)) => id.with((&theme.root, &theme.entry, &item.label)),
        _ => id.with((&item.label, &item.detail)),
    }
}

fn luminance(color: Color32) -> f32 {
    let linear = egui::Rgba::from(color);
    0.2126 * linear.r() + 0.7152 * linear.g() + 0.0722 * linear.b()
}

/// Do not let a theme's normal match colour disappear on the selected row.
/// Prefer the requested foreground, and fall back only for low contrast.
pub(super) fn colors(bg: Color32, fg: Color32, muted: Color32, hit: Color32) -> [Color32; 3] {
    let bg = bg.to_opaque();
    let base = luminance(bg);
    let fallback = if base > 0.179 { Color32::BLACK } else { Color32::WHITE };
    let readable = |color: Color32, alternate: Color32| {
        let c = bg.blend(color);
        let v = luminance(c);
        if (v.max(base) + 0.05) >= 4.5 * (v.min(base) + 0.05) {
            c
        } else {
            alternate
        }
    };
    let normal = readable(fg, fallback);
    [normal, readable(muted, normal), readable(hit, normal)]
}

pub(super) fn action_button(
    ui: &Ui,
    rect: Rect,
    id: Id,
    visible: bool,
    fg: Color32,
    side: bool,
) -> bool {
    let (name, glyph, hint) = if side {
        ("side", '\u{eb56}', "Open to the Side (Alt+Enter)")
    } else {
        ("keys", '\u{eaf8}', "Open Keyboard Shortcuts")
    };
    let bounds = Rect::from_center_size(rect.right_center() - vec2(13., 0.), vec2(20., 20.));
    let button = ui.interact(bounds, id.with(name), egui::Sense::click());
    if button.hovered() {
        ui.painter().rect_filled(bounds, 3, fg.gamma_multiply(0.13));
    }
    if visible || button.has_focus() {
        icons::codicon(ui.painter(), bounds.center(), glyph, 16., fg);
    }
    button.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(hint).clicked()
}

fn tooltip(response: egui::Response, item: &Item, keys: Option<&str>) {
    response.on_hover_ui(|ui| {
        ui.strong(text(&item.label).as_ref());
        if !item.detail.is_empty() {
            ui.label(text(&item.detail).as_ref());
        }
        if let Some(keys) = keys {
            ui.label(text(keys).as_ref());
        }
    });
}

fn line(
    painter: &Painter,
    bounds: Rect,
    raw: &str,
    ranges: &[Range<usize>],
    detail: bool,
    color: Color32,
    hit: Color32,
) -> (f32, bool) {
    if raw.is_empty() || bounds.width() < 1. {
        return (0., !raw.is_empty());
    }
    let mut job = egui::text::LayoutJob::default();
    let fmt = egui::TextFormat::simple(FontId::proportional(if detail { 12. } else { 13. }), color);
    let mark = egui::TextFormat {
        color: hit,
        // Light/dark high-contrast themes can intentionally use one colour.
        underline: if hit == color { Stroke::new(1_f32, hit) } else { Stroke::NONE },
        ..fmt.clone()
    };
    let mut start = 0;
    let mut anchor = None;
    for range in ranges {
        job.append(&text(&raw[start..range.start]), 0., fmt.clone());
        if anchor.is_none() {
            anchor = Some(job.text.chars().count());
        }
        job.append(&text(&raw[range.clone()]), 0., mark.clone());
        start = range.end;
    }
    job.append(&text(&raw[start..]), 0., fmt);
    // Keep the first hit in view on a long path or command ID. With no
    // filter, the basename and the last part of the parent path matter most.
    let prefix = !detail && anchor.unwrap_or(0) == 0;
    if prefix {
        job.wrap = egui::text::TextWrapping::truncate_at_width(bounds.width());
    }
    let galley = painter.layout_job(job);
    let size = galley.size();
    let overflow = (size.x - bounds.width()).max(0.);
    let clipped = galley.elided || overflow > 0.;
    let offset = match (anchor, galley.rows.first()) {
        (Some(i), Some(row)) => (row.x_offset(i) - bounds.width() * 0.18).clamp(0., overflow),
        _ if detail => overflow,
        _ => 0.,
    };
    let origin = bounds.left_center() - vec2(offset, size.y * 0.5);
    painter.with_clip_rect(bounds).galley(origin, galley, color);
    (size.x.min(bounds.width()), clipped)
}

fn shortcut(painter: &Painter, area: Rect, keys: &str, fg: Color32) -> Option<f32> {
    if let Some(width) = crate::keybindings::paint_caps(painter, area, keys, true, fg) {
        return Some(width);
    }
    if keys.is_empty() || keys.len() > 64 {
        return None;
    }
    let label = painter.layout_no_wrap(text(keys).into_owned(), FontId::proportional(11.), fg);
    let size = label.size();
    if size.x > area.width() {
        return None;
    }
    painter.galley(area.right_center() - vec2(size.x, size.y * 0.5), label, fg);
    Some(size.x)
}

pub(super) fn paint(
    ui: &Ui,
    response: &egui::Response,
    item: &Item,
    state: &VsrAppState,
    filter: &str,
    [fg, muted, highlight]: [Color32; 3],
) {
    // Binding conflicts depend on the active profile. Resolve only the
    // handful of commands on screen, never all commands for each keystroke.
    let keys = match (&item.action, item.printed_keys) {
        (Action::Command(id), Some(printed)) => {
            crate::keybindings::hint(&state.keybindings, id, printed)
        }
        _ => None,
    };
    let path = match &item.action {
        Action::File(path, _) => Some(path.as_path()),
        Action::Tab(id) => state.tabs.iter().find(|t| t.id == *id).and_then(|t| t.file_path()),
        _ => None,
    };
    let file_icons = state.palette.file_icons;
    let rect = response.rect;
    let painter = ui.painter_at(rect);
    let mut left = rect.left() + 6.;
    let mut right = rect.right() - 6.;
    let y = rect.center().y;
    if rect.width() >= 72. {
        if let Some(ch) = item.icon {
            icons::codicon(&painter, pos2(left + 8., y), ch, 16., fg);
            left += 21.;
        } else if let Some(path) =
            path.or_else(|| matches!(item.action, Action::Tab(_)).then(|| Path::new(&item.label)))
        {
            if file_icons.visible() {
                file_icons.paint(&painter, pos2(left + 8., y), path, 16., fg);
                left += 21.;
            }
        } else if matches!(item.action, Action::Theme(_) | Action::IconTheme(_)) {
            left += 21.;
        }
    }
    if let Action::IconTheme(theme) = item.action {
        if rect.width() >= 350. && theme.visible() {
            for name in ["photo.png", "README.md", "main.rs"] {
                right -= 22.;
                theme.paint(&painter, pos2(right + 10., y), Path::new(name), 16., fg);
            }
            right -= 6.;
        }
    }
    if item.dirty {
        painter.circle_filled(pos2(right - 4., y), 3.5, fg);
        right -= 13.;
    }
    let hits = highlights::for_row(item, filter);
    let stacked = rect.height() >= 38. && (!hits.directory.is_empty() || keys.is_some());
    let mut label = Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom()));
    let mut detail = label;
    let mut truncated = false;
    if stacked {
        label.max.y = y;
        detail.min.y = y;
    }
    if let Some(keys) = keys.as_deref() {
        let reserve = if !stacked {
            if !hits.detail.is_empty() {
                200.
            } else {
                108.
            }
        } else if !hits.directory.is_empty() {
            90.
        } else {
            0.
        };
        let area = detail.with_min_x(left + reserve);
        if let Some(width) = shortcut(&painter, area, keys, fg) {
            detail.max.x -= width + 6.;
            if !stacked {
                label.max.x = detail.right();
            }
        } else {
            truncated = true;
        }
    }
    if !stacked && !hits.directory.is_empty() {
        let part = if hits.detail.is_empty() { 0.24 } else { 0.5 };
        label.max.x -= (label.width().max(0.) * part).min(186.);
    }
    let (width, clipped) = line(&painter, label, &item.label, &hits.label, false, fg, highlight);
    if !stacked {
        detail.min.x += width + 8.;
    }
    let (_, detail_clipped) =
        line(&painter, detail, &hits.directory, &hits.detail, true, muted, highlight);
    if (truncated || clipped || detail_clipped)
        && !matches!(item.action, Action::Folder(_) | Action::Browse(..))
    {
        tooltip(response.clone(), item, keys.as_deref());
    }
}
