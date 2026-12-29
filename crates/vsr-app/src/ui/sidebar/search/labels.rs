//! Compact multi-root labels and replacement excerpts for the Search view.
use super::{controls, vec2, FontId, LayoutJob, Path, PathBuf, Rect, Ui, VsrAppState};
use vsr_workspace::ReplacePreview;

pub(super) fn quantity(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

fn context(path: &Path, folders: &[(PathBuf, String)]) -> Option<String> {
    if folders.len() < 2 {
        return None;
    }
    folder(path.parent()?, folders)
}

pub(super) fn folder(path: &Path, folders: &[(PathBuf, String)]) -> Option<String> {
    let (index, (root, name)) =
        folders.iter().enumerate().find(|(_, (root, _))| path.starts_with(root))?;
    let parent = path.strip_prefix(root).ok()?;
    // A saved workspace can give two roots the same name. Use their stable
    // workspace order, even when one root has no matches in this search.
    let mut label = if folders.iter().filter(|(_, other)| other == name).count() > 1 {
        format!("{} · {name}", index + 1)
    } else {
        name.clone()
    };
    for component in parent.components() {
        label.push('/');
        label.push_str(&component.as_os_str().to_string_lossy());
    }
    Some(label.replace(['\r', '\n', '\t'], " "))
}

pub(super) fn file(ui: &Ui, state: &VsrAppState, rect: Rect, path: &Path) {
    let p = &state.palette;
    let Some(folder) = context(path, &state.folders) else {
        let relative = state
            .workspace_root
            .as_ref()
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(path);
        return controls::file_label(ui, p, rect, relative, p.side_bar_fg);
    };
    let painter = ui.painter_at(rect);
    let left = rect.left_center();
    p.file_icons.paint(&painter, left + vec2(8.0, 0.0), path, 16.0, p.side_bar_fg);
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
    let draw = |x: f32, width: f32, text: String, size, color| {
        let mut job = LayoutJob::simple_singleline(text, FontId::proportional(size), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.0));
        let galley = painter.layout_job(job);
        let size = galley.size();
        painter.galley(left + vec2(x, -size.y * 0.5), galley, color);
        size.x
    };
    // Leave room for the workspace label even with a long file name.
    let inset = if p.file_icons.visible() { 20.0 } else { 0.0 };
    let width = (rect.width() - inset - 7.0).max(0.0);
    let reserved = (width * 0.42).min(96.0);
    let used = draw(inset, width - reserved, name.into_owned(), 13.0, p.side_bar_fg);
    draw(inset + 7.0 + used, width - used, folder, 11.5, p.muted_fg);
}

/// Compute the common prefix once for each visible pair. The source can be
/// several MiB long, and rows move when the user collapses a result group.
#[derive(Clone, Default)]
pub(super) struct PreviewOffsets {
    generation: u64,
    starts: Vec<Option<usize>>,
}

impl PreviewOffsets {
    pub(super) fn for_line(
        &mut self,
        generation: u64,
        index: usize,
        line: &ReplacePreview,
    ) -> usize {
        if self.generation != generation {
            self.starts.clear();
            self.generation = generation;
        }
        if self.starts.len() <= index {
            self.starts.resize(index + 1, None);
        }
        *self.starts[index].get_or_insert_with(|| {
            let old = &line.old_line;
            let new = &line.new_line;
            let common = old
                .bytes()
                .zip(new.bytes())
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| old.len().min(new.len()));
            // Two different scalars may have the same leading UTF-8 byte.
            old.floor_char_boundary(common)
        })
    }
}

pub(super) fn excerpt(text: &str, offset: usize, width: f32) -> String {
    let offset = text.floor_char_boundary(offset);
    let context = ((width - 80.0) / 34.0).clamp(2.0, 16.0) as usize;
    let start = text[..offset].char_indices().rev().nth(context - 1).map_or(0, |(i, _)| i);
    let mut result = if start == 0 { String::new() } else { "…".to_owned() };
    let mut chars = text[start..].chars();
    for c in chars.by_ref().take(256) {
        result.push(match c {
            ' ' => '·',
            '\t' => '→',
            '\r' => '␍',
            '\n' => '↵',
            c => c,
        });
    }
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_name_files_show_their_workspace_folder_and_relative_parent() {
        let mut roots = vec![("one".into(), "Left".into()), ("two".into(), "Проект".into())];
        assert_eq!(context(Path::new("one/file.rs"), &roots).as_deref(), Some("Left"));
        assert_eq!(
            context(Path::new("two/src/web/file.rs"), &roots).as_deref(),
            Some("Проект/src/web")
        );
        assert!(context(Path::new("one-more/file.rs"), &roots).is_none());
        assert!(context(Path::new("one/file.rs"), &roots[..1]).is_none());
        roots[0].1 = "Проект".into();
        assert_eq!(context(Path::new("one/file.rs"), &roots).as_deref(), Some("1 · Проект"));
        assert_eq!(context(Path::new("two/file.rs"), &roots).as_deref(), Some("2 · Проект"));
    }

    #[test]
    fn preview_tracks_utf8_changes_beyond_the_first_screen_and_invalidates_on_refresh() {
        let mut cache = PreviewOffsets::default();
        let prefix = "привет🦀".repeat(500);
        let mut line = ReplacePreview {
            path: "sample".into(),
            line: 1,
            old_line: format!("{prefix}Код "),
            new_line: format!("{prefix}Дом\t"),
            replacement_count: 1,
        };
        let offset = cache.for_line(7, 23, &line);
        assert_eq!(offset, prefix.len());
        assert!(excerpt(&line.old_line, offset, 170.0).ends_with("Код·"));
        assert!(excerpt(&line.new_line, offset, 170.0).ends_with("Дом→"));
        line.new_line = "  ".to_owned();
        assert_eq!(cache.for_line(8, 23, &line), 0);
        assert_eq!(excerpt(&line.new_line, 0, 250.0), "··");
    }

    #[test]
    fn deletion_and_insertion_at_end_share_a_valid_offset() {
        let mut cache = PreviewOffsets::default();
        let mut line = ReplacePreview {
            path: "sample".into(),
            line: 2,
            old_line: "hello 🌑".into(),
            new_line: "hello 🌑\t".into(),
            replacement_count: 1,
        };
        assert_eq!(cache.for_line(1, 0, &line), line.old_line.len());
        std::mem::swap(&mut line.old_line, &mut line.new_line);
        assert_eq!(cache.for_line(2, 0, &line), line.new_line.len());
        assert!(excerpt(&line.old_line, line.new_line.len(), 170.0).ends_with('→'));
        assert_eq!(quantity(1, "file"), "1 file");
        assert_eq!(quantity(2, "file"), "2 files");
    }
}
