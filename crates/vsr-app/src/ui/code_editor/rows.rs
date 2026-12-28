//! Shared geometry for painted rows, pointer hits and pinned scope headers.
//! Character ranges are relative to a logical line and never include its EOL.
use std::sync::Arc;

use egui::{Id, Rect, Ui};
use vsr_editor::{EditorDocument, FoldRange, TextBuffer};
use vsr_syntax::SyntaxHighlighter;

use super::{cached_scan, sticky};
use crate::folder_settings::Options;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Row {
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub last: bool,
}

impl Row {
    /// At a soft break the caret belongs to the next row. At a real line
    /// ending it belongs to this one, including for an empty line.
    pub fn owns(self, column: usize) -> bool {
        self.start <= column && (column < self.end || (self.last && column == self.end))
    }

    /// Work directly on the row's rope slice. A click near the start of a
    /// minified line must not copy the rest of the file. Tabs have two valid
    /// caret stops, so choose the nearest one.
    pub fn hit(self, buffer: &TextBuffer, target: f32, tab_size: usize) -> usize {
        let origin = buffer.line_to_char(self.line) + self.start;
        let slice = buffer.rope().line(self.line).slice(self.start..self.end);
        let mut cells = 0;
        for (index, ch) in slice.chars().enumerate() {
            let width = cell_width(ch, cells, tab_size);
            if target < cells as f32 + width as f32 * 0.5 {
                return origin + index;
            }
            cells += width;
        }
        origin + slice.len_chars()
    }
}

pub(super) fn cell_width(ch: char, cells: usize, tab_size: usize) -> usize {
    if ch == '\t' {
        tab_size - cells % tab_size
    } else {
        1
    }
}

#[derive(Clone, Copy)]
pub(super) struct Geometry {
    pub editor: Rect,
    pub gutter: f32,
    pub line_height: f32,
    pub cell: f32,
    pub wrap_cols: usize,
}

impl Geometry {
    /// Include a partially visible row and one row of lookahead for painting.
    pub fn paint_rows(self) -> usize {
        (self.editor.height() / self.line_height).ceil() as usize + 1
    }

    pub fn page_rows(self) -> usize {
        // Horizontal scrolling overlays the bottom of the code area.
        let inset = if self.wrap_cols == usize::MAX { super::overview::HORIZONTAL } else { 0. };
        ((self.editor.height() - inset) / self.line_height).floor().max(1.) as usize
    }

    pub fn gutter_rect(self) -> Rect {
        let mut rect = self.editor;
        rect.set_width(self.gutter);
        rect
    }
}

pub(super) struct View {
    pub rows: Vec<Row>,
    folds: Option<Arc<Vec<FoldRange>>>,
    headers: Option<Arc<Vec<sticky::Header>>>,
    pinned: usize,
}

impl View {
    pub fn new(
        ui: &Ui,
        pane: Id,
        runtime: &tokio::runtime::Runtime,
        doc: &mut EditorDocument,
        geometry: Geometry,
        previous_top: usize,
    ) -> Self {
        let version = Id::new((doc.id, doc.version, doc.language));
        let folds =
            if ui.rect_contains_pointer(geometry.gutter_rect()) || !doc.folded_lines.is_empty() {
                let lang = doc.language;
                cached_scan(ui, runtime, pane.with("folds"), version, &doc.buffer, move |buffer| {
                    vsr_editor::compute_folding_ranges(buffer, lang)
                })
            } else {
                None
            };
        let ranges = folds.as_deref().map_or(&[][..], Vec::as_slice);
        snap_scroll(doc, ranges, previous_top, geometry.line_height);
        let rows =
            project(doc, ranges, geometry.paint_rows(), geometry.wrap_cols, doc.tab_size.max(1));
        Self { rows, folds, headers: None, pinned: 0 }
    }

    /// Resolve scopes after the syntax tree has received this frame's edits.
    pub fn pin(
        &mut self,
        ui: &Ui,
        pane: Id,
        highlighter: &mut SyntaxHighlighter,
        doc: &EditorDocument,
        options: &Options,
        geometry: Geometry,
    ) {
        self.headers = options.editor_sticky_scroll_enabled.then(|| {
            sticky::prepare(
                ui,
                pane,
                Id::new((doc.id, doc.version, doc.language)),
                doc,
                highlighter,
                &self.rows,
                options,
                sticky::row_limit(geometry.editor.height(), geometry.line_height),
            )
        });
        self.pinned = self
            .headers
            .as_deref()
            .map_or(0, |headers| sticky::unobscured(headers, &self.rows, doc).len());
    }

    pub fn headers(&self) -> &[sticky::Header] {
        self.headers.as_deref().map_or(&[][..], |headers| &headers[..self.pinned])
    }

    pub fn fold_end(&self, line: usize) -> Option<usize> {
        fold_at(self.folds.as_deref()?, line)
    }
}

fn fold_at(folds: &[FoldRange], line: usize) -> Option<usize> {
    let index = folds.binary_search_by_key(&line, |range| range.start_line).ok()?;
    Some(folds[index].end_line)
}

/// A wheel step can land inside a collapsed block. Advance over its body on
/// downward motion, or expose its outer header on upward motion and restores.
fn snap_scroll(
    doc: &mut EditorDocument,
    folds: &[FoldRange],
    previous_top: usize,
    line_height: f32,
) {
    if folds.is_empty() || doc.folded_lines.is_empty() {
        return;
    }
    let total = doc.buffer.len_lines();
    let top = doc.scroll.first_visible_line.min(total - 1);
    for &header in doc.folded_lines.range(..top) {
        let Some(end) = fold_at(folds, header).filter(|&end| end >= top) else { continue };
        let first = if top > previous_top && end + 1 < total { end + 1 } else { header };
        doc.scroll.first_visible_line = first;
        doc.scroll.offset_y = first as f32 * line_height;
        break;
    }
}

/// Keep the scan bounded to the viewport even for a very long unbroken line.
/// A tab advances to the next stop relative to the start of each painted row.
fn project(
    doc: &EditorDocument,
    folds: &[FoldRange],
    limit: usize,
    wrap_cols: usize,
    tab_size: usize,
) -> Vec<Row> {
    let mut rows = Vec::with_capacity(limit);
    let total = doc.buffer.len_lines();
    let mut line = doc.scroll.first_visible_line.min(total - 1);
    while line < total && rows.len() < limit {
        let len = doc.buffer.line_len_chars(line);
        let mut start = 0;
        if wrap_cols != usize::MAX && len > wrap_cols / tab_size {
            let mut cells = 0;
            for (col, ch) in doc.buffer.rope().line(line).chars().take(len).enumerate() {
                if cells >= wrap_cols {
                    rows.push(Row { line, start, end: col, last: false });
                    if rows.len() == limit {
                        return rows;
                    }
                    start = col;
                    cells = 0;
                }
                cells += cell_width(ch, cells, tab_size);
            }
        }
        rows.push(Row { line, start, end: len, last: true });
        if doc.folded_lines.contains(&line) {
            line = fold_at(folds, line).unwrap_or(line);
        }
        line += 1;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_core::{DocumentId, LanguageId};

    fn document(source: &str) -> EditorDocument {
        EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, source)
    }

    #[test]
    fn folded_and_wrapped_rows_share_one_character_map() {
        let mut doc = document("top\r\nfn a() {\r\n  hidden\r\n}\r\nabcde\tЖ😀z\r\n\r\nend");
        doc.folded_lines.insert(1);
        doc.scroll.first_visible_line = 1;
        let folds = vsr_editor::compute_folding_ranges(&doc.buffer, doc.language);
        let rows = project(&doc, &folds, 10, 5, 4);
        assert_eq!(
            rows.iter().map(|r| (r.line, r.start, r.end)).collect::<Vec<_>>(),
            [(1, 0, 5), (1, 5, 8), (4, 0, 5), (4, 5, 7), (4, 7, 9), (5, 0, 0), (6, 0, 3)]
        );
        let origin = doc.buffer.line_to_char(4);
        assert!(!rows[2].owns(5));
        assert!(rows[3].owns(5));
        assert_eq!(rows[3].hit(&doc.buffer, 1.9, 4), origin + 5);
        assert_eq!(rows[3].hit(&doc.buffer, 2., 4), origin + 6);
        assert_eq!(rows[4].hit(&doc.buffer, 1., 4), origin + 8);
        assert_eq!(rows[4].hit(&doc.buffer, 99., 4), origin + 9);
        assert!(rows[4].owns(9));
        assert!(rows[5].owns(0));
    }

    #[test]
    fn wheel_and_restored_positions_never_start_in_collapsed_bodies() {
        let mut doc = document("head\nfn a() {\n if a {\n inner\n }\n}\ntail");
        doc.folded_lines.extend([1, 2]);
        let folds = vsr_editor::compute_folding_ranges(&doc.buffer, doc.language);
        for (previous, target, expected) in [(1, 2, 6), (6, 3, 1), (4, 4, 1), (0, 1, 1)] {
            doc.scroll.first_visible_line = target;
            doc.scroll.offset_y = target as f32 * 19.;
            snap_scroll(&mut doc, &folds, previous, 19.);
            assert_eq!(doc.scroll.first_visible_line, expected);
            assert_eq!(doc.scroll.offset_y, expected as f32 * 19.);
        }
    }

    #[test]
    fn only_project_rows_needed_for_a_long_line() {
        let doc = document(&"α".repeat(150_000));
        let rows = project(&doc, &[], 3, 25, 4);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].end, 75);
        assert!(!rows[2].last);
        let rows = project(&doc, &[], 3, usize::MAX, 4);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].hit(&doc.buffer, 3., 4), 3);
    }

    #[test]
    fn keyboard_page_excludes_clipped_rows_and_horizontal_thumb() {
        let mut geometry = Geometry {
            editor: Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000., 726.)),
            gutter: 68.,
            line_height: 19.,
            cell: 8.,
            wrap_cols: usize::MAX,
        };
        assert_eq!(geometry.paint_rows(), 40);
        assert_eq!(geometry.page_rows(), 37);
        geometry.wrap_cols = 80;
        assert_eq!(geometry.page_rows(), 38);
        geometry.editor.set_height(10.);
        assert_eq!(geometry.page_rows(), 1);
    }
}
