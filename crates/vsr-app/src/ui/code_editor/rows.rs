//! Shared geometry for painted rows, pointer hits and pinned scope headers.
//! Character ranges are relative to a logical line and never include its EOL.
use std::sync::Arc;

use egui::{Id, Rect, Ui};
use vsr_editor::{EditorDocument, FoldRange, TextBuffer};
use vsr_syntax::SyntaxHighlighter;

use super::{folding, sticky};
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
        let folds =
            if ui.rect_contains_pointer(geometry.gutter_rect()) || !doc.folded_lines.is_empty() {
                folding::ranges(ui, runtime, pane, doc)
            } else {
                None
            };
        let ranges = folds.as_deref().map_or(&[][..], Vec::as_slice);
        let revealed =
            !doc.folded_lines.is_empty() && folds.is_some() && unfold_target(ui, pane, doc, ranges);
        // When the context above a jump starts inside another fold, move
        // forward past that fold instead of back to a possibly distant header.
        let previous = if revealed { 0 } else { previous_top };
        snap_scroll(doc, ranges, previous, geometry.line_height);
        let start = wrapped_start(ui, pane, doc, geometry);
        let rows = project(
            doc,
            ranges,
            geometry.paint_rows(),
            geometry.wrap_cols,
            doc.tab_size.max(1),
            start,
        );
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

    pub fn folds_pending(&self, doc: &EditorDocument) -> bool {
        !doc.folded_lines.is_empty() && self.folds.is_none()
    }
}

fn fold_at(folds: &[FoldRange], line: usize) -> Option<usize> {
    let index = folds.binary_search_by_key(&line, |range| range.start_line).ok()?;
    Some(folds[index].end_line)
}

/// Keep the request until the matching fold scan finishes, including when
/// large documents are scanned off the UI thread.
pub(super) fn request_unfold(ui: &Ui, pane: Id, doc: &EditorDocument) {
    if !doc.folded_lines.is_empty() {
        let slot = pane.with(("reveal-folds", doc.id));
        ui.data_mut(|d| d.insert_temp(slot, (doc.version, doc.cursor_position())));
    }
}

fn unfold_target(ui: &Ui, pane: Id, doc: &mut EditorDocument, folds: &[FoldRange]) -> bool {
    let slot = pane.with(("reveal-folds", doc.id));
    let Some((version, target)) = ui.data_mut(|d| d.remove_temp::<(u64, vsr_core::Position)>(slot))
    else {
        return false;
    };
    if doc.version != version || doc.cursor_position() != target {
        return false;
    }
    // A keyboard command can add several carets in one frame. Do not let
    // hidden secondaries silently edit a collapsed block. The document
    // keeps non-overlapping selections in source order.
    let rows: Vec<_> = doc.cursors.iter().map(|c| doc.buffer.char_to_line(c.head)).collect();
    doc.folded_lines.retain(|&line| {
        let index = rows.partition_point(|&row| row <= line);
        rows.get(index).is_none_or(|&target| fold_at(folds, line).is_none_or(|end| end < target))
    });
    true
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

#[derive(Clone, Copy)]
pub(super) struct WrappedStart {
    version: u64,
    top: usize,
    layout: Id,
    caret: vsr_core::Position,
    pub start: usize,
}

fn wrap_layout(doc: &EditorDocument, geometry: Geometry) -> Id {
    Id::new((geometry.wrap_cols, geometry.page_rows(), doc.tab_size))
}

fn remember_start(ui: &Ui, pane: Id, doc: &EditorDocument, geometry: Geometry, start: usize) {
    let anchor = WrappedStart {
        version: doc.version,
        top: doc.scroll.first_visible_line,
        layout: wrap_layout(doc, geometry),
        caret: doc.cursor_position(),
        start,
    };
    ui.data_mut(|d| d.insert_temp(pane.with(("wrapped-start", doc.id)), anchor));
}

/// Keep an explicit jump visible across a resize or a return to the tab.
/// A manual scroll or a newer cursor must not revive the old jump.
pub(super) fn restore_wrapped(ui: &Ui, pane: Id, doc: &mut EditorDocument, geometry: Geometry) {
    let slot = pane.with(("wrapped-start", doc.id));
    let Some(anchor) = ui.data(|d| d.get_temp::<WrappedStart>(slot)) else { return };
    if anchor.layout != wrap_layout(doc, geometry)
        && anchor.version == doc.version
        && anchor.top == doc.scroll.first_visible_line
        && anchor.caret == doc.cursor_position()
    {
        reveal_wrapped(ui, pane, doc, geometry);
        doc.scroll.offset_y = doc.scroll.first_visible_line as f32 * geometry.line_height;
    }
}

fn wrapped_start(ui: &Ui, pane: Id, doc: &EditorDocument, geometry: Geometry) -> usize {
    let slot = pane.with(("wrapped-start", doc.id));
    let Some(anchor) = ui.data(|d| d.get_temp::<WrappedStart>(slot)) else { return 0 };
    if anchor.version == doc.version
        && anchor.top == doc.scroll.first_visible_line
        && anchor.layout == wrap_layout(doc, geometry)
    {
        anchor.start
    } else {
        ui.data_mut(|d| d.remove::<WrappedStart>(slot));
        0
    }
}

pub(super) struct WrappedOrigin {
    top: usize,
    start: usize,
    caret: vsr_core::Position,
    version: u64,
}

impl WrappedOrigin {
    pub fn capture(ui: &Ui, pane: Id, doc: &EditorDocument, geometry: Geometry) -> Self {
        Self {
            top: doc.scroll.first_visible_line,
            start: wrapped_start(ui, pane, doc, geometry),
            caret: doc.cursor_position(),
            version: doc.version,
        }
    }

    pub fn after_input(
        self,
        ui: &Ui,
        pane: Id,
        doc: &mut EditorDocument,
        geometry: Geometry,
        journal: &[vsr_editor::JournalEntry],
    ) {
        if self.version == doc.version && self.caret == doc.cursor_position() {
            return;
        }
        // Edits starting at or after a continuation cannot change the wrapping
        // of its prefix. Keep that origin instead of re-scanning the whole line.
        if self.start != 0
            && self.top == doc.scroll.first_visible_line
            && self.top < doc.buffer.len_lines()
            && self.start < doc.buffer.line_len_chars(self.top)
            && !journal.is_empty()
        {
            let boundary = doc.buffer.line_to_char(self.top) + self.start;
            if journal.iter().all(|edit| edit.start_char >= boundary) {
                remember_start(ui, pane, doc, geometry, self.start);
            }
        }
        reveal_wrapped(ui, pane, doc, geometry);
        if self.top != doc.scroll.first_visible_line {
            doc.scroll.offset_y = doc.scroll.first_visible_line as f32 * geometry.line_height;
        }
    }
}

/// A wrapped line can occupy many screens. On a jump, find its row boundary
/// once and keep that same origin for painting and pointer hit testing.
pub(super) fn reveal_wrapped(ui: &Ui, pane: Id, doc: &mut EditorDocument, geometry: Geometry) {
    reveal_wrapped_at(ui, pane, doc, geometry, doc.cursor_position());
}

pub(super) fn reveal_wrapped_at(
    ui: &Ui,
    pane: Id,
    doc: &mut EditorDocument,
    geometry: Geometry,
    pos: vsr_core::Position,
) {
    let start = wrapped_start(ui, pane, doc, geometry);
    let tab = doc.tab_size.max(1);
    let page = geometry.page_rows();
    let cols = geometry.wrap_cols;
    if project(doc, &[], page, cols, tab, start)
        .iter()
        .any(|r| r.line == pos.line && r.owns(pos.character))
    {
        remember_start(ui, pane, doc, geometry, start);
        return;
    }
    let origin =
        if doc.scroll.first_visible_line == pos.line && pos.character >= start { start } else { 0 };
    doc.scroll.first_visible_line = pos.line;
    let mut starts = std::collections::VecDeque::from([origin]);
    let mut cells = 0;
    let count = (pos.character + 1).min(doc.buffer.line_len_chars(pos.line));
    for (offset, ch) in doc.buffer.rope().line(pos.line).slice(origin..count).chars().enumerate() {
        let col = origin + offset;
        if cells >= cols {
            if starts.len() == page.min(4) {
                starts.pop_front();
            }
            starts.push_back(col);
            cells = 0;
        }
        cells += cell_width(ch, cells, tab);
    }
    remember_start(ui, pane, doc, geometry, starts[0]);
}

/// Keep the scan bounded to the viewport even for a very long unbroken line.
/// A tab advances to the next stop relative to the start of each painted row.
fn project(
    doc: &EditorDocument,
    folds: &[FoldRange],
    limit: usize,
    wrap_cols: usize,
    tab_size: usize,
    first_char: usize,
) -> Vec<Row> {
    let mut rows = Vec::with_capacity(limit);
    let total = doc.buffer.len_lines();
    let mut line = doc.scroll.first_visible_line.min(total - 1);
    while line < total && rows.len() < limit {
        let len = doc.buffer.line_len_chars(line);
        let mut start = if rows.is_empty() { first_char.min(len) } else { 0 };
        if wrap_cols != usize::MAX && len > wrap_cols / tab_size {
            let mut cells = 0;
            let origin = start;
            for (offset, ch) in doc.buffer.rope().line(line).slice(origin..len).chars().enumerate()
            {
                let col = origin + offset;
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
    fn folding_commands_project_only_visible_rows_and_keep_the_caret_visible() {
        use super::super::commands::Action;
        let mut doc = document("one {\r\n  two {\r\n    🦀\r\n  }\r\n}\r\nlast");
        let folds = doc.folding_ranges();
        let visible = |doc: &EditorDocument| {
            let rows = project(doc, &folds, 20, usize::MAX, 4, 0);
            assert!(rows.iter().any(|r| r.line == doc.cursor_position().line));
            rows.into_iter().map(|r| r.line).collect::<Vec<_>>()
        };
        doc.set_cursor_position(vsr_core::Position::new(2, 5));
        folding::change(&mut doc, Action::Fold, &folds).unwrap();
        assert_eq!(visible(&doc), [0, 1, 4, 5]);
        folding::change(&mut doc, Action::FoldAll, &folds).unwrap();
        assert_eq!(visible(&doc), [0, 5]);
        folding::change(&mut doc, Action::Unfold, &folds).unwrap();
        assert_eq!(visible(&doc), [0, 1, 4, 5]);
        doc.set_cursor_position(vsr_core::Position::new(1, 2));
        folding::change(&mut doc, Action::Unfold, &folds).unwrap();
        assert_eq!(visible(&doc), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn folded_and_wrapped_rows_share_one_character_map() {
        let mut doc = document("top\r\nfn a() {\r\n  hidden\r\n}\r\nabcde\tЖ😀z\r\n\r\nend");
        doc.folded_lines.insert(1);
        doc.scroll.first_visible_line = 1;
        let folds = vsr_editor::compute_folding_ranges(&doc.buffer, doc.language);
        let rows = project(&doc, &folds, 10, 5, 4, 0);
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
    fn definition_navigation_ignores_stale_unfold_requests() {
        let mut doc = document("fn a() {\n  target\n}\n");
        doc.folded_lines.insert(0);
        let folds = vsr_editor::compute_folding_ranges(&doc.buffer, doc.language);
        let pane = Id::new("fold-test");
        let target = vsr_core::Position::new(1, 2);
        let _ = egui::Context::default().run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                doc.set_cursor_position(target);
                request_unfold(ui, pane, &doc);
                doc.set_cursor_position(vsr_core::Position::zero());
                assert!(!unfold_target(ui, pane, &mut doc, &folds));
                doc.set_cursor_position(target);
                request_unfold(ui, pane, &doc);
                doc.insert_text("a");
                doc.set_cursor_position(target);
                assert!(!unfold_target(ui, pane, &mut doc, &folds));
                assert!(doc.folded_lines.contains(&0));
            });
        });
    }

    #[test]
    fn definition_navigation_wraps_tabs_and_keeps_hit_testing_at_the_visible_origin() {
        let prefix = "🌍Ж\t".repeat(100);
        let mut doc = document(&format!("head\n{prefix}target\ntail"));
        let col = prefix.chars().count();
        doc.set_cursor_position(vsr_core::Position::new(1, col));
        let geo = Geometry {
            editor: Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200., 80.)),
            gutter: 50.,
            line_height: 20.,
            cell: 8.,
            wrap_cols: 12,
        };
        let pane = Id::new("wrap-test");
        let _ = egui::Context::default().run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                reveal_wrapped(ui, pane, &mut doc, geo);
                let start = wrapped_start(ui, pane, &doc, geo);
                assert!(start > 0);
                let rows =
                    project(&doc, &[], geo.page_rows(), geo.wrap_cols, doc.tab_size.max(1), start);
                let row = rows.iter().find(|r| r.line == 1 && r.owns(col)).unwrap();
                assert_eq!(
                    row.hit(&doc.buffer, 0., doc.tab_size.max(1)),
                    doc.buffer.line_to_char(1) + row.start
                );
                let geo = Geometry { wrap_cols: 7, ..geo };
                restore_wrapped(ui, pane, &mut doc, geo);
                let start = wrapped_start(ui, pane, &doc, geo);
                let rows =
                    project(&doc, &[], geo.page_rows(), geo.wrap_cols, doc.tab_size.max(1), start);
                assert!(rows.iter().any(|r| r.line == 1 && r.owns(col)));
                assert_eq!(doc.cursor_position(), vsr_core::Position::new(1, col));
                doc.scroll.first_visible_line = 2;
                assert_eq!(wrapped_start(ui, pane, &doc, geo), 0);
                doc.scroll.first_visible_line = 1;
                assert_eq!(wrapped_start(ui, pane, &doc, geo), 0);
            });
        });
    }

    #[test]
    fn only_project_rows_needed_for_a_long_line() {
        let doc = document(&"α".repeat(150_000));
        let rows = project(&doc, &[], 3, 25, 4, 0);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].end, 75);
        assert!(!rows[2].last);
        let rows = project(&doc, &[], 3, usize::MAX, 4, 0);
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
