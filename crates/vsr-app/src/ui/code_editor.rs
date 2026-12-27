//! Custom GPU-accelerated virtual-viewport code editor widget.
//!
//! Draws only visible lines for constant-time frame cost even on 100k+ line files.

use egui::{
    pos2, Align2, Color32, CornerRadius, Event, FontId, Key, Modifiers, Painter, Rect, Sense,
    Shape, Stroke, StrokeKind, Ui,
};
use vsr_config::{LineNumbers, RenderWhitespace, WordWrap};
use vsr_core::{DiagnosticSeverity, LanguageId, NotificationLevel, Position};
use vsr_editor::{
    colorize_brackets_in_lines, BracketColorSpan, Cursor, EditorDocument, FindEngine,
    GitDiffMarker, JournalEntry,
};
use vsr_syntax::HighlightKind;

use crate::actions::{copy_to_clipboard, read_from_clipboard};
use crate::state::{TabContent, VsrAppState};
use crate::theme::ThemePalette;

/// Fraction of the editor monospace cell width used by one minimap column at
/// scale 1. Minimap glyphs render ~10x smaller than editor text; at the default
/// 14pt font this yields ~0.84px per column, matching the previous fixed
/// per-character minimap rendering.
const MINIMAP_COLUMN_CELL_RATIO: f32 = 0.1;

/// Horizontal padding around minimap content (left inset + right margin).
const MINIMAP_H_PADDING: f32 = 12.0;

/// Clamp bounds keeping the minimap usable at extreme settings.
const MINIMAP_MIN_WIDTH: f32 = 48.0;
const MINIMAP_MAX_WIDTH: f32 = 320.0;

/// Pure geometry: width in logical pixels of one minimap character column,
/// derived from the editor monospace cell width and `editor.minimap.scale`.
/// Scale is clamped to `1..=4` (settings store it as a `u8`; VS Code's default
/// is 1). The result never drops below a visible fraction of a pixel.
#[must_use]
pub fn minimap_column_width(char_width: f32, scale: u8) -> f32 {
    let scale = f32::from(scale).clamp(1.0, 4.0);
    (char_width * MINIMAP_COLUMN_CELL_RATIO * scale).max(0.25)
}

/// Pure geometry: total minimap width in logical pixels, derived from the
/// editor monospace cell width, `editor.minimap.maxColumn` (default 120), and
/// `editor.minimap.scale` (default 1). The minimap shows up to `max_column`
/// characters per line; `max_column` of 0 is treated as 1. The result is
/// clamped to [`MINIMAP_MIN_WIDTH`]..=[`MINIMAP_MAX_WIDTH`] so the editor keeps
/// a usable viewport at extreme settings.
#[must_use]
pub fn minimap_width(char_width: f32, max_column: usize, scale: u8) -> f32 {
    let content =
        max_column.max(1) as f32 * minimap_column_width(char_width, scale) + MINIMAP_H_PADDING;
    content.clamp(MINIMAP_MIN_WIDTH, MINIMAP_MAX_WIDTH)
}

/// LSP `didChange` payload planned for a single editor frame.
struct PlannedLspChange {
    /// Document version to send (the post-edit version).
    version: u64,
    /// Incremental UTF-16 ranged edits rebuilt from the drained journal.
    changes: Vec<vsr_lsp::LspTextEdit>,
    /// Full document text, used by the full-sync fallback in
    /// [`crate::lsp_host::LspHost::did_change_incremental`] when the server does
    /// not advertise incremental sync or the journal is empty.
    full_text: String,
}

/// Plans the LSP `didChange` notification for one editor frame.
///
/// `version_before` is the document version captured at the top of [`show`],
/// *before* keyboard input is handled. App-level commands (undo/redo, comment
/// toggle, delete/line commands) may mutate the document **before** that
/// capture, so their journal entries are drained while `post_ver ==
/// version_before`. Those entries must still be reported — the server has not
/// seen them — so a nonempty drained journal triggers a notification even
/// without a version delta. Returns `None` only when there is nothing to send
/// (no version change and an empty journal), which guarantees at most one
/// notification per frame: when a command edit and keyboard input land in the
/// same frame, both are covered by a single plan whose journal entries are
/// applied to the server in sequential order.
fn plan_lsp_did_change(
    version_before: u64,
    post_ver: u64,
    journal_entries: &[JournalEntry],
    full_text: Option<&str>,
) -> Option<PlannedLspChange> {
    if post_ver == version_before && journal_entries.is_empty() {
        return None;
    }
    let full_text = full_text?.to_owned();
    let changes = journal_entries
        .iter()
        .map(|entry| {
            vsr_lsp::LspTextEdit::new(
                vsr_lsp::LspRange {
                    start: vsr_lsp::LspPosition {
                        line: entry.start_pos_utf16.line as u32,
                        character: entry.start_pos_utf16.character as u32,
                    },
                    end: vsr_lsp::LspPosition {
                        line: entry.end_pos_utf16.line as u32,
                        character: entry.end_pos_utf16.character as u32,
                    },
                },
                entry.new_text.clone(),
            )
        })
        .collect();
    Some(PlannedLspChange { version: post_ver, changes, full_text })
}

/// Renders the custom code editor for `state.tabs[tab_idx]`.
pub fn show(state: &mut VsrAppState, ui: &mut Ui, tab_idx: usize, is_primary: bool) {
    let p = state.palette.clone();
    let font_size = state.settings.editor_font_size.clamp(9.0, 36.0);
    let line_height = (font_size * 1.48).round();
    let font_id = FontId::monospace(font_size);
    // Measure monospace cell width reliably from egui font layout
    let char_width = ui.fonts(|f| f.glyph_width(&font_id, 'M')).max(font_size * 0.56);
    let show_minimap = state.settings.editor_minimap_enabled;
    let line_numbers_mode = state.settings.editor_line_numbers;
    let render_ws = state.settings.editor_render_whitespace;
    let tab_size = state.settings.editor_tab_size.max(1);
    let ctx = ui.ctx().clone();

    if is_primary {
        state.validate_snippet_session(tab_idx);
    }

    let avail_rect = ui.available_rect_before_wrap();
    // Minimap geometry derives from `editor.minimap.maxColumn`/`scale` (defaults
    // 120 and 1); the minimap never takes more than half the available width.
    let minimap_cell_w = minimap_column_width(char_width, state.settings.editor_minimap_scale);
    let minimap_w = if show_minimap && avail_rect.width() > 300.0 {
        minimap_width(
            char_width,
            state.settings.editor_minimap_max_column,
            state.settings.editor_minimap_scale,
        )
        .min(avail_rect.width() * 0.5)
    } else {
        0.0
    };
    let editor_rect = Rect::from_min_max(
        avail_rect.left_top(),
        pos2(avail_rect.right() - minimap_w, avail_rect.bottom()),
    );
    let minimap_rect =
        Rect::from_min_max(pos2(editor_rect.right(), avail_rect.top()), avail_rect.right_bottom());

    let response = ui.allocate_rect(avail_rect, Sense::click_and_drag());
    let editor_id = ui.id().with(("vsr_code_editor", tab_idx, is_primary));

    if response.clicked() || response.drag_started() {
        let ptr = ui.input(|i| i.pointer.interact_pos());
        if let Some(pos) = ptr {
            if editor_rect.contains(pos) {
                ui.memory_mut(|m| m.request_focus(editor_id));
                state.editor_focused = true;
                state.terminal_focused = false;
                state.debug_console_focused = false;
            }
        }
    }

    let has_focus = is_primary
        && state.editor_focused
        && !state.terminal_focused
        && !state.debug_console_focused
        && !state.lsp_picker_open()
        && !state.find_bar.open
        && matches!(state.overlay, crate::state::Overlay::None);

    // Draw background
    let painter = ui.painter_at(editor_rect);
    painter.rect_filled(editor_rect, CornerRadius::ZERO, p.editor_bg);

    let (
        total_lines,
        gutter_w,
        first_line,
        visible_lines,
        visible_text,
        visible_byte_start,
        visible_byte_end,
        doc_id,
        doc_ver,
        doc_lang,
    ) = {
        let Some(TabContent::Editor(doc)) = state.tabs.get(tab_idx).map(|t| &t.content) else {
            return;
        };
        let total = doc.buffer.len_lines().max(1);
        let digits = ((total as f64).log10().floor() as usize + 1).max(3);
        let gw = match line_numbers_mode {
            LineNumbers::Off => 28.0,
            _ => 34.0 + (digits as f32) * char_width + 14.0,
        };
        let vis = ((editor_rect.height() / line_height).ceil() as usize + 1).max(1);
        let first = doc.scroll.first_visible_line.min(total.saturating_sub(1));
        let last = (first + vis).min(total);
        let b_start = doc.buffer.line_to_byte(first);
        let b_end =
            if last >= total { doc.buffer.len_bytes() } else { doc.buffer.line_to_byte(last) };
        // Highlight only visible viewport slice (plus modest context for tree-sitter cache if small)
        let text_slice = if doc.buffer.len_bytes() <= 512 * 1024 {
            (doc.buffer.text(), b_start, b_end)
        } else {
            let s = doc.buffer.slice_bytes(b_start, b_end);
            (s, 0, b_end.saturating_sub(b_start))
        };
        (
            total,
            gw,
            first,
            vis,
            text_slice.0,
            text_slice.1,
            text_slice.2,
            doc.id,
            doc.version,
            doc.language,
        )
    };

    // Mouse wheel scroll inside editor
    if ui.rect_contains_pointer(editor_rect) {
        let scroll_delta = ui.input(|i| i.smooth_scroll_delta);
        if scroll_delta.y.abs() > 0.1 || scroll_delta.x.abs() > 0.1 {
            if let Some(TabContent::Editor(doc)) =
                state.tabs.get_mut(tab_idx).map(|t| &mut t.content)
            {
                let max_offset = (total_lines.saturating_sub(1) as f32) * line_height;
                doc.scroll.offset_y = (doc.scroll.offset_y - scroll_delta.y).clamp(0.0, max_offset);
                doc.scroll.first_visible_line =
                    (doc.scroll.offset_y / line_height).floor() as usize;
                doc.scroll.offset_x = (doc.scroll.offset_x - scroll_delta.x).max(0.0);
            }
        }
    }

    let text_origin_x = editor_rect.left() + gutter_w;
    let first_line = state
        .tabs
        .get(tab_idx)
        .and_then(|t| match &t.content {
            TabContent::Editor(d) => {
                Some(d.scroll.first_visible_line.min(total_lines.saturating_sub(1)))
            }
            _ => None,
        })
        .unwrap_or(first_line);

    let scroll_x = state
        .tabs
        .get(tab_idx)
        .and_then(|t| match &t.content {
            TabContent::Editor(d) => Some(d.scroll.offset_x),
            _ => None,
        })
        .unwrap_or(0.0);

    // Handle pointer clicks, double-clicks, drags, and gutter breakpoint clicks
    if is_primary {
        handle_pointer_interaction(
            state,
            ui,
            tab_idx,
            editor_rect,
            gutter_w,
            line_height,
            char_width,
            first_line,
            scroll_x,
        );
    }

    // Handle keyboard editing when focused (and track edits for LSP didChange + incremental syntax)
    let version_before = doc_ver;
    if has_focus {
        handle_keyboard_input(state, ui, &ctx, tab_idx, visible_lines);
    }

    // Drain pending syntax edits for true incremental Tree-sitter reparse & send LSP didChange
    let (pending_syntax_edits, journal_entries, post_ver, doc_path_opt, updated_text_opt) = {
        if let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) {
            let edits = doc.take_pending_syntax_edits();
            let journal = doc.take_journal();
            let v = doc.version;
            let p_opt = doc.path.clone();
            let t_opt = if v != version_before || !edits.is_empty() || !journal.is_empty() {
                Some(doc.buffer.text())
            } else {
                None
            };
            (edits, journal, v, p_opt, t_opt)
        } else {
            (Vec::new(), Vec::new(), doc_ver, None, None)
        }
    };

    // Send LSP didChange whenever the drained journal is nonempty or the
    // version actually changed; `plan_lsp_did_change` returns `None` otherwise,
    // so no duplicate notification is ever sent.
    if let Some(path) = &doc_path_opt {
        if let Some(plan) = plan_lsp_did_change(
            version_before,
            post_ver,
            &journal_entries,
            updated_text_opt.as_deref(),
        ) {
            state.lsp_host.did_change_incremental(
                path,
                doc_lang,
                plan.version as i32,
                plan.changes,
                plan.full_text,
            );
        }
    }

    // Compute syntax highlight spans for the visible viewport range (incremental when edits exist)
    let hl_text = updated_text_opt.as_deref().unwrap_or(&visible_text);
    let spans = if hl_text.len() <= 512 * 1024 {
        if !pending_syntax_edits.is_empty() {
            let syntax_edits: Vec<vsr_syntax::SyntaxEdit> = pending_syntax_edits
                .into_iter()
                .map(|e| vsr_syntax::SyntaxEdit {
                    start_byte: e.start_byte,
                    old_end_byte: e.old_end_byte,
                    new_end_byte: e.new_end_byte,
                    start_pos: e.start_pos,
                    old_end_pos: e.old_end_pos,
                    new_end_pos: e.new_end_pos,
                })
                .collect();
            let _ = state.highlighter.reparse_with_edits(
                doc_id,
                post_ver,
                doc_lang,
                hl_text,
                &syntax_edits,
            );
        }
        state.highlighter.highlight_document_range(
            doc_id,
            post_ver,
            doc_lang,
            hl_text,
            visible_byte_start,
            visible_byte_end.min(hl_text.len()),
        )
    } else {
        state.highlighter.highlight_range(doc_lang, &visible_text, 0, visible_text.len())
    };
    let is_slice_relative = visible_text.len() > 512 * 1024
        || (visible_byte_start == 0
            && state
                .tabs
                .get(tab_idx)
                .and_then(|t| match &t.content {
                    TabContent::Editor(d) => Some(d.buffer.len_bytes() > 512 * 1024),
                    _ => None,
                })
                .unwrap_or(false));

    // Re-borrow doc read-only for painting
    let find_matches = if state.find_bar.open && !state.find_bar.query.is_empty() {
        if let Some(TabContent::Editor(doc)) = state.tabs.get(tab_idx).map(|t| &t.content) {
            match FindEngine::find_all(&doc.buffer, &state.find_bar.options()) {
                Ok(matches) => {
                    state.find_bar.error = None;
                    state.find_bar.total_matches = matches.len();
                    if matches.is_empty() || state.find_bar.current_match >= matches.len() {
                        state.find_bar.current_match = 0;
                    }
                    matches
                }
                Err(err) => {
                    state.find_bar.error = Some(err.to_string());
                    state.find_bar.total_matches = 0;
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let mut hover_diag_tooltip: Option<String> = None;
    let mut unfold_line_clicked: Option<usize> = None;
    let mut max_line_visual_w: f32 = 0.0;
    let rainbow_enabled = state.settings.editor_bracket_pair_colorization_enabled;
    let word_wrap_on = !matches!(state.settings.editor_word_wrap, WordWrap::Off);
    let wrap_cols = if word_wrap_on {
        ((editor_rect.width() - gutter_w - 22.0) / char_width).floor().max(20.0) as usize
    } else {
        usize::MAX
    };

    if let Some(TabContent::Editor(doc)) = state.tabs.get(tab_idx).map(|t| &t.content) {
        let gutter_rect =
            Rect::from_min_max(editor_rect.left_top(), pos2(text_origin_x, editor_rect.bottom()));
        painter.rect_filled(gutter_rect, CornerRadius::ZERO, p.editor_gutter_bg);

        let text_area_rect =
            Rect::from_min_max(pos2(text_origin_x, editor_rect.top()), editor_rect.right_bottom());
        let text_painter = ui.painter_at(text_area_rect);

        let primary_pos = doc.cursor_position();
        let active_line = primary_pos.line;
        let bracket_match = doc.matching_bracket();
        let fold_ranges = doc.folding_ranges();
        let fold_map: std::collections::HashMap<usize, usize> =
            fold_ranges.iter().map(|r| (r.start_line, r.end_line)).collect();
        let fold_headers: std::collections::HashSet<usize> =
            fold_ranges.iter().map(|r| r.start_line).collect();

        // Build visible line indices skipping folded bodies
        let mut display_lines: Vec<usize> = Vec::with_capacity(visible_lines);
        let mut scan_line = first_line;
        while display_lines.len() < visible_lines && scan_line < total_lines {
            display_lines.push(scan_line);
            if doc.folded_lines.contains(&scan_line) {
                if let Some(&end_line) = fold_map.get(&scan_line) {
                    scan_line = (end_line + 1).max(scan_line + 1);
                    continue;
                }
            }
            scan_line += 1;
        }

        let last_rendered_line = display_lines.last().copied().unwrap_or(first_line) + 1;
        let rainbow_spans: Vec<BracketColorSpan> =
            if rainbow_enabled && doc.buffer.len_bytes() <= 256 * 1024 {
                colorize_brackets_in_lines(&doc.buffer, first_line, last_rendered_line)
            } else {
                Vec::new()
            };
        let mut rainbow_by_line: std::collections::HashMap<usize, Vec<BracketColorSpan>> =
            std::collections::HashMap::new();
        for bs in rainbow_spans {
            rainbow_by_line.entry(bs.line).or_default().push(bs);
        }

        let pointer_pos = ui.input(|i| i.pointer.hover_pos());
        let primary_clicked = ui.input(|i| i.pointer.primary_clicked());

        // Blink calculation (solid every other 530ms)
        let cursor_on =
            if matches!(state.settings.editor_cursor_blinking, vsr_config::CursorBlinking::Solid) {
                true
            } else {
                let elapsed_ms = state.cursor_blink_epoch.elapsed().as_millis();
                (elapsed_ms / 530).is_multiple_of(2)
            };

        let mut screen_row = 0usize;
        for &line_idx in &display_lines {
            if screen_row >= visible_lines {
                break;
            }
            let y_top = editor_rect.top() + (screen_row as f32) * line_height;
            let text_row_rect = Rect::from_min_max(
                pos2(text_origin_x, y_top),
                pos2(editor_rect.right(), y_top + line_height),
            );

            // Active line highlight
            if line_idx == active_line {
                text_painter.rect_filled(
                    text_row_rect,
                    CornerRadius::ZERO,
                    p.editor_line_highlight_bg,
                );
                painter.rect_filled(
                    Rect::from_min_max(
                        pos2(editor_rect.left(), y_top),
                        pos2(text_origin_x, y_top + line_height),
                    ),
                    CornerRadius::ZERO,
                    p.editor_line_highlight_bg,
                );
            }

            // Git diff gutter marker bar
            if let Some(marker) = doc.git_markers.get(&line_idx) {
                let gx = text_origin_x - 5.0;
                match marker {
                    GitDiffMarker::Added => {
                        painter.rect_filled(
                            Rect::from_min_max(
                                pos2(gx, y_top),
                                pos2(gx + 3.0, y_top + line_height),
                            ),
                            CornerRadius::ZERO,
                            p.git_added,
                        );
                    }
                    GitDiffMarker::Modified => {
                        painter.rect_filled(
                            Rect::from_min_max(
                                pos2(gx, y_top),
                                pos2(gx + 3.0, y_top + line_height),
                            ),
                            CornerRadius::ZERO,
                            p.git_modified,
                        );
                    }
                    GitDiffMarker::Deleted => {
                        let tri = vec![
                            pos2(gx, y_top + line_height - 5.0),
                            pos2(gx + 5.0, y_top + line_height - 1.0),
                            pos2(gx, y_top + line_height + 3.0),
                        ];
                        painter.add(Shape::convex_polygon(tri, p.git_deleted, Stroke::NONE));
                    }
                }
            }

            // Breakpoint indicator dot
            if doc.breakpoints.contains(&line_idx) {
                painter.circle_filled(
                    pos2(editor_rect.left() + 9.0, y_top + line_height * 0.5),
                    4.5,
                    Color32::from_rgb(0xE5, 0x14, 0x00),
                );
            }

            // Diagnostic dot in gutter
            let line_diag_sev = doc
                .diagnostics
                .iter()
                .filter(|d| d.range.start.line == line_idx)
                .map(|d| d.severity)
                .min_by_key(|s| match s {
                    DiagnosticSeverity::Error => 0,
                    DiagnosticSeverity::Warning => 1,
                    DiagnosticSeverity::Information => 2,
                    DiagnosticSeverity::Hint => 3,
                });
            if let Some(sev) = line_diag_sev {
                painter.circle_filled(
                    pos2(editor_rect.left() + 18.0, y_top + line_height * 0.5),
                    3.0,
                    p.diagnostic_color(sev),
                );
            }

            // Line number
            if !matches!(line_numbers_mode, LineNumbers::Off) {
                let num_str = match line_numbers_mode {
                    LineNumbers::Relative if line_idx != active_line => {
                        line_idx.abs_diff(active_line).to_string()
                    }
                    _ => (line_idx + 1).to_string(),
                };
                let ln_col = if line_idx == active_line {
                    p.editor_line_number_active_fg
                } else {
                    p.editor_line_number_fg
                };
                painter.text(
                    pos2(text_origin_x - 16.0, y_top + line_height * 0.5),
                    Align2::RIGHT_CENTER,
                    num_str,
                    font_id.clone(),
                    ln_col,
                );
            }

            // Folding chevron
            if fold_headers.contains(&line_idx) {
                let folded = doc.folded_lines.contains(&line_idx);
                crate::ui::icons::draw_chevron(
                    &painter,
                    pos2(text_origin_x - 9.0, y_top + line_height * 0.5),
                    7.0,
                    !folded,
                    p.muted_fg,
                );
            }

            let line_str = doc.buffer.line_content(line_idx);
            let line_char_start = doc.buffer.line_to_char(line_idx);
            let line_byte_start = doc.buffer.line_to_byte(line_idx);
            let line_char_len = line_str.chars().count();
            let base_x = text_origin_x + 6.0 - scroll_x;

            // Selection highlights intersecting this line
            for cur in &doc.cursors {
                let (s_start, s_end) = cur.range();
                if s_start == s_end {
                    continue;
                }
                let line_end_char = line_char_start + line_char_len;
                if s_end <= line_char_start || s_start > line_end_char {
                    continue;
                }
                let col_a = s_start.saturating_sub(line_char_start).min(line_char_len);
                let col_b = s_end.saturating_sub(line_char_start).min(line_char_len);
                let x_a = base_x + visual_col_offset(&line_str, col_a, tab_size) * char_width;
                let x_b = if s_end > line_end_char {
                    base_x
                        + (visual_col_offset(&line_str, line_char_len, tab_size) + 0.6) * char_width
                } else {
                    base_x + visual_col_offset(&line_str, col_b, tab_size) * char_width
                };
                text_painter.rect_filled(
                    Rect::from_min_max(
                        pos2(x_a, y_top),
                        pos2(x_b.max(x_a + 3.0), y_top + line_height),
                    ),
                    CornerRadius::ZERO,
                    p.editor_selection_bg,
                );
            }

            // Find matches on this line
            for (m_idx, m) in find_matches.iter().enumerate() {
                let m_end = m.char_end;
                let line_end_char = line_char_start + line_char_len;
                if m_end <= line_char_start || m.char_start >= line_end_char {
                    continue;
                }
                let col_a = m.char_start.saturating_sub(line_char_start);
                let col_b = (m_end - line_char_start).min(line_char_len);
                let x_a = base_x + visual_col_offset(&line_str, col_a, tab_size) * char_width;
                let x_b = base_x + visual_col_offset(&line_str, col_b, tab_size) * char_width;
                let bg = if m_idx == state.find_bar.current_match {
                    p.editor_find_match_bg
                } else {
                    p.editor_find_match_highlight_bg
                };
                text_painter.rect_filled(
                    Rect::from_min_max(
                        pos2(x_a, y_top + 1.0),
                        pos2(x_b, y_top + line_height - 1.0),
                    ),
                    CornerRadius::same(2),
                    bg,
                );
            }

            // Matching bracket pair boxes
            if let Some(bm) = &bracket_match {
                for &b_char in &[bm.open_char, bm.close_char] {
                    if b_char >= line_char_start && b_char < line_char_start + line_char_len {
                        let col = b_char - line_char_start;
                        let bx = base_x + visual_col_offset(&line_str, col, tab_size) * char_width;
                        let brect = Rect::from_min_max(
                            pos2(bx, y_top + 1.0),
                            pos2(bx + char_width, y_top + line_height - 1.0),
                        );
                        text_painter.rect_filled(
                            brect,
                            CornerRadius::same(1),
                            p.editor_bracket_match_bg,
                        );
                        text_painter.rect_stroke(
                            brect,
                            CornerRadius::same(1),
                            Stroke::new(1.0_f32, p.editor_bracket_match_border),
                            StrokeKind::Inside,
                        );
                    }
                }
            }

            // Indentation guides
            let leading_spaces = count_leading_visual_spaces(&line_str, tab_size);
            let mut indent_col = tab_size;
            while indent_col <= leading_spaces {
                let gx = base_x + (indent_col as f32) * char_width;
                text_painter.line_segment(
                    [pos2(gx, y_top), pos2(gx, y_top + line_height)],
                    Stroke::new(1.0_f32, p.editor_indent_guide),
                );
                indent_col += tab_size;
            }

            // Render syntax-colored text chunks for this line
            let line_vis_w = visual_col_offset(&line_str, line_char_len, tab_size) * char_width;
            max_line_visual_w = max_line_visual_w.max(line_vis_w);

            let adj_line_start = if is_slice_relative {
                line_byte_start.saturating_sub(visible_byte_start)
            } else {
                line_byte_start
            };
            let adj_line_end = adj_line_start + line_str.len();
            let line_rows = if word_wrap_on && line_char_len > wrap_cols {
                paint_wrapped_line(
                    &text_painter,
                    &p,
                    &line_str,
                    base_x,
                    y_top,
                    line_height,
                    char_width,
                    wrap_cols,
                    &font_id,
                )
            } else {
                paint_highlighted_line(
                    &text_painter,
                    &p,
                    doc_lang,
                    &line_str,
                    adj_line_start,
                    adj_line_end,
                    &spans,
                    base_x,
                    y_top + line_height * 0.5,
                    char_width,
                    tab_size,
                    &font_id,
                    render_ws,
                );
                // Overlay rainbow bracket pair colors in-text
                if let Some(b_list) = rainbow_by_line.get(&line_idx) {
                    for bs in b_list {
                        if let Some(ch) = line_str.chars().nth(bs.character) {
                            let bx = base_x
                                + visual_col_offset(&line_str, bs.character, tab_size) * char_width;
                            let bcol =
                                if bs.unmatched { p.error_fg } else { p.bracket_color(bs.depth) };
                            let mut buf = [0u8; 4];
                            text_painter.text(
                                pos2(bx, y_top + line_height * 0.5),
                                Align2::LEFT_CENTER,
                                ch.encode_utf8(&mut buf),
                                font_id.clone(),
                                bcol,
                            );
                        }
                    }
                }
                1
            };

            // Folded body "..." pill on folded header line
            if doc.folded_lines.contains(&line_idx) {
                let pill_x = base_x + line_vis_w + 8.0;
                let pill_rect = Rect::from_min_size(
                    pos2(pill_x, y_top + 2.0),
                    egui::vec2(26.0, (line_height - 4.0).max(12.0)),
                );
                text_painter.rect_filled(pill_rect, CornerRadius::same(3), p.list_hover_bg);
                text_painter.rect_stroke(
                    pill_rect,
                    CornerRadius::same(3),
                    Stroke::new(1.0_f32, p.border),
                    StrokeKind::Inside,
                );
                text_painter.text(
                    pill_rect.center(),
                    Align2::CENTER_CENTER,
                    "...",
                    FontId::monospace(10.0),
                    p.muted_fg,
                );
                if primary_clicked && pointer_pos.is_some_and(|pt| pill_rect.contains(pt)) {
                    unfold_line_clicked = Some(line_idx);
                }
            }

            // Diagnostic squiggly underlines
            for diag in &doc.diagnostics {
                if diag.range.start.line != line_idx {
                    continue;
                }
                let c_start = diag.range.start.character.min(line_char_len);
                let c_end = if diag.range.end.line == line_idx {
                    diag.range.end.character.max(c_start + 1).min(line_char_len.max(1))
                } else {
                    line_char_len.max(c_start + 1)
                };
                let sx = base_x + visual_col_offset(&line_str, c_start, tab_size) * char_width;
                let ex = (base_x + visual_col_offset(&line_str, c_end, tab_size) * char_width)
                    .max(sx + char_width);
                let col = p.diagnostic_color(diag.severity);
                paint_squiggle(&text_painter, sx, ex, y_top + line_height - 2.0, col);

                if let Some(ptr) = pointer_pos {
                    let hit = Rect::from_min_max(pos2(sx, y_top), pos2(ex, y_top + line_height));
                    if hit.contains(ptr) {
                        let src = diag.source.as_deref().unwrap_or("diagnostic");
                        hover_diag_tooltip = Some(format!("[{src}] {}", diag.message));
                    }
                }
            }

            // Inline Git Blame annotation on active line
            if state.git_blame_enabled && line_idx == active_line {
                if let Some(doc_path) = &doc.path {
                    if let Some(blame_lines) = state.git_blame_cache.get(doc_path) {
                        if let Some(bl) = blame_lines.iter().find(|b| b.line == line_idx + 1) {
                            let ann =
                                format!("    {} · {} ({})", bl.author, bl.summary, bl.commit_short);
                            let bx = base_x + line_vis_w + 18.0;
                            text_painter.text(
                                pos2(bx, y_top + line_height * 0.5),
                                Align2::LEFT_CENTER,
                                ann,
                                FontId::monospace((font_size - 1.5).max(9.0)),
                                p.muted_fg.linear_multiply(0.75),
                            );
                        }
                    }
                }
            }

            // Cursor(s)
            if cursor_on && has_focus {
                for cur in &doc.cursors {
                    if cur.head >= line_char_start && cur.head <= line_char_start + line_char_len {
                        let col = cur.head - line_char_start;
                        let cx = base_x + visual_col_offset(&line_str, col, tab_size) * char_width;
                        text_painter.line_segment(
                            [pos2(cx, y_top + 1.0), pos2(cx, y_top + line_height - 1.0)],
                            Stroke::new(2.0_f32, p.editor_cursor),
                        );
                    }
                }
            }
            screen_row += line_rows;
        }

        // Subtle separator between gutter and text
        painter.line_segment(
            [pos2(text_origin_x, editor_rect.top()), pos2(text_origin_x, editor_rect.bottom())],
            Stroke::new(1.0_f32, p.border.linear_multiply(0.5)),
        );
    }

    if let Some(fold_line) = unfold_line_clicked {
        if let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) {
            doc.toggle_fold(fold_line);
        }
    }

    // Crisp custom vertical & horizontal scrollbar thumbs inside editor viewport
    paint_editor_scrollbars(
        state,
        ui,
        tab_idx,
        editor_rect,
        gutter_w,
        total_lines,
        visible_lines,
        line_height,
        max_line_visual_w,
        word_wrap_on,
    );

    if let Some(tip) = hover_diag_tooltip {
        egui::show_tooltip_text(&ctx, ui.layer_id(), ui.id().with("diag_tip"), tip);
    }

    // Minimap (right edge, toggleable, click/drag to scroll)
    if minimap_w > 0.0 {
        paint_minimap(state, ui, tab_idx, minimap_rect, visible_lines, line_height, minimap_cell_w);
    }

    // Floating Find / Replace bar (top-right inside editor)
    if is_primary && state.find_bar.open {
        show_find_bar(state, ui, tab_idx, editor_rect);
    }

    // Floating LSP Completion popup
    if is_primary && state.completion_popup.open && !state.completion_popup.items.is_empty() {
        show_completion_popup(state, ui, tab_idx, editor_rect, gutter_w, line_height, first_line);
    }

    // Floating LSP Hover documentation popover
    if is_primary && state.hover_popup.is_some() {
        show_hover_popup(state, ui, editor_rect);
    }

    // Floating LSP Signature Help popup
    if is_primary && state.signature_help.as_ref().is_some_and(|s| s.open) {
        show_signature_help_popup(
            state,
            ui,
            tab_idx,
            editor_rect,
            gutter_w,
            line_height,
            first_line,
        );
    }

    // Keep repainting smoothly for cursor blink when focused
    if has_focus {
        ctx.request_repaint_after(std::time::Duration::from_millis(260));
    }
}

fn show_completion_popup(
    state: &mut VsrAppState,
    ui: &mut Ui,
    tab_idx: usize,
    editor_rect: Rect,
    gutter_w: f32,
    line_height: f32,
    first_line: usize,
) {
    let p = state.palette.clone();
    let count = state.completion_popup.items.len();
    state.completion_popup.selected = state.completion_popup.selected.min(count.saturating_sub(1));

    let mut accept: Option<String> = None;
    let mut close = false;
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        close = true;
    } else if ui.input(|i| i.key_pressed(Key::ArrowDown)) {
        state.completion_popup.selected = (state.completion_popup.selected + 1) % count;
    } else if ui.input(|i| i.key_pressed(Key::ArrowUp)) {
        state.completion_popup.selected = (state.completion_popup.selected + count - 1) % count;
    } else if ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Tab)) {
        let item = &state.completion_popup.items[state.completion_popup.selected];
        accept = Some(item.insert_text.clone().unwrap_or_else(|| item.label.clone()));
    }

    let cursor_line = state
        .tabs
        .get(tab_idx)
        .and_then(|t| match &t.content {
            TabContent::Editor(d) => Some(d.cursor_position().line),
            _ => None,
        })
        .unwrap_or(first_line);
    let y = (editor_rect.top()
        + ((cursor_line.saturating_sub(first_line) + 1) as f32) * line_height)
        .clamp(
            editor_rect.top() + 8.0,
            (editor_rect.bottom() - 180.0).max(editor_rect.top() + 8.0),
        );
    let pos = pos2(editor_rect.left() + gutter_w + 24.0, y);

    egui::Area::new(ui.id().with("lsp_completion_popup"))
        .fixed_pos(pos)
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(p.side_bar_bg)
                .stroke(Stroke::new(1.0_f32, p.focus_border))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::same(4))
                .show(ui, |ui| {
                    ui.set_max_width(340.0);
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        for (idx, item) in state.completion_popup.items.iter().enumerate() {
                            let sel = idx == state.completion_popup.selected;
                            if ui
                                .selectable_label(
                                    sel,
                                    egui::RichText::new(&item.label).monospace().size(12.0),
                                )
                                .clicked()
                            {
                                accept = Some(
                                    item.insert_text.clone().unwrap_or_else(|| item.label.clone()),
                                );
                            }
                        }
                    });
                });
        });

    if let Some(insert) = accept {
        state.invalidate_snippet_session();
        if let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) {
            doc.insert_text(&insert);
        }
        state.completion_popup.open = false;
    } else if close {
        state.completion_popup.open = false;
    }
}

fn show_hover_popup(state: &mut VsrAppState, ui: &mut Ui, editor_rect: Rect) {
    let p = state.palette.clone();
    let Some(hover) = state.hover_popup.clone() else {
        return;
    };
    let mut close = ui.input(|i| i.key_pressed(Key::Escape));
    let pos = pos2(editor_rect.left() + 80.0, editor_rect.top() + 28.0);
    egui::Area::new(ui.id().with("lsp_hover_popup"))
        .fixed_pos(pos)
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(p.side_bar_bg)
                .stroke(Stroke::new(1.0_f32, p.border))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_max_width(480.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Hover Info").size(10.5).strong().color(p.accent),
                        );
                        if ui.small_button("×").clicked() {
                            close = true;
                        }
                    });
                    ui.label(
                        egui::RichText::new(hover.text).monospace().size(11.5).color(p.foreground),
                    );
                });
        });
    if close {
        state.hover_popup = None;
    }
}

fn show_signature_help_popup(
    state: &mut VsrAppState,
    ui: &mut Ui,
    tab_idx: usize,
    editor_rect: Rect,
    gutter_w: f32,
    line_height: f32,
    first_line: usize,
) {
    let p = state.palette.clone();
    let Some(mut sig_state) = state.signature_help.clone() else {
        return;
    };
    if sig_state.loading {
        // Show a small loading indicator near the cursor
        let cursor_line = state
            .tabs
            .get(tab_idx)
            .and_then(|t| match &t.content {
                TabContent::Editor(d) => Some(d.cursor_position().line),
                _ => None,
            })
            .unwrap_or(first_line);
        let y = (editor_rect.top()
            + ((cursor_line.saturating_sub(first_line) + 1) as f32) * line_height)
            .clamp(editor_rect.top() + 8.0, editor_rect.bottom() - 40.0);
        let pos = pos2(editor_rect.left() + gutter_w + 24.0, y);
        egui::Area::new(ui.id().with("lsp_signature_help_loading"))
            .fixed_pos(pos)
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(p.side_bar_bg)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new("Loading signature help…")
                                .size(11.0)
                                .color(p.muted_fg),
                        );
                    });
            });
        return;
    }
    let Some(help) = sig_state.help.clone() else {
        if sig_state.error.is_some() || !sig_state.open {
            state.signature_help = None;
        }
        return;
    };
    if help.signatures.is_empty() {
        state.signature_help = None;
        return;
    }

    // Keyboard handling: Escape dismisses, arrows navigate signatures
    let mut close = ui.input(|i| i.key_pressed(Key::Escape));
    if ui.input(|i| i.key_pressed(Key::ArrowDown)) && help.signatures.len() > 1 {
        sig_state.help.as_mut().unwrap().active_signature =
            (help.active_signature + 1) % help.signatures.len();
    }
    if ui.input(|i| i.key_pressed(Key::ArrowUp)) && help.signatures.len() > 1 {
        let len = help.signatures.len();
        sig_state.help.as_mut().unwrap().active_signature = (help.active_signature + len - 1) % len;
    }

    let active_sig_idx = help.active_signature.min(help.signatures.len() - 1);
    let active_sig = &help.signatures[active_sig_idx];
    let active_param = help.active_parameter.min(active_sig.parameters.len().saturating_sub(1));

    // Position near the editor cursor (below the current line)
    let cursor_line = state
        .tabs
        .get(tab_idx)
        .and_then(|t| match &t.content {
            TabContent::Editor(d) => Some(d.cursor_position().line),
            _ => None,
        })
        .unwrap_or(first_line);
    let y = (editor_rect.top()
        + ((cursor_line.saturating_sub(first_line) + 1) as f32) * line_height)
        .clamp(
            editor_rect.top() + 8.0,
            (editor_rect.bottom() - 200.0).max(editor_rect.top() + 8.0),
        );
    let pos = pos2(editor_rect.left() + gutter_w + 24.0, y);

    egui::Area::new(ui.id().with("lsp_signature_help_popup"))
        .fixed_pos(pos)
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(p.side_bar_bg)
                .stroke(Stroke::new(1.0_f32, p.focus_border))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.set_max_width(520.0);
                    // Header: signature navigation
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Signature Help")
                                .size(10.5)
                                .strong()
                                .color(p.accent),
                        );
                        if help.signatures.len() > 1 {
                            ui.label(
                                egui::RichText::new(format!(
                                    "  ({}/{})",
                                    active_sig_idx + 1,
                                    help.signatures.len()
                                ))
                                .size(10.0)
                                .color(p.muted_fg),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("×").clicked() {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    // Active signature label
                    ui.label(
                        egui::RichText::new(&active_sig.label)
                            .monospace()
                            .size(12.0)
                            .color(p.foreground),
                    );
                    // Parameters with active one highlighted
                    if !active_sig.parameters.is_empty() {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            for (param_idx, param) in active_sig.parameters.iter().enumerate() {
                                let is_active = param_idx == active_param;
                                let text =
                                    egui::RichText::new(&param.label).monospace().size(11.5).color(
                                        if is_active { p.accent_foreground } else { p.muted_fg },
                                    );
                                if is_active {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(
                                            ui.fonts(|f| {
                                                f.glyph_width(&egui::FontId::monospace(11.5), 'M')
                                                    * param.label.chars().count() as f32
                                            }),
                                            18.0,
                                        ),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().rect_filled(rect, CornerRadius::same(2), p.accent);
                                    ui.painter().text(
                                        rect.center(),
                                        Align2::CENTER_CENTER,
                                        &param.label,
                                        egui::FontId::monospace(11.5),
                                        p.accent_foreground,
                                    );
                                } else {
                                    ui.label(text);
                                }
                                if param_idx + 1 < active_sig.parameters.len() {
                                    ui.label(
                                        egui::RichText::new(", ")
                                            .monospace()
                                            .size(11.5)
                                            .color(p.muted_fg),
                                    );
                                }
                            }
                        });
                    }
                    // Documentation
                    if let Some(doc) = &active_sig.documentation {
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new(doc).size(11.0).color(p.muted_fg));
                    }
                    // Active parameter documentation
                    if let Some(param) = active_sig.parameters.get(active_param) {
                        if let Some(doc) = &param.documentation {
                            ui.add_space(2.0);
                            ui.label(egui::RichText::new(doc).size(10.5).color(p.accent));
                        }
                    }
                });
        });

    if close {
        state.signature_help = None;
    } else {
        state.signature_help = Some(sig_state);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_highlighted_line(
    painter: &Painter,
    p: &ThemePalette,
    lang: LanguageId,
    line: &str,
    line_byte_start: usize,
    line_byte_end: usize,
    spans: &[vsr_syntax::HighlightSpan],
    base_x: f32,
    center_y: f32,
    char_width: f32,
    tab_size: usize,
    font_id: &FontId,
    render_ws: RenderWhitespace,
) {
    if line.is_empty() {
        return;
    }

    // Binary search first span ending after line_byte_start
    let start_idx = spans.partition_point(|s| s.byte_end <= line_byte_start);
    let mut cursor_byte = 0usize;
    let mut visual_col = 0usize;

    let draw_segment = |painter: &Painter,
                        seg: &str,
                        x: &mut f32,
                        col: &mut usize,
                        color: Color32| {
        if seg.is_empty() {
            return;
        }
        let expanded = expand_tabs(seg, *col, tab_size);
        let adv = expanded.chars().count();
        painter.text(pos2(*x, center_y), Align2::LEFT_CENTER, &expanded, font_id.clone(), color);
        if matches!(render_ws, RenderWhitespace::All) {
            for (i, ch) in expanded.chars().enumerate() {
                if ch == ' ' {
                    painter.circle_filled(
                        pos2(*x + (i as f32 + 0.5) * char_width, center_y),
                        1.1,
                        p.editor_whitespace_fg,
                    );
                }
            }
        }
        *x += (adv as f32) * char_width;
        *col += adv;
    };

    let mut x = base_x;
    for span in &spans[start_idx..] {
        if span.byte_start >= line_byte_end {
            break;
        }
        let rel_s = span.byte_start.saturating_sub(line_byte_start).min(line.len());
        let rel_e = span.byte_end.saturating_sub(line_byte_start).min(line.len());
        let rel_s = floor_char_boundary(line, rel_s);
        let rel_e = floor_char_boundary(line, rel_e);
        if rel_s > cursor_byte {
            draw_segment(painter, &line[cursor_byte..rel_s], &mut x, &mut visual_col, p.editor_fg);
        }
        if rel_e > rel_s {
            let color = if span.kind == HighlightKind::Plain {
                p.editor_fg
            } else if let Some(semantic) = p.semantic_highlight_color(lang, span.kind) {
                // Theme `semanticTokenColors` override for the LSP token type
                // this kind maps to. `HighlightSpan` carries no token
                // modifiers, so resolution used an empty modifier set.
                semantic
            } else {
                p.highlight_color(span.kind)
            };
            draw_segment(painter, &line[rel_s..rel_e], &mut x, &mut visual_col, color);
            cursor_byte = rel_e;
        }
    }

    if cursor_byte < line.len() {
        draw_segment(painter, &line[cursor_byte..], &mut x, &mut visual_col, p.editor_fg);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_wrapped_line(
    painter: &Painter,
    p: &ThemePalette,
    line: &str,
    base_x: f32,
    y_top: f32,
    line_height: f32,
    _char_width: f32,
    wrap_cols: usize,
    font_id: &FontId,
) -> usize {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return 1;
    }
    let mut rows = 0usize;
    let mut idx = 0usize;
    while idx < chars.len() {
        let end = (idx + wrap_cols).min(chars.len());
        let chunk: String = chars[idx..end].iter().collect();
        let cy = y_top + (rows as f32 + 0.5) * line_height;
        painter.text(pos2(base_x, cy), Align2::LEFT_CENTER, chunk, font_id.clone(), p.editor_fg);
        idx = end;
        rows += 1;
    }
    rows.max(1)
}

#[allow(clippy::too_many_arguments)]
fn paint_editor_scrollbars(
    state: &mut VsrAppState,
    ui: &mut Ui,
    tab_idx: usize,
    editor_rect: Rect,
    gutter_w: f32,
    total_lines: usize,
    visible_lines: usize,
    line_height: f32,
    max_line_visual_w: f32,
    word_wrap_on: bool,
) {
    let p = state.palette.clone();
    let bar_thick = 10.0;

    // Vertical scrollbar
    if total_lines > visible_lines {
        let track = Rect::from_min_max(
            pos2(editor_rect.right() - bar_thick, editor_rect.top()),
            pos2(editor_rect.right(), editor_rect.bottom() - bar_thick),
        );
        let resp = ui.interact(track, ui.id().with(("vscroll", tab_idx)), Sense::click_and_drag());
        let ratio_h = (visible_lines as f32 / total_lines as f32).clamp(0.05, 1.0);
        let thumb_h = (track.height() * ratio_h).max(24.0);
        let first = state
            .tabs
            .get(tab_idx)
            .and_then(|t| match &t.content {
                TabContent::Editor(d) => Some(d.scroll.first_visible_line),
                _ => None,
            })
            .unwrap_or(0);
        let max_first = total_lines.saturating_sub(1).max(1) as f32;
        let thumb_y = track.top() + (first as f32 / max_first) * (track.height() - thumb_h);
        let thumb = Rect::from_min_size(
            pos2(track.left() + 1.0, thumb_y),
            egui::vec2(bar_thick - 2.0, thumb_h),
        );
        let col = if resp.hovered() || resp.dragged() {
            p.scrollbar_slider_hover_bg
        } else {
            p.scrollbar_slider_bg
        };
        ui.painter().rect_filled(thumb, CornerRadius::same(3), col);
        if resp.clicked() || resp.dragged() {
            if let Some(pt) = resp.interact_pointer_pos() {
                let frac = ((pt.y - track.top()) / track.height().max(1.0)).clamp(0.0, 1.0);
                if let Some(TabContent::Editor(doc)) =
                    state.tabs.get_mut(tab_idx).map(|t| &mut t.content)
                {
                    let target = (frac * total_lines.saturating_sub(visible_lines) as f32) as usize;
                    doc.scroll.first_visible_line = target.min(total_lines.saturating_sub(1));
                    doc.scroll.offset_y = doc.scroll.first_visible_line as f32 * line_height;
                }
            }
        }
    }

    // Horizontal scrollbar (when word wrap is off and content overflows width)
    let viewport_w = (editor_rect.width() - gutter_w - 20.0).max(40.0);
    if !word_wrap_on && max_line_visual_w > viewport_w {
        let track = Rect::from_min_max(
            pos2(editor_rect.left() + gutter_w, editor_rect.bottom() - bar_thick),
            pos2(editor_rect.right() - bar_thick, editor_rect.bottom()),
        );
        let resp = ui.interact(track, ui.id().with(("hscroll", tab_idx)), Sense::click_and_drag());
        let ratio_w = (viewport_w / max_line_visual_w).clamp(0.06, 1.0);
        let thumb_w = (track.width() * ratio_w).max(28.0);
        let scroll_x = state
            .tabs
            .get(tab_idx)
            .and_then(|t| match &t.content {
                TabContent::Editor(d) => Some(d.scroll.offset_x),
                _ => None,
            })
            .unwrap_or(0.0);
        let max_sx = (max_line_visual_w - viewport_w).max(1.0);
        let thumb_x =
            track.left() + (scroll_x / max_sx).clamp(0.0, 1.0) * (track.width() - thumb_w);
        let thumb = Rect::from_min_size(
            pos2(thumb_x, track.top() + 1.0),
            egui::vec2(thumb_w, bar_thick - 2.0),
        );
        let col = if resp.hovered() || resp.dragged() {
            p.scrollbar_slider_hover_bg
        } else {
            p.scrollbar_slider_bg
        };
        ui.painter().rect_filled(thumb, CornerRadius::same(3), col);
        if resp.clicked() || resp.dragged() {
            if let Some(pt) = resp.interact_pointer_pos() {
                let frac = ((pt.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                if let Some(TabContent::Editor(doc)) =
                    state.tabs.get_mut(tab_idx).map(|t| &mut t.content)
                {
                    doc.scroll.offset_x = frac * max_sx;
                }
            }
        }
    }
}

fn paint_squiggle(painter: &Painter, x_start: f32, x_end: f32, y_base: f32, color: Color32) {
    let step = 4.0;
    let mut pts = Vec::new();
    let mut x = x_start;
    let mut up = true;
    while x <= x_end {
        let y = if up { y_base - 1.5 } else { y_base + 1.0 };
        pts.push(pos2(x, y));
        x += step;
        up = !up;
    }
    if pts.len() >= 2 {
        painter.add(Shape::line(pts, Stroke::new(1.1_f32, color)));
    }
}

fn paint_minimap(
    state: &mut VsrAppState,
    ui: &mut Ui,
    tab_idx: usize,
    rect: Rect,
    visible_lines: usize,
    line_height: f32,
    column_width: f32,
) {
    let p = state.palette.clone();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, p.editor_bg.linear_multiply(0.96));
    painter.line_segment([rect.left_top(), rect.left_bottom()], Stroke::new(1.0_f32, p.border));

    let resp = ui.interact(rect, ui.id().with(("minimap", tab_idx)), Sense::click_and_drag());
    let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) else {
        return;
    };

    let total = doc.buffer.len_lines().max(1);
    let max_display = total.min(400);
    let scale_y = (rect.height() / max_display as f32).clamp(1.2, 3.0);
    let stride = (total as f32 / max_display as f32).max(1.0);

    for i in 0..max_display {
        let line_idx = ((i as f32) * stride) as usize;
        if line_idx >= total {
            break;
        }
        let line = doc.buffer.line_content(line_idx);
        let trimmed_len = line.trim().len();
        if trimmed_len == 0 {
            continue;
        }
        let indent = line.len().saturating_sub(line.trim_start().len());
        // Indent and line length use the same derived column width as the
        // minimap geometry, so `editor.minimap.maxColumn` columns fit exactly.
        let x0 = rect.left() + 6.0 + (indent as f32 * column_width).min(rect.width() * 0.25);
        let w = (trimmed_len as f32 * column_width)
            .min(rect.width() - (x0 - rect.left()) - 6.0)
            .max(1.0);
        let y = rect.top() + (i as f32) * scale_y;
        let col = if line.trim_start().starts_with("//") || line.trim_start().starts_with('#') {
            p.tok_comment.linear_multiply(0.65)
        } else if let Some(marker) = doc.git_markers.get(&line_idx) {
            match marker {
                GitDiffMarker::Added => p.git_added,
                GitDiffMarker::Modified => p.git_modified,
                GitDiffMarker::Deleted => p.git_deleted,
            }
        } else {
            p.editor_fg.linear_multiply(0.32)
        };
        painter.rect_filled(
            Rect::from_min_max(pos2(x0, y), pos2(x0 + w, y + (scale_y * 0.65).max(1.0))),
            CornerRadius::ZERO,
            col,
        );
    }

    // Viewport lens rectangle
    let total_h = (max_display as f32) * scale_y;
    let first = doc.scroll.first_visible_line as f32;
    let lens_y = rect.top() + (first / total as f32) * total_h;
    let lens_h = ((visible_lines as f32 / total as f32) * total_h).clamp(16.0, rect.height());
    let lens = Rect::from_min_max(
        pos2(rect.left(), lens_y),
        pos2(rect.right(), (lens_y + lens_h).min(rect.bottom())),
    );
    painter.rect_filled(lens, CornerRadius::ZERO, p.scrollbar_slider_bg);

    if (resp.clicked() || resp.dragged()) && total_h > 1.0 {
        if let Some(ptr) = resp.interact_pointer_pos() {
            let ratio = ((ptr.y - rect.top()) / total_h).clamp(0.0, 1.0);
            let target_line = ((ratio * total as f32) as usize).saturating_sub(visible_lines / 2);
            doc.scroll.first_visible_line = target_line.min(total.saturating_sub(1));
            doc.scroll.offset_y = (doc.scroll.first_visible_line as f32) * line_height;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_pointer_interaction(
    state: &mut VsrAppState,
    ui: &mut Ui,
    tab_idx: usize,
    editor_rect: Rect,
    gutter_w: f32,
    line_height: f32,
    char_width: f32,
    first_line: usize,
    scroll_x: f32,
) {
    let tab_size = state.settings.editor_tab_size.max(1);
    let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) else {
        return;
    };

    let primary_clicked = ui.input(|i| i.pointer.primary_clicked());
    let primary_down = ui.input(|i| i.pointer.primary_down());
    let double_clicked =
        ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary));
    let shift = ui.input(|i| i.modifiers.shift);
    let Some(pos) = ui.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    if !editor_rect.contains(pos) {
        return;
    }

    let line_offset = ((pos.y - editor_rect.top()) / line_height).floor().max(0.0) as usize;
    let target_line = (first_line + line_offset).min(doc.buffer.len_lines().saturating_sub(1));

    // Gutter click toggles breakpoint or fold
    if primary_clicked && pos.x < editor_rect.left() + gutter_w {
        if pos.x >= editor_rect.left() + gutter_w - 16.0 {
            doc.toggle_fold(target_line);
        } else {
            doc.toggle_breakpoint(target_line);
            if let Some(path) = doc.path.clone() {
                state.sync_breakpoints_for_file(&path);
            }
        }
        return;
    }

    let text_x = editor_rect.left() + gutter_w + 6.0 - scroll_x;
    let col_visual = ((pos.x - text_x) / char_width).round().max(0.0) as usize;
    let line_str = doc.buffer.line_content(target_line);
    let target_col = visual_col_to_char_col(&line_str, col_visual, tab_size);
    let target_char = doc.buffer.pos_to_char(Position { line: target_line, character: target_col });

    if double_clicked {
        let (ws, we) = vsr_editor::word_range_at(&doc.buffer, target_char);
        doc.cursors = vec![Cursor { anchor: ws, head: we, preferred_col: None }];
        state.cursor_blink_epoch = std::time::Instant::now();
    } else if primary_clicked {
        if shift {
            let anchor = doc.primary_cursor().anchor;
            doc.cursors = vec![Cursor { anchor, head: target_char, preferred_col: None }];
        } else {
            doc.cursors = vec![Cursor::collapsed(target_char)];
        }
        state.cursor_blink_epoch = std::time::Instant::now();
    } else if primary_down && pos.x >= editor_rect.left() + gutter_w {
        let anchor = doc.primary_cursor().anchor;
        doc.cursors = vec![Cursor { anchor, head: target_char, preferred_col: None }];
    }
}

fn handle_keyboard_input(
    state: &mut VsrAppState,
    ui: &mut Ui,
    ctx: &egui::Context,
    tab_idx: usize,
    visible_lines: usize,
) {
    let events = ui.input(|i| i.events.clone());
    if events.is_empty() {
        return;
    }

    let mut save_requested = false;
    state.validate_snippet_session(tab_idx);

    for event in events {
        state.validate_snippet_session(tab_idx);

        // The completion popup is painted after keyboard editing. Leave its
        // Tab event untouched so it can accept the selected completion instead
        // of indenting or expanding a snippet.
        if let Event::Key { key: Key::Tab, pressed: true, modifiers, .. } = &event {
            let ctrl = modifiers.command || modifiers.ctrl;
            if !ctrl {
                let completion_open =
                    state.completion_popup.open && !state.completion_popup.items.is_empty();
                if completion_open {
                    continue;
                }
                let clipboard = read_from_clipboard().unwrap_or_default();
                if state.handle_snippet_tab_with_clipboard(tab_idx, modifiers.shift, &clipboard) {
                    if let Some(TabContent::Editor(doc)) =
                        state.tabs.get_mut(tab_idx).map(|t| &mut t.content)
                    {
                        ensure_cursor_visible(doc, visible_lines);
                    }
                    state.validate_snippet_session(tab_idx);
                    state.cursor_blink_epoch = std::time::Instant::now();
                    continue;
                }
            }
        }

        // Keep the document borrow scoped to one event. Snippet handling above
        // needs to mutate other VsrAppState fields between events.
        let mut cursors_before_edit: Option<Vec<vsr_editor::Cursor>> = None;
        {
            let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content)
            else {
                return;
            };
            let cursors_before = doc.cursors.clone();
            let version_before = doc.version;
            match event {
                Event::Text(text) => {
                    // Skip control chars produced alongside Ctrl shortcuts
                    if !text.is_empty() && !text.chars().all(char::is_control) {
                        doc.insert_text(&text);
                    }
                }
                Event::Paste(text) => {
                    doc.insert_text(&text);
                }
                Event::Copy => {
                    if let Some(selected) = selected_text(doc) {
                        copy_to_clipboard(ctx, &selected);
                    }
                }
                Event::Cut => {
                    if let Some(selected) = selected_text(doc) {
                        copy_to_clipboard(ctx, &selected);
                        doc.backspace();
                    }
                }
                Event::Key { key, pressed: true, modifiers, .. } => {
                    let ctrl = modifiers.command || modifiers.ctrl;
                    let shift = modifiers.shift;

                    if ctrl {
                        match key {
                            Key::Z if shift => {
                                doc.redo();
                            }
                            Key::Z => {
                                doc.undo();
                            }
                            Key::Y => {
                                doc.redo();
                            }
                            Key::A => {
                                let end = doc.buffer.len_chars();
                                doc.cursors =
                                    vec![Cursor { anchor: 0, head: end, preferred_col: None }];
                            }
                            Key::C => {
                                if let Some(sel) = selected_text(doc) {
                                    copy_to_clipboard(ctx, &sel);
                                }
                            }
                            Key::X => {
                                if let Some(sel) = selected_text(doc) {
                                    copy_to_clipboard(ctx, &sel);
                                    doc.backspace();
                                }
                            }
                            Key::V => {
                                if let Some(text) = read_from_clipboard() {
                                    doc.insert_text(&text);
                                }
                            }
                            Key::S => {
                                save_requested = true;
                            }
                            Key::Slash => {
                                doc.toggle_line_comment();
                            }
                            Key::D => {
                                doc.add_next_occurrence();
                            }
                            _ => {}
                        }
                    } else {
                        match key {
                            Key::Enter => {
                                doc.insert_newline();
                            }
                            Key::Backspace => {
                                doc.backspace();
                            }
                            Key::Delete => {
                                doc.delete_forward();
                            }
                            Key::Tab if shift => {
                                doc.dedent();
                            }
                            Key::Tab => {
                                doc.indent();
                            }
                            Key::ArrowLeft => {
                                doc.move_left(shift, ctrl);
                            }
                            Key::ArrowRight => {
                                doc.move_right(shift, ctrl);
                            }
                            Key::ArrowUp if modifiers.alt => {
                                doc.move_lines_up();
                            }
                            Key::ArrowDown if modifiers.alt => {
                                doc.move_lines_down();
                            }
                            Key::ArrowUp => {
                                doc.move_vertical(-1, shift);
                            }
                            Key::ArrowDown => {
                                doc.move_vertical(1, shift);
                            }
                            Key::PageUp => {
                                doc.move_vertical(-(visible_lines as isize), shift);
                            }
                            Key::PageDown => {
                                doc.move_vertical(visible_lines as isize, shift);
                            }
                            Key::Home => {
                                let line = doc.cursor_position().line;
                                let target = doc.buffer.line_to_char(line);
                                let anchor =
                                    if shift { doc.primary_cursor().anchor } else { target };
                                doc.cursors =
                                    vec![Cursor { anchor, head: target, preferred_col: None }];
                            }
                            Key::End => {
                                let line = doc.cursor_position().line;
                                let line_len = doc.buffer.line_content(line).chars().count();
                                let target = doc.buffer.line_to_char(line) + line_len;
                                let anchor =
                                    if shift { doc.primary_cursor().anchor } else { target };
                                doc.cursors =
                                    vec![Cursor { anchor, head: target, preferred_col: None }];
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            if doc.version != version_before {
                cursors_before_edit = Some(cursors_before);
            }
        }

        if let Some(cursors_before) = cursors_before_edit {
            state.update_snippet_session_after_edit(tab_idx, &cursors_before);
        }

        if let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) {
            ensure_cursor_visible(doc, visible_lines);
        }
        state.validate_snippet_session(tab_idx);
        state.cursor_blink_epoch = std::time::Instant::now();
    }

    let _ = Modifiers::NONE;
    if save_requested {
        if let Some(tab_id) = state.tabs.get(tab_idx).map(|t| t.id) {
            state.save_tab(tab_id);
        }
    }
}

fn show_find_bar(state: &mut VsrAppState, ui: &mut Ui, tab_idx: usize, editor_rect: Rect) {
    let p = state.palette.clone();
    let bar_w = 340.0;
    let bar_pos = pos2(editor_rect.right() - bar_w - 16.0, editor_rect.top() + 8.0);
    let mut jump_dir: Option<isize> = None;
    let mut do_replace_one = false;
    let mut do_replace_all = false;
    let mut close = false;

    egui::Area::new(ui.id().with("editor_find_bar"))
        .fixed_pos(bar_pos)
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(p.side_bar_bg)
                .stroke(Stroke::new(1.0_f32, p.focus_border))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(bar_w);
                    ui.horizontal(|ui| {
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut state.find_bar.query)
                                .hint_text("Find")
                                .desired_width(145.0),
                        );
                        if state.find_bar.request_focus {
                            resp.request_focus();
                            state.find_bar.request_focus = false;
                        }
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            jump_dir = Some(1);
                        }
                        if ui.selectable_label(state.find_bar.case_sensitive, "Aa").clicked() {
                            state.find_bar.case_sensitive = !state.find_bar.case_sensitive;
                        }
                        if ui.selectable_label(state.find_bar.whole_word, "ab").clicked() {
                            state.find_bar.whole_word = !state.find_bar.whole_word;
                        }
                        if ui.selectable_label(state.find_bar.use_regex, ".*").clicked() {
                            state.find_bar.use_regex = !state.find_bar.use_regex;
                        }
                        let count_label = if state.find_bar.total_matches == 0 {
                            "0/0".to_owned()
                        } else {
                            format!(
                                "{}/{}",
                                state.find_bar.current_match + 1,
                                state.find_bar.total_matches
                            )
                        };
                        ui.label(egui::RichText::new(count_label).size(11.0).color(p.muted_fg));
                        if ui.small_button("↑").clicked() {
                            jump_dir = Some(-1);
                        }
                        if ui.small_button("↓").clicked() {
                            jump_dir = Some(1);
                        }
                        if ui.small_button("×").clicked() {
                            close = true;
                        }
                    });

                    if state.find_bar.show_replace {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut state.find_bar.replace_text)
                                    .hint_text("Replace")
                                    .desired_width(175.0),
                            );
                            if ui.small_button("Replace").clicked() {
                                do_replace_one = true;
                            }
                            if ui.small_button("All").clicked() {
                                do_replace_all = true;
                            }
                        });
                    }

                    if let Some(err) = &state.find_bar.error {
                        ui.colored_label(p.error_fg, err);
                    }
                });
        });

    if close {
        state.find_bar.open = false;
        state.editor_focused = true;
        state.debug_console_focused = false;
        return;
    }

    if let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) {
        let opts = state.find_bar.options();
        if let Some(dir) = jump_dir {
            let from = doc.primary_cursor().head;
            let found = if dir > 0 {
                FindEngine::find_next(&doc.buffer, &opts, from, true)
            } else {
                FindEngine::find_prev(&doc.buffer, &opts, from, true)
            };
            if let Ok(Some(m)) = found {
                doc.cursors =
                    vec![Cursor { anchor: m.char_start, head: m.char_end, preferred_col: None }];
                let line = doc.buffer.char_to_pos(m.char_start).line;
                doc.scroll.first_visible_line = line.saturating_sub(4);
                let total = state.find_bar.total_matches.max(1);
                state.find_bar.current_match = if dir > 0 {
                    (state.find_bar.current_match + 1) % total
                } else {
                    (state.find_bar.current_match + total - 1) % total
                };
            }
        }
        if do_replace_one {
            let from = doc.primary_cursor().start();
            if let Ok(Some(m)) = FindEngine::find_next(&doc.buffer, &opts, from, true) {
                let _ = doc.replace_one(&opts, &m, &state.find_bar.replace_text);
            }
        }
        if do_replace_all {
            match doc.replace_all(&opts, &state.find_bar.replace_text) {
                Ok(n) => {
                    state.toast(NotificationLevel::Info, format!("Replaced {n} occurrence(s)"));
                }
                Err(err) => {
                    state.find_bar.error = Some(err.to_string());
                }
            }
        }
    }
}

fn selected_text(doc: &EditorDocument) -> Option<String> {
    let (a, b) = doc.primary_cursor().range();
    if a == b {
        None
    } else {
        Some(doc.buffer.slice_chars(a, b))
    }
}

fn ensure_cursor_visible(doc: &mut EditorDocument, visible_lines: usize) {
    let line = doc.cursor_position().line;
    if line < doc.scroll.first_visible_line {
        doc.scroll.first_visible_line = line;
    } else if line >= doc.scroll.first_visible_line + visible_lines.saturating_sub(1) {
        doc.scroll.first_visible_line = line.saturating_sub(visible_lines.saturating_sub(2));
    }
}

fn expand_tabs(s: &str, start_col: usize, tab_size: usize) -> String {
    if !s.contains('\t') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut col = start_col;
    for ch in s.chars() {
        if ch == '\t' {
            let spaces = tab_size - (col % tab_size);
            for _ in 0..spaces {
                out.push(' ');
            }
            col += spaces;
        } else {
            out.push(ch);
            col += 1;
        }
    }
    out
}

fn visual_col_offset(line: &str, char_col: usize, tab_size: usize) -> f32 {
    let mut col = 0usize;
    for (i, ch) in line.chars().enumerate() {
        if i >= char_col {
            break;
        }
        if ch == '\t' {
            col += tab_size - (col % tab_size);
        } else {
            col += 1;
        }
    }
    col as f32
}

fn visual_col_to_char_col(line: &str, target_visual: usize, tab_size: usize) -> usize {
    let mut vis = 0usize;
    for (i, ch) in line.chars().enumerate() {
        if vis >= target_visual {
            return i;
        }
        if ch == '\t' {
            vis += tab_size - (vis % tab_size);
        } else {
            vis += 1;
        }
    }
    line.chars().count()
}

fn count_leading_visual_spaces(line: &str, tab_size: usize) -> usize {
    let mut col = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => col += 1,
            '\t' => col += tab_size - (col % tab_size),
            _ => break,
        }
    }
    col
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Monospace cell width of the default 14pt editor font (~8.4px).
    const DEFAULT_CHAR_WIDTH: f32 = 8.4;

    #[test]
    fn minimap_column_width_scales_with_cell_width_and_scale() {
        // Default scale 1: ~10% of the editor cell width (~0.84px at 14pt).
        assert!((minimap_column_width(DEFAULT_CHAR_WIDTH, 1) - 0.84).abs() < 1e-6);
        // Scale doubles the column width.
        assert!((minimap_column_width(DEFAULT_CHAR_WIDTH, 2) - 1.68).abs() < 1e-6);
        // Larger editor font => wider minimap columns.
        assert!(minimap_column_width(16.8, 1) > minimap_column_width(DEFAULT_CHAR_WIDTH, 1));
        // Degenerate inputs stay visible and scale 0 clamps to 1.
        assert_eq!(minimap_column_width(0.0, 1), 0.25);
        assert_eq!(
            minimap_column_width(DEFAULT_CHAR_WIDTH, 0),
            minimap_column_width(DEFAULT_CHAR_WIDTH, 1)
        );
        // Scale is clamped to 4.
        assert_eq!(
            minimap_column_width(DEFAULT_CHAR_WIDTH, 255),
            minimap_column_width(DEFAULT_CHAR_WIDTH, 4)
        );
    }

    #[test]
    fn minimap_width_derives_from_max_column_and_scale() {
        // Default settings (maxColumn=120, scale=1): 120 * 0.84 + 12 padding.
        let w = minimap_width(DEFAULT_CHAR_WIDTH, 120, 1);
        assert!((w - (120.0 * 0.84 + 12.0)).abs() < 1e-4, "width was {w}");
        // Fewer columns => narrower minimap, monotonic in max_column.
        let narrow = minimap_width(DEFAULT_CHAR_WIDTH, 60, 1);
        assert!(narrow < w);
        assert!((narrow - (60.0 * 0.84 + 12.0)).abs() < 1e-4);
        // Scale grows the content width linearly.
        let scaled = minimap_width(DEFAULT_CHAR_WIDTH, 120, 2);
        assert!((scaled - (120.0 * 1.68 + 12.0)).abs() < 1e-4);
        assert!(scaled > w);
    }

    #[test]
    fn minimap_width_respects_default_settings_values() {
        let settings = vsr_config::Settings::default();
        assert_eq!(settings.editor_minimap_max_column, 120);
        assert_eq!(settings.editor_minimap_scale, 1);
        let w = minimap_width(
            DEFAULT_CHAR_WIDTH,
            settings.editor_minimap_max_column,
            settings.editor_minimap_scale,
        );
        assert!((w - 112.8).abs() < 1e-4, "default width was {w}");
    }

    #[test]
    fn minimap_width_clamps_to_usable_bounds() {
        // max_column 0 is treated as 1 column, then clamped up to the minimum.
        assert_eq!(minimap_width(DEFAULT_CHAR_WIDTH, 0, 1), MINIMAP_MIN_WIDTH);
        // Huge max_column clamps to the maximum so the editor keeps space.
        assert_eq!(minimap_width(DEFAULT_CHAR_WIDTH, usize::MAX, 1), MINIMAP_MAX_WIDTH);
        assert_eq!(minimap_width(DEFAULT_CHAR_WIDTH, 100_000, 4), MINIMAP_MAX_WIDTH);
        // Every result stays within the bounds.
        for max_column in [0, 1, 10, 120, 1_000, usize::MAX] {
            for scale in [0, 1, 2, 255] {
                let w = minimap_width(DEFAULT_CHAR_WIDTH, max_column, scale);
                assert!((MINIMAP_MIN_WIDTH..=MINIMAP_MAX_WIDTH).contains(&w));
            }
        }
    }

    /// Regression: app-level commands (undo/redo, comment toggle, delete/line
    /// commands) mutate the document *before* `show()` captures
    /// `version_before`. The journal is then drained while `post_ver ==
    /// version_before`, and the notification must still be sent — otherwise the
    /// server never sees the command's edits (LSP desync).
    #[test]
    fn command_edit_before_version_capture_still_sends_did_change() {
        let mut doc = EditorDocument::from_text(
            vsr_core::DocumentId(1),
            Some(std::path::PathBuf::from("/tmp/command.rs")),
            vsr_core::LanguageId::Rust,
            "fn main() {}\n",
        );
        // Simulate an app-level command edit running before the frame's capture.
        doc.insert_text("// comment\n");
        let version_before = doc.version; // captured after the command ran
                                          // `show()` drains the journal unconditionally...
        let journal = doc.take_journal();
        let post_ver = doc.version;
        assert!(!journal.is_empty(), "command edit must journal");
        assert_eq!(post_ver, version_before, "no keyboard input this frame");
        // ...and a nonempty journal must still produce a notification.
        let plan = plan_lsp_did_change(
            version_before,
            post_ver,
            &journal,
            Some(doc.buffer.text().as_str()),
        )
        .expect("nonempty journal must be sent even without a version delta");
        assert_eq!(plan.version, post_ver);
        assert_eq!(plan.changes.len(), journal.len());
        assert_eq!(plan.full_text, doc.buffer.text());
    }

    #[test]
    fn idle_frame_without_edits_sends_nothing() {
        // Guard against duplicate notifications: no version delta and an empty
        // journal must plan no notification.
        let doc = EditorDocument::from_text(
            vsr_core::DocumentId(1),
            Some(std::path::PathBuf::from("/tmp/idle.rs")),
            vsr_core::LanguageId::Rust,
            "fn main() {}\n",
        );
        assert!(
            plan_lsp_did_change(doc.version, doc.version, &[], Some("fn main() {}\n")).is_none()
        );
    }

    #[test]
    fn command_edit_plus_keyboard_input_sends_single_combined_plan() {
        // A command edit before the capture plus keyboard input in the same
        // frame must produce exactly one plan covering both journal entries in
        // sequential order — no duplicate notification.
        let mut doc = EditorDocument::from_text(
            vsr_core::DocumentId(1),
            Some(std::path::PathBuf::from("/tmp/combined.rs")),
            vsr_core::LanguageId::Rust,
            "fn main() {}\n",
        );
        doc.insert_text("// cmd\n"); // app-level command before the capture
        let version_before = doc.version;
        doc.insert_text("x"); // keyboard input handled inside show()
        let journal = doc.take_journal();
        let post_ver = doc.version;
        assert!(post_ver > version_before);
        assert_eq!(journal.len(), 2, "both edits must be journaled");
        let plan = plan_lsp_did_change(
            version_before,
            post_ver,
            &journal,
            Some(doc.buffer.text().as_str()),
        )
        .expect("version delta must send");
        assert_eq!(plan.version, post_ver);
        assert_eq!(plan.changes.len(), 2, "one plan, both edits, in order");
        assert_eq!(plan.full_text, doc.buffer.text());
    }
}
