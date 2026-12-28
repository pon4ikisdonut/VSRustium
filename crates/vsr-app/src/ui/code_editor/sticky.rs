//! Sticky scope headers. Painting over the viewport keeps its scroll range,
//! wrap positions and pointer coordinates unchanged.

use egui::{pos2, Align2, FontId, Id, Rect, Sense, Ui};
use vsr_core::LanguageId;
use vsr_editor::{EditorDocument, TextBuffer};
use vsr_syntax::{HighlightSpan, SyntaxHighlighter};

use super::{line_number, paint_highlighted_row, rows::Row, FULL_SYNTAX_LIMIT};
use crate::{folder_settings::Options, theme::ThemePalette};

const MAX_ROWS: usize = 5;
const INDENT_LOOKBACK: usize = 256;
const MAX_HEADER_CHARS: usize = 2048;

pub(super) struct Header {
    line: usize,
    text: String,
    byte: usize,
    spans: Vec<HighlightSpan>,
}

/// Leave at least three quarters of a small pane for editable text.
pub(super) fn row_limit(height: f32, line_height: f32) -> usize {
    ((height / (4.0 * line_height)) as usize).min(MAX_ROWS)
}

/// The fallback examines only short prefixes and walks back a fixed distance.
/// Do not interpret a bare indent after a comment or continuation as a scope.
fn indent_header(
    buffer: &TextBuffer,
    line: usize,
    next: usize,
    lower: usize,
    tab_size: usize,
) -> Option<usize> {
    let indent = |line| {
        let mut col = 0;
        for ch in buffer.line_slice(line)?.chars().take(256) {
            match ch {
                ' ' => col += 1,
                '\t' => col += tab_size - col % tab_size,
                '\r' | '\n' => return None,
                _ => return Some(col),
            }
        }
        None
    };
    let mut depth = match (indent(line), indent(next)) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b)?,
    };
    let mut header = None;
    for i in (lower..line).rev().take(INDENT_LOOKBACK) {
        if depth == 0 {
            break;
        }
        let Some(col) = indent(i).filter(|&col| col < depth) else {
            continue;
        };
        let prefix: String = buffer.line_slice(i)?.chars().take(256).collect();
        let code = prefix.trim();
        if code.starts_with("//") || code.starts_with('#') || code.starts_with("/*") {
            continue;
        }
        depth = col;
        if code.ends_with(['{', '[', ':']) || code.ends_with(" do") || code.ends_with(" then") {
            header = Some(i);
        }
    }
    header
}

/// A pinned parent can cover a child declaration that is still in the
/// viewport. Test each projected row, including where its next body row lies.
fn headers(
    doc: &EditorDocument,
    highlighter: &mut SyntaxHighlighter,
    visible: &[usize],
    tab_size: usize,
    full_text: Option<&str>,
) -> Vec<Header> {
    let mut rows = Vec::new();
    let mut lower = 0;
    let buffer = &doc.buffer;
    for pair in visible.windows(2).take(MAX_ROWS) {
        let (anchor, next) = (pair[0], pair[1]);
        let byte = buffer.line_to_byte(anchor);
        let next_byte = buffer.line_to_byte(next);
        let scopes = full_text
            .and_then(|_| highlighter.enclosing_scopes(doc.id, doc.version, doc.language, byte));
        let header = match scopes {
            Some(scopes) => scopes
                .iter()
                .filter(|scope| scope.start < byte && scope.end > next_byte)
                .map(|scope| buffer.byte_to_pos(scope.start).line)
                .find(|&line| line >= lower),
            None => indent_header(buffer, anchor, next, lower, tab_size),
        };
        let Some(line) = header else { break };
        let start = buffer.line_to_char(line);
        let len = buffer.line_len_chars(line).min(MAX_HEADER_CHARS);
        let text = buffer.slice_chars(start, start + len);
        let byte = buffer.line_to_byte(line);
        let spans = if let Some(source) = full_text {
            highlighter.highlight_document_range(
                doc.id,
                doc.version,
                doc.language,
                source,
                byte,
                byte + text.len(),
            )
        } else {
            super::highlight_fragment(highlighter, doc.language, &text, byte)
        };
        rows.push(Header { line, text, byte, spans });
        lower = line + 1;
    }
    rows
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    ui: &Ui,
    pane: Id,
    version: Id,
    doc: &EditorDocument,
    highlighter: &mut SyntaxHighlighter,
    rows: &[Row],
    options: &Options,
    max_rows: usize,
) -> std::sync::Arc<Vec<Header>> {
    let mut lines = [0; MAX_ROWS + 1];
    let visible = &mut lines[..rows.len().min(max_rows + 1)];
    for (line, row) in visible.iter_mut().zip(rows) {
        *line = row.line;
    }
    let visible = &*visible;
    let tab_size = options.editor_tab_size.max(1);
    super::cached(ui, pane.with("sticky"), version.with((visible, tab_size)), || {
        if visible.len() < 2 || visible[0] == 0 || doc.language == LanguageId::PlainText {
            return Vec::new();
        }
        let text = (doc.buffer.len_bytes() <= FULL_SYNTAX_LIMIT)
            .then(|| super::cached(ui, pane.with("text"), version, || doc.buffer.text()));
        headers(doc, highlighter, visible, tab_size, text.as_ref().map(|s| s.as_str()))
    })
}

/// Never cover the caret when navigating or extending a selection upward.
pub(super) fn unobscured<'a>(
    rows: &'a [Header],
    visible: &[Row],
    doc: &EditorDocument,
) -> &'a [Header] {
    let count = rows
        .iter()
        .zip(visible)
        .take_while(|(row, visual)| {
            if doc.folded_lines.contains(&row.line) {
                return false;
            }
            let start = doc.buffer.line_to_char(visual.line);
            !doc.cursors
                .iter()
                .any(|cursor| cursor.head.checked_sub(start).is_some_and(|col| visual.owns(col)))
        })
        .count();
    &rows[..count]
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    ui: &Ui,
    pane: Id,
    doc: &EditorDocument,
    rows: &[Header],
    p: &ThemePalette,
    semantic: &super::Highlights,
    options: &Options,
    editor: Rect,
    text_left: f32,
    line_height: f32,
    char_width: f32,
    font: &FontId,
) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    let mut overlay = editor;
    overlay.set_height(line_height * rows.len() as f32);
    let painter = ui.painter_at(overlay);
    let text_painter =
        ui.painter_at(Rect::from_min_max(pos2(text_left, editor.top()), overlay.max));
    let mut target = None;
    let active = doc.cursor_position().line;
    for (index, header) in rows.iter().enumerate() {
        let top = editor.top() + line_height * index as f32;
        let rect =
            Rect::from_min_max(pos2(editor.left(), top), pos2(editor.right(), top + line_height));
        // An independent click-and-drag owner prevents clicks on these line
        // numbers from toggling a breakpoint or selecting the underlying text.
        let response = ui
            .interact(rect, pane.with(("sticky-row", doc.id, header.line)), Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.clicked() {
            target = Some(header.line.saturating_sub(index));
        }
        if response.hovered() {
            painter.rect_filled(rect, 0., p.list_hover_bg);
        }
        if let Some(number) = line_number(options.editor_line_numbers, header.line, active) {
            painter.text(
                pos2(text_left - 16., rect.center().y),
                Align2::RIGHT_CENTER,
                number,
                font.clone(),
                if header.line == active {
                    p.editor_line_number_active_fg
                } else {
                    p.editor_line_number_fg
                },
            );
        }
        paint_highlighted_row(
            &text_painter,
            p,
            doc.language,
            &header.text,
            header.byte,
            &header.spans,
            semantic,
            &[],
            &[],
            text_left + 6. - doc.scroll.offset_x,
            top,
            line_height,
            char_width,
            options.editor_tab_size.max(1),
            font,
            options.editor_render_whitespace,
            0,
        );
    }
    painter.rect_filled(
        Rect::from_min_max(pos2(overlay.left(), overlay.bottom() - 1.), overlay.max),
        0.,
        p.border,
    );
    target
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_core::DocumentId;
    use vsr_editor::Cursor;

    #[test]
    fn nested_headers_use_the_visible_body_and_leave_carets_exposed() {
        let source = "class Пример:\r\n    def метод(self):\r\n        x = '🌲'\r\n        y = 2\r\n        return x\r\noutside = 3\r\n";
        let mut doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Python, source);
        let mut syntax = SyntaxHighlighter::new();
        syntax.reparse(doc.id, doc.version, doc.language, source, None).expect("parse");
        let visible = [1, 2, 3, 4, 5];
        let rows = headers(&doc, &mut syntax, &visible, 4, Some(source));
        assert_eq!(rows.iter().map(|row| row.line).collect::<Vec<_>>(), [0, 1]);
        assert_eq!(rows[1].text, "    def метод(self):");
        assert!(!rows[1].spans.is_empty());
        assert!(headers(&doc, &mut syntax, &[4, 5], 4, Some(source)).is_empty());
        let visible = visible.map(|line| Row {
            line,
            start: 0,
            end: doc.buffer.line_len_chars(line),
            last: true,
        });
        doc.cursors.push(Cursor::selection(0, doc.buffer.line_to_char(2)));
        assert_eq!(unobscured(&rows, &visible, &doc).len(), 1);
        doc.folded_lines.insert(0);
        assert!(unobscured(&rows, &visible, &doc).is_empty());
    }

    #[test]
    fn large_cpp_header_keeps_the_same_token_colors_as_the_body() {
        let declaration = "int render_total(int book_count) {";
        let body = format!("{declaration}\r\n    book_count++;\r\n    book_count++;\r\n    return book_count;\r\n}}\r\n");
        let prefix = format!("//{}\r\n", "🌍".repeat(FULL_SYNTAX_LIMIT / 4));
        let source = format!("{prefix}{body}");
        let doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Cpp, &source);
        let mut syntax = SyntaxHighlighter::new();
        let pinned = headers(&doc, &mut syntax, &[3, 4], 4, None);
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].byte, prefix.len());
        assert_eq!(pinned[0].text, declaration);
        // The visible viewport parses a slice with the function body in it.
        let mut expected = syntax.highlight_range(doc.language, &body, 0, declaration.len());
        let parameter = declaration.find("book_count").unwrap();
        assert!(expected.iter().any(|s| s.byte_start == parameter && s.byte_end == parameter + 10));
        for span in &mut expected {
            span.byte_start += prefix.len();
            span.byte_end += prefix.len();
        }
        assert_eq!(pinned[0].spans, expected);
    }

    #[test]
    fn fallback_limits_work_and_handles_tabs_and_unicode() {
        let source = format!(
            "fn {} {{\n\t// fake {{\n\tif ok {{\n{}\t}}\n}}",
            "漢".repeat(200_000),
            "\t\tgo();\n".repeat(300)
        );
        let doc = EditorDocument::from_text(DocumentId(1), None, LanguageId::Rust, &source);
        let mut syntax = SyntaxHighlighter::new();
        let rows = headers(&doc, &mut syntax, &[3, 4, 5, 6], 4, None);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, "\tif ok {");
        let header = &rows[0];
        let offset = source.find(&header.text).unwrap();
        assert!(offset > FULL_SYNTAX_LIMIT);
        assert_eq!(header.byte, offset);
        assert!(!header.spans.is_empty());
        for span in &header.spans {
            assert_eq!(
                &source[span.byte_start..span.byte_end],
                &header.text[span.byte_start - offset..span.byte_end - offset]
            );
        }
        assert!(headers(&doc, &mut syntax, &[270, 271], 4, None).is_empty());
        assert_eq!(row_limit(60., 19.), 0);
        assert_eq!(row_limit(160., 19.), 2);
        assert_eq!(row_limit(800., 19.), 5);
    }
}
