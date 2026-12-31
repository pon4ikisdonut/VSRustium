//! Display-only names for the shared tab strip. Never change the document
//! title, the path used by actions, or a tab's identity to disambiguate it.
use super::{tab_root, EditorTab, VsrAppState, MIN_TAB_WIDTH};
use crate::ui::review::text;
use egui::{pos2, Color32, FontId, Galley, Painter, Rect};
use std::path::Path;
use std::sync::Arc;

const GAP: f32 = 7.;
const SIZE: f32 = 13.;
const DETAIL: f32 = 11.5;

pub(super) fn path_label(path: &Path) -> String {
    let display =
        crate::tasks::variables::command_path(path).unwrap_or_else(|_| path.to_string_lossy());
    text(&display).into_owned()
}

pub(super) fn tooltip(tab: &EditorTab) -> String {
    tab.file_path().map_or_else(|| text(&tab.title()).into_owned(), path_label)
}

// Sort equal names by directory components from the leaf up. The longest
// common suffix of each path with any peer occurs next to it in this order.
// Compare components, not text suffixes (e.g. "src" versus "mysrc").
fn depths(tabs: &[EditorTab], names: &[String]) -> Vec<usize> {
    let parent = |i: usize| tabs[i].file_path().and_then(Path::parent);
    let mut order: Vec<_> = (0..tabs.len()).collect();
    order.sort_unstable_by(|&a, &b| {
        names[a].cmp(&names[b]).then_with(|| {
            let reversed = |i| parent(i).into_iter().flat_map(Path::components).rev();
            reversed(a).cmp(reversed(b))
        })
    });
    let mut depths = vec![0; tabs.len()];
    for pair in order.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if names[a] != names[b] {
            continue;
        }
        let depth = match (parent(a), parent(b)) {
            (Some(left), Some(right)) if left == right => continue,
            (Some(left), Some(right)) => {
                1 + left
                    .components()
                    .rev()
                    .zip(right.components().rev())
                    .take_while(|(l, r)| l == r)
                    .count()
            }
            _ => 1,
        };
        for i in [a, b] {
            depths[i] = depths[i].max(depth);
        }
    }
    depths
}

fn suffix(parent: &Path, depth: usize) -> &Path {
    parent.ancestors().nth(depth).and_then(|base| parent.strip_prefix(base).ok()).unwrap_or(parent)
}

fn relative(state: &VsrAppState, parent: &Path) -> String {
    let Some(root) = tab_root(state, parent) else { return path_label(parent) };
    let dir = parent.strip_prefix(root).unwrap_or(parent);
    if state.folders.len() > 1 {
        if let Some((index, (_, name))) =
            state.folders.iter().enumerate().find(|(_, (path, _))| path == root)
        {
            if name.trim().is_empty() {
                return path_label(parent);
            }
            // Match Search's folder numbering. A full path starting with the
            // same long prefix would hide the distinction in narrow tabs.
            let mut label = if state.folders.iter().any(|(p, n)| p != root && n == name) {
                format!("{} · {}", index + 1, text(name))
            } else {
                text(name).into_owned()
            };
            if !dir.as_os_str().is_empty() {
                label.push_str(" • ");
                label.push_str(&path_label(dir));
            }
            return label;
        }
    }
    path_label(dir)
}

fn descriptions(state: &VsrAppState, names: &[String]) -> Vec<String> {
    let mode = state.settings.extra.get("workbench.editor.labelFormat").and_then(|v| v.as_str());
    let depth = match mode {
        Some("short" | "medium" | "long") => Vec::new(),
        _ => depths(&state.tabs, names),
    };
    state
        .tabs
        .iter()
        .enumerate()
        .map(|(i, tab)| {
            let Some(parent) = tab.file_path().and_then(Path::parent) else { return String::new() };
            match mode {
                Some("short") => path_label(suffix(parent, 1)),
                Some("medium") => relative(state, parent),
                Some("long") => path_label(parent),
                _ if depth[i] > 0 => path_label(suffix(parent, depth[i])),
                _ => String::new(),
            }
        })
        .collect()
}

pub(super) struct Label {
    title: Arc<Galley>,
    detail: Option<Arc<Galley>>,
    clipped_start: usize,
}

// On a narrow strip, "service-alpha" and "service-beta" might otherwise
// both read "serv…". Only omit their shared prefix if the full label won't
// fit. Sort just the tabs with descriptions, leaving the usual case empty.
fn distinguish_clipped(names: &[String], dirs: &[String]) -> Vec<usize> {
    let mut order: Vec<_> = (0..dirs.len()).filter(|&i| !dirs[i].is_empty()).collect();
    order.sort_unstable_by_key(|&i| (&names[i], &dirs[i]));
    let shared_start = |a: usize, b: usize| {
        let x = &dirs[a];
        let shared = x.bytes().zip(dirs[b].bytes()).take_while(|(l, r)| l == r).count();
        let start = x.floor_char_boundary(shared);
        if x[..start].chars().nth(2).is_some() {
            start
        } else {
            0
        }
    };
    let mut starts = vec![0; dirs.len()];
    for pair in order.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let (x, y) = (&dirs[a], &dirs[b]);
        if names[a] != names[b] || x == y || x.contains(r"\u{") || y.contains(r"\u{") {
            continue;
        }
        let start = shared_start(a, b);
        for i in [a, b] {
            if start < dirs[i].len() {
                starts[i] = starts[i].max(start);
            }
        }
    }
    // Two pairs such as service-a-1/2 and service-b-1/2 would both become
    // …1 and …2. For each collision, retain the differing branch as well.
    order.retain(|&i| starts[i] > 0);
    let short = |i: usize| (&names[i], &dirs[i][starts[i]..]);
    order.sort_unstable_by_key(|&i| (short(i), &dirs[i]));
    let mut collisions = Vec::new();
    for group in order.chunk_by(|&a, &b| short(a) == short(b)) {
        let first = group[0];
        let last = group[group.len() - 1];
        if dirs[first] != dirs[last] {
            let start = shared_start(first, last);
            collisions.extend(group.iter().map(|&i| (i, start)));
        }
    }
    for (i, start) in collisions {
        starts[i] = if start < dirs[i].len() { start } else { 0 };
    }
    starts
}

pub(super) fn layout(state: &VsrAppState, painter: &Painter) -> Vec<Label> {
    let names: Vec<_> = state
        .tabs
        .iter()
        .map(|tab| {
            let title = tab.title();
            match text(&title) {
                std::borrow::Cow::Borrowed(_) => title,
                std::borrow::Cow::Owned(escaped) => escaped,
            }
        })
        .collect();
    let dirs = descriptions(state, &names);
    let starts = distinguish_clipped(&names, &dirs);
    let make = |mut label: String, size| {
        // A path may be thousands of characters long. Only lay out a bounded
        // prefix on each frame; hover uses the original escaped path.
        if let Some((end, _)) = label.char_indices().nth(320) {
            label.truncate(end);
            label.push('…');
        }
        painter.layout_no_wrap(label, FontId::proportional(size), state.palette.foreground)
    };
    names
        .into_iter()
        .zip(dirs)
        .zip(starts)
        .map(|((name, mut dir), mut clipped_start)| {
            // Choose the distinct part before capping a very long path.
            if clipped_start > 0 && dir.len() > 320 && dir.chars().nth(320).is_some() {
                dir = format!("…{}", &dir[clipped_start..]);
                clipped_start = 0;
            }
            Label {
                title: make(name, SIZE),
                detail: (!dir.is_empty()).then(|| make(dir, DETAIL)),
                clipped_start,
            }
        })
        .collect()
}

impl Label {
    pub(super) fn caption(&self, pinned: bool) -> String {
        self.caption_for_width(pinned, f32::INFINITY)
    }

    pub(super) fn caption_for_width(&self, pinned: bool, width: f32) -> String {
        let mut name = self.title.text().to_owned();
        if let Some(dir) = &self.detail {
            // egui clips menu rows at the end. Surface the distinguishing
            // directory first when the basename alone would hide it.
            let start = if self.width() > width { self.clipped_start } else { 0 };
            let hint = &dir.text()[start..];
            let prefix = if start > 0 { "…" } else { "" };
            if self.title.size().x > width * 0.65 {
                name = format!("{prefix}{hint}  {name}");
            } else {
                name.push_str("  ");
                name.push_str(prefix);
                name.push_str(hint);
            }
        }
        if pinned {
            name.push_str("  (Pinned)");
        }
        name
    }

    pub(super) fn width(&self) -> f32 {
        self.title.size().x + self.detail.as_ref().map_or(0., |d| GAP + d.size().x)
    }

    pub(super) fn floor(&self) -> f32 {
        // A normal minimum-width tab can have only 21 points of text space.
        if self.detail.is_some() {
            152.
        } else {
            MIN_TAB_WIDTH
        }
    }

    pub(super) fn paint(&self, painter: &Painter, rect: Rect, fg: Color32) {
        let painter = painter.with_clip_rect(rect);
        let draw = |galley: &Arc<Galley>, x: f32, width: f32, size, color, start: usize| {
            let label = if galley.size().x <= width {
                galley.clone()
            } else {
                let display = if start == 0 {
                    galley.text().to_owned()
                } else {
                    format!("…{}", &galley.text()[start..])
                };
                let mut job = egui::text::LayoutJob::simple_singleline(
                    display,
                    FontId::proportional(size),
                    fg,
                );
                job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.));
                painter.layout_job(job)
            };
            let origin = pos2(x, rect.center().y - label.size().y * 0.5);
            painter.galley_with_override_text_color(origin, label, color);
        };
        if let Some(dir) = &self.detail {
            let space = rect.width() - GAP;
            let name = self.title.size().x.min(space - dir.size().x.min(space * 0.46));
            draw(&self.title, rect.left(), name, SIZE, fg, 0);
            draw(
                dir,
                rect.left() + name + GAP,
                space - name,
                DETAIL,
                fg.gamma_multiply(0.94),
                self.clipped_start,
            );
        } else {
            draw(&self.title, rect.left(), rect.width(), SIZE, fg, 0);
        }
    }
}
