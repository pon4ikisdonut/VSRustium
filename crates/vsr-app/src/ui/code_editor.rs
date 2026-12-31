//! Custom GPU-accelerated virtual-viewport code editor widget.
//!
//! Draws only visible lines for constant-time frame cost even on 100k+ line files.

mod bracket;
mod clipboard;
mod column;
pub(crate) mod commands;
mod folding;
pub(crate) use clipboard::forget_line_copy;
pub(crate) mod find;
mod inlay;
mod overview;
mod rows;
mod sticky;

use std::sync::{Arc, OnceLock};

use egui::{
    pos2, Align2, Color32, CornerRadius, Event, FontId, Key, Modifiers, Painter, Rect, Sense,
    Shape, Stroke, StrokeKind, Ui,
};
use vsr_config::{LineNumbers, RenderWhitespace, WordWrap};
use vsr_core::{DiagnosticSeverity, LanguageId};
use vsr_editor::{
    colorize_brackets_in_lines, BracketColorSpan, Cursor, CursorBoundary, EditorDocument,
    GitDiffMarker, JournalEntry,
};
use vsr_syntax::{HighlightKind, HighlightSpan, SyntaxHighlighter};

use crate::actions::read_from_clipboard;
use crate::lsp_host::semantic::Highlights;
use crate::state::{TabContent, VsrAppState};
use crate::theme::ThemePalette;

/// Cache a single immutable result per pane and operation, replacing stale versions.
fn cached<T: Send + Sync + 'static>(
    ui: &Ui,
    slot: egui::Id,
    key: egui::Id,
    build: impl FnOnce() -> T,
) -> Arc<T> {
    if let Some((old, value)) = ui.data(|d| d.get_temp::<(egui::Id, Arc<T>)>(slot)) {
        if old == key {
            return value;
        }
    }
    let value = Arc::new(build());
    ui.data_mut(|d| d.insert_temp(slot, (key, value.clone())));
    value
}

const FULL_SYNTAX_LIMIT: usize = 512 * 1024;

/// Large viewports and pinned declarations share a fragment parser. Keep all
/// paint inputs in document bytes, including spans from the lexer fallback.
fn highlight_fragment(
    highlighter: &mut SyntaxHighlighter,
    language: LanguageId,
    text: &str,
    start: usize,
) -> Vec<HighlightSpan> {
    let mut spans = highlighter.highlight_range(language, text, 0, text.len());
    for span in &mut spans {
        span.byte_start += start;
        span.byte_end += start;
    }
    spans
}

/// Keep large scans off the paint thread. Each pane has at most one running
/// job per operation. If the document changes meanwhile, the repaint starts
/// a scan for the newest key and never displays stale results.
fn cached_scan<T: Send + Sync + 'static>(
    ui: &Ui,
    runtime: &tokio::runtime::Runtime,
    slot: egui::Id,
    key: egui::Id,
    buffer: &vsr_editor::TextBuffer,
    scan: impl FnOnce(&vsr_editor::TextBuffer) -> T + Send + 'static,
) -> Option<Arc<T>> {
    if buffer.len_bytes() <= FULL_SYNTAX_LIMIT {
        return Some(cached(ui, slot, key, || scan(buffer)));
    }
    type Pending<T> = (egui::Id, Arc<OnceLock<Arc<T>>>);
    if let Some((old, pending)) = ui.data(|d| d.get_temp::<Pending<T>>(slot)) {
        let result = pending.get()?;
        if old == key {
            return Some(result.clone());
        }
    }
    let pending = Arc::new(OnceLock::new());
    ui.data_mut(|d| d.insert_temp(slot, (key, pending.clone())));
    let snapshot = buffer.clone();
    let ctx = ui.ctx().clone();
    runtime.spawn_blocking(move || {
        let _ = pending.set(Arc::new(scan(&snapshot)));
        ctx.request_repaint();
    });
    None
}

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
    /// Incremental UTF-16 edits, or an empty list for a full snapshot.
    changes: Vec<vsr_lsp::LspTextEdit>,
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
    journal_entries: Vec<JournalEntry>,
) -> Option<PlannedLspChange> {
    // Test the journal before conversion. A nonempty journal can require a
    // full sync even when a command ran before this frame's version capture.
    if post_ver == version_before && journal_entries.is_empty() {
        return None;
    }
    let changes = crate::lsp_host::journal_to_wire(journal_entries);
    Some(PlannedLspChange { version: post_ver, changes })
}

fn line_number(mode: LineNumbers, line: usize, active: usize) -> Option<String> {
    match mode {
        LineNumbers::Off => None,
        LineNumbers::Interval if line != active && !(line + 1).is_multiple_of(10) => None,
        LineNumbers::Relative if line != active => Some(line.abs_diff(active).to_string()),
        _ => Some((line + 1).to_string()),
    }
}

/// Default Dark Modern outlines the text area of the current line. Keep the
/// configured fill for imported themes and explicit user background overrides.
fn active_line_border(
    theme: &vsr_config::ColorTheme,
    settings: &vsr_config::Settings,
) -> Option<Color32> {
    if theme.id != "dark-modern"
        || theme.name != "Default Dark Modern"
        || !theme.colors.editor_bg.eq_ignore_ascii_case("#1F1F1F")
        || !theme.colors.editor_line_highlight_bg.eq_ignore_ascii_case("#2A2D2E")
    {
        return None;
    }
    if let Some(colors) = settings.extra.get("workbench.colorCustomizations") {
        let key = "editor.lineHighlightBackground";
        if colors.get(key).is_some()
            || colors.get("[Default Dark Modern]").and_then(|c| c.get(key)).is_some()
        {
            return None;
        }
    }
    let default = Color32::from_gray(0x28);
    Some(
        theme
            .raw_colors
            .get("editor.lineHighlightBorder")
            .map_or(default, |hex| crate::theme::hex_to_color32(hex, default)),
    )
}

/// Renders the custom code editor for `state.tabs[tab_idx]`.
pub fn show(state: &mut VsrAppState, ui: &mut Ui, tab_idx: usize, is_primary: bool) {
    let mut p = state.palette.clone();
    let resource = state.tab_options(tab_idx);
    p.semantic_enabled = resource.semantic_highlighting.unwrap_or(p.semantic_enabled);
    let font_size = resource.editor_font_size.clamp(9.0, 36.0);
    let line_height = (font_size * 1.35).round();
    let font_id = FontId::monospace(font_size);
    // egui snaps the advance of each glyph to a physical pixel. Match it
    // for pointer hit testing, selections, indentation guides and the caret.
    let char_width = ui.fonts(|f| {
        let ppp = f.pixels_per_point();
        (f.glyph_width(&font_id, 'M') * ppp).round().max(1.0) / ppp
    });
    let show_minimap = resource.editor_minimap_enabled && state.zen.is_none();
    let line_numbers_mode = resource.editor_line_numbers;
    let render_ws = resource.editor_render_whitespace;
    let tab_size = resource.editor_tab_size.max(1);
    let ctx = ui.ctx().clone();

    if is_primary {
        state.validate_snippet_session(tab_idx);
    }

    let avail_rect = ui.available_rect_before_wrap();
    // Minimap geometry derives from `editor.minimap.maxColumn`/`scale` (defaults
    // 120 and 1); cap the map on narrow panes to keep the code readable.
    let minimap_cell_w = minimap_column_width(char_width, resource.editor_minimap_scale);
    let minimap_w = if show_minimap && avail_rect.width() > 300.0 {
        minimap_width(char_width, resource.editor_minimap_max_column, resource.editor_minimap_scale)
            .min(avail_rect.width() * 0.20)
    } else {
        0.0
    };
    let layout = overview::Layout::new(avail_rect, minimap_w.round());
    let editor_rect = layout.editor;
    let pane = ui.id().with("editor-pane");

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
        && !crate::app::editing_text_field(&ctx)
        && !state.terminal_focused
        && !state.debug_console_focused
        && !state.find_bar.open
        && !crate::app::modal_input_active(state, &ctx);

    // Draw background
    let mut painter = ui.painter_at(editor_rect);
    painter.rect_filled(editor_rect, CornerRadius::ZERO, p.editor_bg);

    let Some(TabContent::Editor(doc)) = state.tabs.get(tab_idx).map(|t| &t.content) else {
        return;
    };
    let total_lines = doc.buffer.len_lines();
    let digits = (total_lines.ilog10() + 1).max(3);
    let gutter_w = match line_numbers_mode {
        LineNumbers::Off => 40.0,
        _ => (44.0 + digits as f32 * char_width).round(),
    };
    let wrap_cols = if matches!(resource.editor_word_wrap, WordWrap::Off) {
        usize::MAX
    } else {
        ((editor_rect.width() - gutter_w - 22.0) / char_width).floor().max(1.) as usize
    };
    let geometry = rows::Geometry {
        editor: editor_rect,
        gutter: gutter_w,
        line_height,
        cell: char_width,
        wrap_cols,
    };
    let mut first_line = doc.scroll.first_visible_line.min(total_lines - 1);
    let (doc_id, doc_ver, doc_lang) = (doc.id, doc.version, doc.language);

    if is_primary {
        commands::apply(state, ui, pane, tab_idx, has_focus, geometry.page_rows());
    }

    // Mouse wheel scroll inside editor
    if let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) {
        // Consume an explicit navigation before applying any manual input.
        // Neither the idle repaint nor pointer motion should re-center the caret.
        let target = if is_primary {
            state.reveal_target.take().filter(|&(id, version, pos)| {
                id == doc.id
                    && version == doc.version
                    && (pos == doc.cursor_position()
                        || doc.cursors.last().is_some_and(|c| c.head_position(&doc.buffer) == pos))
            })
        } else {
            None
        };
        if let Some((_, _, pos)) = target {
            rows::request_unfold(ui, pane, doc);
            // Navigation already sets its context. History restores the caret
            // alone, so keep the viewport when the restored row still fits.
            ensure_line_visible(doc, geometry.page_rows(), pos.line);
            if wrap_cols == usize::MAX {
                reveal_column_at(
                    doc,
                    editor_rect.width() - gutter_w - 12.,
                    char_width,
                    tab_size,
                    pos,
                );
            } else {
                rows::reveal_wrapped_at(ui, pane, doc, geometry, pos);
            }
            first_line = doc.scroll.first_visible_line;
            doc.scroll.offset_y = first_line as f32 * line_height;
        } else if wrap_cols != usize::MAX {
            rows::restore_wrapped(ui, pane, doc, geometry);
            first_line = doc.scroll.first_visible_line.min(total_lines - 1);
        }
        if ui.rect_contains_pointer(avail_rect) {
            let scroll_delta = ui.input(|i| i.smooth_scroll_delta);
            if scroll_delta.y.abs() > 0.1 || scroll_delta.x.abs() > 0.1 {
                // Only a change of logical line invalidates a wrapped origin.
                // A tiny wheel movement on a single-line file must keep it.
                let max_offset = (total_lines.saturating_sub(1) as f32) * line_height;
                if (doc.scroll.offset_y / line_height).floor() as usize != first_line {
                    doc.scroll.offset_y = first_line as f32 * line_height;
                }
                doc.scroll.offset_y = (doc.scroll.offset_y - scroll_delta.y).clamp(0.0, max_offset);
                doc.scroll.first_visible_line =
                    (doc.scroll.offset_y / line_height).floor() as usize;
                doc.scroll.offset_x = (doc.scroll.offset_x - scroll_delta.x).max(0.0);
            }
        }
        if wrap_cols != usize::MAX {
            doc.scroll.offset_x = 0.;
        }
    }

    let text_origin_x = editor_rect.left() + gutter_w;

    // Handle pointer clicks, double-clicks, drags, and gutter breakpoint clicks
    let drag_end = response.drag_stopped_by(egui::PointerButton::Primary);
    if response.secondary_clicked()
        || is_primary
            && (response.is_pointer_button_down_on()
                || response.clicked()
                || response.dragged()
                || drag_end
                || column::interrupted(ui))
    {
        let TabContent::Editor(doc) = &mut state.tabs[tab_idx].content else { return };
        // Input precedes edits. Resolve the hit against that geometry, then
        // paint the new projection if a click changed a fold or selection.
        let mut view = rows::View::new(ui, pane, &state.runtime, doc, geometry, first_line);
        view.pin(ui, pane, &mut state.highlighter, doc, &resource, geometry);
        handle_pointer_interaction(state, ui, tab_idx, geometry, &view, drag_end);
    }

    // Handle keyboard editing when focused (and track edits for LSP didChange + incremental syntax)
    let version_before = doc_ver;
    if is_primary {
        if !has_focus {
            state.signature_help = None;
            state.completion_popup = Default::default();
        } else {
            if state.completion_popup.source.is_some() && !state.completion_current() {
                state.completion_popup = Default::default();
            }
            handle_hint_keys(state, ui);
        }
    }
    let mut wrapped_before = None;
    // Pointer movement after scrolling must not reveal the caret and undo the scroll.
    if has_focus
        && ui.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    Event::Key { pressed: true, .. }
                        | Event::Text(_)
                        | Event::Paste(_)
                        | Event::Copy
                        | Event::Cut
                )
            })
        })
    {
        if wrap_cols != usize::MAX {
            if let Some(TabContent::Editor(doc)) = state.tabs.get(tab_idx).map(|t| &t.content) {
                wrapped_before = Some(rows::WrappedOrigin::capture(ui, pane, doc, geometry));
            }
        }
        let before = state.active_doc().map(|doc| (doc.version, doc.primary_cursor()));
        handle_keyboard_input(state, ui, &ctx, tab_idx, geometry.page_rows());
        if let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) {
            if before != Some((doc.version, doc.primary_cursor())) {
                rows::request_unfold(ui, pane, doc);
            }
            if matches!(resource.editor_word_wrap, WordWrap::Off) {
                reveal_column(doc, editor_rect.width() - gutter_w - 12., char_width, tab_size);
            } else {
                doc.scroll.offset_x = 0.;
            }
        }
    }

    // Apply clicked suggestions before draining syntax edits and notifying the server.
    if is_primary
        && state.completion_popup.open
        && !state.completion_popup.items.is_empty()
        && show_completion_popup(state, ui, editor_rect, gutter_w, line_height, first_line)
    {
        if let Some(doc) = state.active_doc_mut() {
            rows::request_unfold(ui, pane, doc);
            ensure_cursor_visible(doc, geometry.page_rows());
            if matches!(resource.editor_word_wrap, WordWrap::Off) {
                reveal_column(doc, editor_rect.width() - gutter_w - 12., char_width, tab_size);
            }
        }
        ctx.request_repaint();
    }

    // Apply replacements before draining the edit journal for syntax and LSP.
    let find_results = if state.find_bar.open {
        find::show_find_bar(state, ui, tab_idx, pane, avail_rect, is_primary)
    } else {
        None
    };
    let empty = vsr_editor::FindIndex::default();
    let find_matches = find_results.as_deref().and_then(|r| r.as_ref().ok()).unwrap_or(&empty);

    // Drain pending syntax edits for true incremental Tree-sitter reparse & send LSP didChange
    let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) else {
        return;
    };
    let pending_syntax_edits = doc.take_pending_syntax_edits();
    let journal = doc.take_journal();
    let post_ver = doc.version;
    if let Some(before) = wrapped_before.filter(|_| doc.id == doc_id) {
        before.after_input(ui, pane, doc, geometry, &journal);
    }
    // The journal may also contain commands handled before this frame's keyboard input.
    if let Some(path) = doc.path.as_deref() {
        if state.lsp_host.document_client(path, doc_lang).is_some() {
            if let Some(plan) = plan_lsp_did_change(version_before, post_ver, journal) {
                state.lsp_host.did_change_lazy(
                    path,
                    doc_lang,
                    plan.version as i32,
                    plan.changes,
                    || doc.buffer.text(),
                );
            }
        }
    }

    // Queue the trigger after didChange so the server sees the inserted text.
    if has_focus && doc.cursors.len() == 1 && doc.path.is_some() {
        let typed = ui.input(|i| typed_character(&i.events));
        let active = state.signature_help.as_ref().is_some_and(|s| s.open);
        if let Some(ch) = typed {
            if post_ver != version_before
                && state
                    .settings
                    .extra
                    .get("editor.parameterHints.enabled")
                    .and_then(serde_json::Value::as_bool)
                    != Some(false)
                && doc
                    .path
                    .as_deref()
                    .and_then(|path| state.lsp_host.document_client(path, doc_lang))
                    .is_some_and(|client| client.triggers_signature_help(ch, active))
            {
                state.request_signature_help();
            } else if matches!(ch, ')' | ']' | '}' | ';') {
                state.signature_help = None;
            }
        }
    } else if is_primary {
        state.signature_help = None;
    }

    // Compute document byte offsets after input. Only parse a bounded slice
    // of large files, even when the viewport contains a very long line.
    let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) else {
        return;
    };
    let total_lines = doc.buffer.len_lines();
    let scroll_x = doc.scroll.offset_x;
    let mut view = rows::View::new(ui, pane, &state.runtime, doc, geometry, first_line);
    let first_line = doc.scroll.first_visible_line.min(total_lines - 1);
    let last = view.rows.last().map_or(first_line, |row| row.line) + 1;
    // If the entire file fits the miniature, share one bounded token query
    // between both views. Larger maps highlight only their sampled prefixes.
    let map_syntax = minimap_w > 0.0
        && total_lines <= (editor_rect.height() / 2.) as usize
        && doc.buffer.len_bytes() <= 16 * 1024;
    let (start, end) = if map_syntax {
        (0, doc.buffer.len_bytes())
    } else {
        (doc.buffer.line_to_byte(first_line), doc.buffer.rope().line_to_byte(last))
    };
    let version = egui::Id::new((doc_id, post_ver, doc_lang));
    let full = doc.buffer.len_bytes() <= FULL_SYNTAX_LIMIT;
    let semantic = state.lsp_host.semantic_tokens(doc, &p, &ctx);
    let hints = if is_primary {
        state.lsp_host.inlay_hints(doc, first_line..last, resource.inlay_hints, &ctx)
    } else {
        Default::default()
    };
    let spans = cached(ui, pane.with("syntax"), version.with((start, end)), || {
        if !full {
            // These edits are not applied to the full tree. It cannot be
            // reused if a later edit brings the file back below the limit.
            state.highlighter.remove_document(doc_id);
            let slice = doc.buffer.slice_bytes(start, (start + 128 * 1024).min(end));
            return highlight_fragment(&mut state.highlighter, doc_lang, &slice, start);
        }
        let text = cached(ui, pane.with("text"), version, || doc.buffer.text());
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
                &text,
                &syntax_edits,
            );
        }
        state.highlighter.highlight_document_range(doc_id, post_ver, doc_lang, &text, start, end)
    });

    let mut hover_diag_tooltip: Option<String> = None;
    let mut hover_hint_tooltip = None;
    let mut unfold_line_clicked: Option<usize> = None;
    let mut sticky_scroll_target = None;
    let mut max_line_visual_w: f32 = 0.0;
    let rainbow_enabled = resource.editor_bracket_pair_colorization_enabled;

    if let Some(TabContent::Editor(doc)) = state.tabs.get(tab_idx).map(|t| &t.content) {
        let gutter_rect = geometry.gutter_rect();
        painter.rect_filled(gutter_rect, CornerRadius::ZERO, p.editor_gutter_bg);

        let text_area_rect =
            Rect::from_min_max(pos2(text_origin_x, editor_rect.top()), editor_rect.right_bottom());
        let mut text_painter = ui.painter_at(text_area_rect);

        let primary_pos = doc.cursor_position();
        let active_line = primary_pos.line;
        let active_border = active_line_border(&state.theme, &state.settings);
        let bracket_match = bracket::pair(ui, &state.runtime, pane, doc);
        // Unfolded chevrons appear only on gutter hover, like the default folding controls.
        let show_folds = ui.rect_contains_pointer(gutter_rect);
        let coverage = crate::testing::editor_coverage(state, doc, ui.ctx());
        let last_rendered_line = last;
        let mut diagnostics = std::collections::HashMap::new();
        for diag in &doc.diagnostics {
            let line = diag.range.start.line;
            if (first_line..last_rendered_line).contains(&line) {
                diagnostics.entry(line).or_insert_with(Vec::new).push(diag);
            }
        }
        let rainbow_spans = cached(
            ui,
            pane.with("rainbow"),
            version.with((first_line, last_rendered_line, rainbow_enabled)),
            || {
                if rainbow_enabled && doc.buffer.len_bytes() <= 256 * 1024 {
                    colorize_brackets_in_lines(&doc.buffer, first_line, last_rendered_line)
                } else {
                    Vec::new()
                }
            },
        );

        view.pin(ui, pane, &mut state.highlighter, doc, &resource, geometry);
        let headers = view.headers();
        let body_top = editor_rect.top() + headers.len() as f32 * line_height;
        // Clip the body instead of painting over its text. This also works
        // with translucent editor and gutter backgrounds in custom themes.
        let body = Rect::from_min_max(pos2(editor_rect.left(), body_top), editor_rect.max);
        painter.shrink_clip_rect(body);
        text_painter.shrink_clip_rect(body);
        let pointer_pos = ui.input(|i| i.pointer.hover_pos()).filter(|pos| pos.y >= body_top);
        let primary_clicked = ui.input(|i| i.pointer.primary_clicked());

        // Blink calculation (solid every other 530ms)
        let cursor_on =
            if matches!(resource.editor_cursor_blinking, vsr_config::CursorBlinking::Solid) {
                true
            } else {
                let elapsed_ms = state.cursor_blink_epoch.elapsed().as_millis();
                (elapsed_ms / 530).is_multiple_of(2)
            };

        for (screen_row, &row) in view.rows.iter().enumerate() {
            let line_idx = row.line;
            let y_top = editor_rect.top() + (screen_row as f32) * line_height;
            let text_row_rect = Rect::from_min_max(
                pos2(text_origin_x, y_top),
                pos2(editor_rect.right(), y_top + line_height),
            );

            // Active line highlight
            if line_idx == active_line && row.owns(primary_pos.character) {
                if let Some(border) = active_border {
                    text_painter.rect_stroke(
                        text_row_rect,
                        CornerRadius::ZERO,
                        Stroke::new(1.0_f32, border),
                        StrokeKind::Inside,
                    );
                } else {
                    painter.rect_filled(
                        Rect::from_min_max(pos2(editor_rect.left(), y_top), text_row_rect.max),
                        CornerRadius::ZERO,
                        p.editor_line_highlight_bg,
                    );
                }
            }

            // Git diff gutter marker bar
            if let Some(marker) = doc.git_markers.get(&line_idx) {
                let gx = text_origin_x + 1.0;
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

            if row.start == 0 {
                if let Some(point) = doc.breakpoints.get(line_idx) {
                    let center = pos2(editor_rect.left() + 9.0, y_top + line_height * 0.5);
                    let issue = doc
                        .path
                        .as_ref()
                        .and_then(|path| state.debug.breakpoints.issues.get(path))
                        .and_then(|issues| issues.get(&line_idx));
                    let off = state.debug.breakpoints.deactivated;
                    let failed = doc
                        .path
                        .as_ref()
                        .is_some_and(|path| state.debug.breakpoints.failed.contains_key(path));
                    paint_breakpoint(&painter, center, point, issue.is_some() || failed, off, &p);
                    let hit = Rect::from_center_size(center, egui::vec2(15., line_height));
                    if pointer_pos.is_some_and(|pos| hit.contains(pos)) {
                        let tip = crate::state::breakpoints::description(point);
                        response.clone().on_hover_text(format!(
                            "{tip}\n{}",
                            if failed {
                                "Adapter update failed. See Run and Debug."
                            } else if off {
                                "All breakpoints are deactivated. Right-click to edit."
                            } else {
                                issue.map(String::as_str).unwrap_or("Right-click to edit")
                            }
                        ));
                    }
                }
            }

            // Diagnostic dot in gutter
            let line_diagnostics = diagnostics.get(&line_idx).map_or(&[][..], Vec::as_slice);
            let line_diag_sev =
                line_diagnostics.iter().map(|d| d.severity).min_by_key(|s| match s {
                    DiagnosticSeverity::Error => 0,
                    DiagnosticSeverity::Warning => 1,
                    DiagnosticSeverity::Information => 2,
                    DiagnosticSeverity::Hint => 3,
                });
            if let Some(sev) = line_diag_sev.filter(|_| row.start == 0) {
                painter.circle_filled(
                    pos2(editor_rect.left() + 18.0, y_top + line_height * 0.5),
                    3.0,
                    p.diagnostic_color(sev),
                );
            }

            // Coverage has a separate strip between diagnostics and the
            // leftmost digit. Do not change the click target for breakpoints.
            if let Some(hit) = coverage.as_ref().and_then(|lines| lines.at(line_idx)) {
                let margin = if hit { 0.0 } else { line_height * 0.23 };
                let mark = Rect::from_min_max(
                    pos2(editor_rect.left() + 23., y_top + margin),
                    pos2(editor_rect.left() + 26., y_top + line_height - margin),
                );
                painter.rect_filled(mark, 0, if hit { p.git_added } else { p.git_deleted });
                if pointer_pos.is_some_and(|p| mark.expand2(egui::vec2(1., margin)).contains(p)) {
                    let status = if hit { "Covered" } else { "Missed" };
                    response.clone().on_hover_text(format!(
                        "Line {} · {status} in coverage snapshot",
                        line_idx + 1
                    ));
                }
            }

            // Line number
            if row.start == 0 {
                if let Some(num_str) = line_number(line_numbers_mode, line_idx, active_line) {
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
                if (show_folds || doc.folded_lines.contains(&line_idx))
                    && view.fold_end(line_idx).is_some()
                {
                    let folded = doc.folded_lines.contains(&line_idx);
                    crate::ui::icons::draw_chevron(
                        &painter,
                        pos2(text_origin_x - 9.0, y_top + line_height * 0.5),
                        14.0,
                        !folded,
                        p.muted_fg,
                    );
                }
            }

            // Avoid materializing a minified document just to paint one row.
            let line_char_start = doc.buffer.line_to_char(line_idx) + row.start;
            let line_byte_start = doc.buffer.char_to_byte(line_char_start);
            let full_len = row.end - row.start;
            let base_x = text_origin_x + 6.0 - scroll_x;
            let col_limit = if wrap_cols != usize::MAX {
                full_len
            } else {
                ((editor_rect.right() - base_x) / char_width).ceil() as usize + 1
            };
            let line_char_len = full_len.min(col_limit);
            let line_str = doc.buffer.slice_chars(line_char_start, line_char_start + line_char_len);

            // Selection highlights intersecting this line
            let mut selected = Vec::new();
            for cur in &doc.cursors {
                let (s_start, s_end) = cur.range();
                if s_start == s_end {
                    continue;
                }
                let line_end_char = line_char_start + line_char_len;
                if s_end <= line_char_start
                    || s_start > line_end_char
                    || (!row.last && s_start == line_end_char)
                {
                    continue;
                }
                let col_a = s_start.saturating_sub(line_char_start).min(line_char_len);
                let col_b = s_end.saturating_sub(line_char_start).min(line_char_len);
                if p.editor_selection_fg.is_some() && col_a < col_b {
                    selected.push(row.start + col_a..row.start + col_b);
                }
                let x_a = base_x + visual_col_offset(&line_str, col_a, tab_size) * char_width;
                let x_b = if s_end > line_end_char && row.last {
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
            let first_cell = ((text_area_rect.left() - base_x) / char_width).floor() as usize;
            for (m_idx, cells) in find::highlights(
                find_matches,
                &line_str,
                line_char_start..line_char_start + line_char_len,
                first_cell,
                tab_size,
            ) {
                let x_a = base_x + cells.start as f32 * char_width;
                let x_b = base_x + cells.end as f32 * char_width;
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
            if let Some(Some(bm)) = bracket_match.as_deref() {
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
            let leading_spaces =
                if row.start == 0 { count_leading_visual_spaces(&line_str, tab_size) } else { 0 };
            let mut indent_col = (scroll_x / char_width) as usize / tab_size * tab_size;
            while indent_col + tab_size <= leading_spaces && indent_col < col_limit {
                let gx = base_x + (indent_col as f32) * char_width;
                let color = if line_idx == active_line && indent_col + 2 * tab_size > leading_spaces
                {
                    p.editor_indent_guide_active
                } else {
                    p.editor_indent_guide
                };
                text_painter.rect_filled(
                    Rect::from_min_size(pos2(gx.round(), y_top), egui::vec2(1., line_height)),
                    0.,
                    color,
                );
                indent_col += tab_size;
            }

            // Render syntax-colored text chunks for this line
            let line_vis_w = (visual_col_offset(&line_str, line_char_len, tab_size)
                + (full_len - line_char_len) as f32)
                * char_width;
            max_line_visual_w = max_line_visual_w.max(line_vis_w);

            let from = rainbow_spans.partition_point(|b| b.line < line_idx);
            let until = rainbow_spans.partition_point(|b| b.line <= line_idx);
            let painted_right = paint_highlighted_row(
                &text_painter,
                &p,
                doc_lang,
                &line_str,
                line_byte_start,
                &spans,
                &semantic,
                &selected,
                &rainbow_spans[from..until],
                base_x,
                y_top,
                line_height,
                char_width,
                tab_size,
                &font_id,
                render_ws,
                row.start,
            );

            // Folded body "..." pill on folded header line
            if row.last && doc.folded_lines.contains(&line_idx) && view.fold_end(line_idx).is_some()
            {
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
            for diag in line_diagnostics {
                if (!row.last && diag.range.start.character >= row.end)
                    || (diag.range.end.line == line_idx
                        && diag.range.end.character <= row.start
                        && diag.range.start.character < row.start)
                {
                    continue;
                }
                let c_start =
                    diag.range.start.character.saturating_sub(row.start).min(line_char_len);
                let c_end = if diag.range.end.line == line_idx {
                    diag.range
                        .end
                        .character
                        .saturating_sub(row.start)
                        .max(c_start + 1)
                        .min(line_char_len.max(1))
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
            let mut blame_visible = false;
            if row.last && state.git_blame_enabled && line_idx == active_line {
                if let Some(doc_path) = &doc.path {
                    if let Some(blame_lines) = state.git_blame_cache.get(doc_path) {
                        if let Some(bl) = blame_lines.iter().find(|b| b.line == line_idx + 1) {
                            blame_visible = true;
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

            // Paint once after the final wrap, without changing text metrics,
            // cursor hit testing, selections or horizontal scrolling.
            if row.last
                && line_char_len == full_len
                && !blame_visible
                && !doc.folded_lines.contains(&line_idx)
            {
                if let Some(hint) = hints.at(line_idx) {
                    let rect = inlay::paint(
                        &text_painter,
                        &p,
                        text_row_rect,
                        painted_right.max(base_x + line_vis_w),
                        font_size,
                        &hint.text,
                    );
                    if rect.zip(pointer_pos).is_some_and(|(r, pos)| r.contains(pos)) {
                        hover_hint_tooltip = Some(hint.detail.clone());
                    }
                }
            }

            // Cursor(s)
            if cursor_on && has_focus {
                for cur in &doc.cursors {
                    if cur.head >= line_char_start
                        && cur.head <= line_char_start + line_char_len
                        && (row.last || cur.head < line_char_start + line_char_len)
                    {
                        let col = cur.head - line_char_start;
                        let cx = base_x + visual_col_offset(&line_str, col, tab_size) * char_width;
                        text_painter.line_segment(
                            [pos2(cx, y_top), pos2(cx, y_top + line_height)],
                            Stroke::new(2.0_f32, p.editor_cursor),
                        );
                    }
                }
            }
        }
        sticky_scroll_target = sticky::paint(
            ui,
            pane,
            doc,
            headers,
            &p,
            &semantic,
            &resource,
            editor_rect,
            text_origin_x,
            line_height,
            char_width,
            &font_id,
        );
    }

    if let Some(fold_line) = unfold_line_clicked {
        if let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) {
            doc.toggle_fold(fold_line);
        }
    }

    if let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) {
        if let Some(line) = sticky_scroll_target {
            doc.scroll.first_visible_line = line;
            doc.scroll.offset_y = line as f32 * line_height;
            ctx.request_repaint();
        }
        overview::paint(
            ui,
            pane,
            doc,
            &p,
            &layout,
            &resource,
            minimap_cell_w,
            line_height,
            text_origin_x + 6.0,
            max_line_visual_w,
            find_matches,
            map_syntax.then_some(spans.as_slice()),
            &semantic,
        );
    }

    if let Some(tip) = hover_diag_tooltip {
        egui::show_tooltip_text(&ctx, ui.layer_id(), ui.id().with("diag_tip"), tip);
    } else if let Some(tip) = hover_hint_tooltip {
        egui::show_tooltip_text(&ctx, ui.layer_id(), ui.id().with("inlay_tip"), tip);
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

// Route events in order. A frame may contain several arrows and Enter,
// or an edit that invalidates the response before the next key.
fn handle_completion_key(state: &mut VsrAppState, event: &Event, visible_lines: usize) -> bool {
    let Event::Key { key, pressed: true, modifiers, .. } = *event else { return false };
    if !state.completion_popup.open && state.completion_popup.source.is_none() {
        return false;
    }
    if !state.completion_current() {
        state.completion_popup = Default::default();
        return false;
    }
    if key == Key::Escape && modifiers == Modifiers::NONE {
        state.completion_popup = Default::default();
        return true;
    }
    if key == Key::Tab && modifiers == Modifiers::SHIFT {
        // Let the active snippet move back before falling through to outdent.
        state.completion_popup = Default::default();
        return false;
    }
    let popup = &mut state.completion_popup;
    let count = popup.items.len();
    if !popup.open || count == 0 {
        return false;
    }
    let selected = popup.selected.min(count - 1);
    match key {
        Key::ArrowDown if modifiers == Modifiers::NONE => popup.selected = (selected + 1) % count,
        Key::ArrowUp if modifiers == Modifiers::NONE => {
            popup.selected = (selected + count - 1) % count
        }
        Key::Enter | Key::Tab
            if modifiers == Modifiers::NONE
                || (key == Key::Enter && modifiers == Modifiers::SHIFT) =>
        {
            if state.accept_completion(selected, modifiers.shift) {
                if let Some(doc) = state.active_doc_mut() {
                    ensure_cursor_visible(doc, visible_lines);
                }
                state.cursor_blink_epoch = std::time::Instant::now();
            }
        }
        _ => return false,
    }
    true
}

fn show_completion_popup(
    state: &mut VsrAppState,
    ui: &mut Ui,
    editor_rect: Rect,
    gutter_w: f32,
    line_height: f32,
    first_line: usize,
) -> bool {
    if !state.completion_current() {
        state.completion_popup = Default::default();
        return false;
    }
    let p = state.palette.clone();
    let count = state.completion_popup.items.len();
    state.completion_popup.selected = state.completion_popup.selected.min(count.saturating_sub(1));

    let selected = state.completion_popup.selected;
    let request = state.completion_popup.source.as_ref().map(|s| s.request_id);
    let slot = ui.id().with("lsp_completion_selection");
    let previous = ui.data_mut(|data| {
        let last = data.get_temp::<(Option<u64>, usize)>(slot);
        data.insert_temp(slot, (request, selected));
        last
    });

    let cursor_line = state.active_doc().map_or(first_line, |d| d.cursor_position().line);
    let mut accept = None;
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
                    ui.set_max_width((editor_rect.width() - gutter_w - 24.).clamp(112., 340.));
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    let mut scroll = egui::ScrollArea::vertical().max_height(180.0).animated(false);
                    if previous.is_none_or(|(id, _)| id != request) {
                        scroll = scroll.vertical_scroll_offset(0.);
                    }
                    scroll.show(ui, |ui| {
                        for (idx, item) in state.completion_popup.items.iter().enumerate() {
                            let response = ui.selectable_label(
                                idx == selected,
                                egui::RichText::new(crate::ui::review::text(&item.label))
                                    .monospace().size(12.0),
                            );
                            if idx == selected && previous != Some((request, selected)) {
                                response.scroll_to_me(None);
                            }
                            if response.clicked() {
                                accept = Some(idx);
                            }
                        }
                    });
                    if matches!(&state.completion_popup.items[selected].text_edit,
                        Some(vsr_lsp::LspCompletionEdit::InsertReplace {insert, replace, ..}) if insert != replace)
                    {
                        ui.separator();
                        ui.weak("Enter inserts · Shift+Enter replaces");
                    }
                });
        });
    accept.is_some_and(|index| state.accept_completion(index, false))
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

/// Only direct text entry triggers parameter hints. Paste and IME batches
/// can contain arbitrary code and must not trigger on an internal delimiter.
fn typed_character(events: &[Event]) -> Option<char> {
    for event in events.iter().rev() {
        match event {
            Event::Text(text) => {
                let mut chars = text.chars();
                let ch = chars.next()?;
                return chars.next().is_none().then_some(ch);
            }
            Event::Paste(_) | Event::Cut => return None,
            _ => {}
        }
    }
    None
}

fn handle_hint_keys(state: &mut VsrAppState, ui: &Ui) {
    let Some(hint) = state.signature_help.as_ref() else { return };
    let current = state.active_doc().and_then(|d| d.path.as_ref()) == Some(&hint.path);
    if !current
        || !hint.open
        || ui.input(|i| i.key_pressed(Key::Escape) || i.pointer.primary_clicked())
    {
        state.signature_help = None;
        return;
    }
    if state.completion_popup.open {
        return;
    }
    if let Some(help) = state.signature_help.as_mut().and_then(|hint| hint.help.as_mut()) {
        let count = help.signatures.len();
        if count > 1 {
            ui.input_mut(|input| {
                let index = help.active_signature.min(count - 1);
                if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    help.active_signature = (index + 1) % count;
                } else if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    help.active_signature = (index + count - 1) % count;
                }
            });
        }
    }
    if ui.input(|i| {
        [Key::ArrowUp, Key::ArrowDown, Key::Home, Key::End, Key::PageUp, Key::PageDown]
            .iter()
            .any(|key| i.key_pressed(*key))
    }) {
        state.signature_help = None;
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
    let Some(sig_state) = state.signature_help.as_ref() else {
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
            .clamp(
                editor_rect.top() + 8.0,
                (editor_rect.bottom() - 40.0).max(editor_rect.top() + 8.0),
            );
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
    let Some(help) = sig_state.help.as_ref().filter(|h| !h.signatures.is_empty()) else {
        state.signature_help = None;
        return;
    };
    let mut close = false;
    let active_sig_idx = help.active_signature.min(help.signatures.len() - 1);
    let active_sig = &help.signatures[active_sig_idx];
    let active_param = active_sig
        .active_parameter
        .unwrap_or(help.active_parameter)
        .min(active_sig.parameters.len().saturating_sub(1));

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
    }
}

fn token_color(
    p: &ThemePalette,
    lang: LanguageId,
    kind: HighlightKind,
    semantic: Option<&Option<Color32>>,
) -> Color32 {
    if let Some(Some(color)) = semantic {
        *color
    } else if kind == HighlightKind::Plain {
        p.editor_fg
    } else if semantic.is_some() {
        // An explicit semantic clear falls all the way back to the syntax color.
        p.highlight_color(kind)
    } else {
        p.semantic_highlight_color(lang, kind).unwrap_or_else(|| p.highlight_color(kind))
    }
}

/// One galley per row keeps fractional advances consistent across token boundaries.
/// Brackets get their final colour before layout, avoiding doubled glyphs.
#[allow(clippy::too_many_arguments)]
fn paint_highlighted_row(
    painter: &Painter,
    p: &ThemePalette,
    lang: LanguageId,
    line: &str,
    line_byte_start: usize,
    spans: &[vsr_syntax::HighlightSpan],
    semantic: &Highlights,
    selected: &[std::ops::Range<usize>],
    rainbow: &[BracketColorSpan],
    base_x: f32,
    top: f32,
    line_height: f32,
    char_width: f32,
    tab_size: usize,
    font_id: &FontId,
    render_ws: RenderWhitespace,
    char_start: usize,
) -> f32 {
    let first = spans.partition_point(|s| s.byte_end <= line_byte_start);
    let mut spans = spans[first..].iter().peekable();
    let mut tokens = semantic.cursor(line_byte_start);
    let mut selections = selected.iter().peekable();
    let mut brackets = rainbow.iter().peekable();
    let mut job = egui::text::LayoutJob::default();
    let mut col = 0;
    let mut skipped_columns = 0;
    for (index, (byte, ch)) in line.char_indices().enumerate() {
        let index = index + char_start;
        if base_x + col as f32 * char_width > painter.clip_rect().right() {
            break;
        }
        // End can put thousands of glyphs to the left of the viewport.
        // Preserve logical columns and syntax offsets, skip offscreen layout.
        let count = rows::cell_width(ch, col, tab_size);
        if base_x + (col + count) as f32 * char_width < painter.clip_rect().left() - char_width {
            col += count;
            skipped_columns = col;
            continue;
        }
        let absolute = line_byte_start + byte;
        while spans.peek().is_some_and(|s| s.byte_end <= absolute) {
            spans.next();
        }
        while brackets.peek().is_some_and(|b| b.character < index) {
            brackets.next();
        }
        while selections.peek().is_some_and(|s| s.end <= index) {
            selections.next();
        }
        // Explicit selection foreground and bracket feedback outrank server colors.
        let color = if let Some(fg) =
            p.editor_selection_fg.filter(|_| selections.peek().is_some_and(|s| s.start <= index))
        {
            fg
        } else if let Some(b) = brackets.next_if(|b| b.character == index) {
            if b.unmatched {
                p.error_fg
            } else {
                p.bracket_color(b.depth)
            }
        } else {
            let kind = spans
                .peek()
                .filter(|s| s.byte_start <= absolute)
                .map_or(HighlightKind::Plain, |s| s.kind);
            token_color(p, lang, kind, tokens.at(absolute))
        };
        let start = job.text.len();
        if ch == '\t' {
            job.text.extend(std::iter::repeat_n(' ', count));
        } else {
            job.text.push(ch);
        }
        let end = job.text.len();
        if let Some(last) = job.sections.last_mut().filter(|s| s.format.color == color) {
            last.byte_range.end = end;
        } else {
            job.sections.push(egui::text::LayoutSection {
                leading_space: 0.,
                byte_range: start..end,
                format: egui::TextFormat::simple(font_id.clone(), color),
            });
        }
        if matches!(render_ws, RenderWhitespace::All) && ch.is_whitespace() {
            for i in col..col + count {
                let x = base_x + (i as f32 + 0.5) * char_width;
                let y = top + 0.5 * line_height;
                painter.circle_filled(pos2(x, y), 1.0, p.editor_whitespace_fg);
            }
        }
        col += count;
    }
    if !job.text.is_empty() {
        let galley = painter.layout_job(job);
        let y = top + (line_height - galley.size().y) * 0.5;
        let x = base_x + skipped_columns as f32 * char_width;
        let right = x + galley.size().x;
        painter.galley(pos2(x, y), galley, p.editor_fg);
        right
    } else {
        base_x
    }
}

fn paint_squiggle(painter: &Painter, x_start: f32, x_end: f32, y_base: f32, color: Color32) {
    let step = 4.0;
    let mut pts = Vec::new();
    let mut x = x_start.max(painter.clip_rect().left());
    let x_end = x_end.min(painter.clip_rect().right());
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

fn paint_breakpoint(
    painter: &Painter,
    center: egui::Pos2,
    point: &vsr_editor::document::Breakpoint,
    unverified: bool,
    off: bool,
    p: &ThemePalette,
) {
    use vsr_editor::document::Breakpoint;
    let red = Color32::from_rgb(0xE5, 0x14, 0x00);
    if off {
        let color = if unverified || point.needs_review() { p.warning_fg } else { p.muted_fg };
        painter.circle_stroke(center, 4.5, Stroke::new(1.5_f32, color));
        let slash = egui::vec2(4.5, -4.5);
        painter.line_segment([center - slash, center + slash], Stroke::new(1.5_f32, color));
    } else if unverified || point.needs_review() {
        painter.circle_stroke(center, 4.5, Stroke::new(1.75_f32, p.warning_fg));
    } else if matches!(point, Breakpoint::Log(_)) {
        let vertices =
            [(0., -5.), (5., 0.), (0., 5.), (-5., 0.)].map(|(x, y)| center + egui::vec2(x, y));
        painter.add(Shape::convex_polygon(vertices.to_vec(), red, Stroke::NONE));
    } else {
        painter.circle_filled(center, 4.5, red);
        if matches!(point, Breakpoint::Condition(_)) {
            painter.circle_filled(center, 2., p.editor_bg);
        } else if matches!(point, Breakpoint::HitCount(_)) {
            painter.line_segment(
                [center - egui::vec2(0., 2.5), center + egui::vec2(0., 2.5)],
                Stroke::new(1.75_f32, p.editor_bg),
            );
        }
    }
}

fn handle_pointer_interaction(
    state: &mut VsrAppState,
    ui: &Ui,
    tab_idx: usize,
    geometry: rows::Geometry,
    view: &rows::View,
    drag_end: bool,
) {
    let rows::Geometry {
        editor: editor_rect, gutter: gutter_w, line_height, cell: char_width, ..
    } = geometry;
    let Some(TabContent::Editor(doc)) = state.tabs.get_mut(tab_idx).map(|t| &mut t.content) else {
        return;
    };

    let primary_clicked = ui.input(|i| i.pointer.primary_clicked());
    let primary_down = ui.input(|i| i.pointer.primary_down());
    let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
    let double_clicked =
        ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary));
    let shift = ui.input(|i| i.modifiers.shift);
    let column = column::interact(ui, doc, geometry, view);
    if column != Ok(false) {
        ui.data_mut(|d| d.remove::<egui::Id>(egui::Id::new("vsr-last-editor-click")));
        state.cursor_blink_epoch = std::time::Instant::now();
        if let Err(message) = column {
            state.toast(vsr_core::NotificationLevel::Info, message);
        }
        return;
    }
    let Some(pos) = ui.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    if !editor_rect.contains(pos) {
        return;
    }

    let line_offset = ((pos.y - editor_rect.top()) / line_height).floor().max(0.0) as usize;
    // Pinned headers own their clicks. A drag that started in the body must
    // not accidentally select the text hidden beneath them.
    let click_id = egui::Id::new("vsr-last-editor-click");
    if line_offset < view.headers().len() {
        if primary_clicked {
            ui.data_mut(|data| data.remove::<egui::Id>(click_id));
        }
        return;
    }
    let row = view.rows.get(line_offset).copied();
    if ui.input(|i| i.pointer.secondary_clicked()) {
        if let Some(row) = row.filter(|_| pos.x < editor_rect.left() + gutter_w - 16.) {
            state.edit_breakpoint(tab_idx, row.line);
        }
        return;
    }
    if pos.x < editor_rect.left() + gutter_w {
        let Some(row) = row.filter(|_| primary_clicked) else { return };
        ui.data_mut(|data| data.remove::<egui::Id>(click_id));
        if pos.x >= editor_rect.left() + gutter_w - 16.0 {
            if let Some(end) = view.fold_end(row.line).filter(|_| row.start == 0) {
                if !doc.folded_lines.remove(&row.line) {
                    if let Err(message) = folding::collapse(doc, row.line, end) {
                        state.toast(vsr_core::NotificationLevel::Info, message);
                    }
                }
            }
        } else {
            doc.toggle_breakpoint(row.line);
            if let Some(path) = doc.path.clone() {
                state.sync_breakpoints_for_file(&path);
            }
        }
        return;
    }

    let text_x = editor_rect.left() + gutter_w + 6.0 - doc.scroll.offset_x;
    let target_char = if let Some(row) = row {
        row.hit(&doc.buffer, (pos.x - text_x) / char_width, doc.tab_size.max(1))
    } else if let Some(last) = view.rows.last() {
        // Below EOF, never send the caret into a final collapsed block.
        doc.buffer.line_to_char(last.line) + last.end
    } else {
        return;
    };

    // The window-wide click count is time-based. Select a word only when
    // both clicks targeted the same character in the same physical pane.
    let repeat = primary_clicked
        && ui.data_mut(|data| {
            let hit = ui.id().with((doc.id, doc.version, target_char));
            let same = data.get_temp::<egui::Id>(click_id) == Some(hit);
            data.insert_temp(click_id, hit);
            same
        });
    if double_clicked && repeat {
        let (ws, we) = vsr_editor::word_range_at(&doc.buffer, target_char);
        doc.cursors = vec![Cursor { anchor: ws, head: we, preferred_col: None }];
    } else if (primary_pressed || primary_clicked) && !shift {
        doc.cursors = vec![Cursor::collapsed(target_char)];
    } else if primary_down || primary_clicked || drag_end {
        let anchor = doc.primary_cursor().anchor;
        doc.cursors = vec![Cursor { anchor, head: target_char, preferred_col: None }];
    } else {
        return;
    }
    state.cursor_blink_epoch = std::time::Instant::now();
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

    // Some backends deliver both a shortcut and the clipboard event.
    let has_paste = events.iter().any(|e| matches!(e, Event::Paste(_)));
    let has_cut = events.contains(&Event::Cut);
    let has_copy = events.contains(&Event::Copy);
    let line_clipboard = state.settings.editor_empty_selection_clipboard;
    let mut save_requested = false;
    state.validate_snippet_session(tab_idx);

    for event in events {
        state.validate_snippet_session(tab_idx);

        if handle_completion_key(state, &event, visible_lines) {
            ctx.request_repaint();
            continue;
        }
        let navigating_snippet = state.snippet_session.is_some();
        if let Event::Key { key: Key::Tab, pressed: true, modifiers, .. } = &event {
            let ctrl = modifiers.command || modifiers.ctrl;
            if !ctrl
                && (navigating_snippet || !state.snippets.is_empty())
                && state.handle_snippet_tab_with_clipboard(
                    tab_idx,
                    modifiers.shift,
                    &read_from_clipboard().unwrap_or_default(),
                )
            {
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
                    clipboard::paste(ctx, doc, &text, line_clipboard);
                }
                Event::Copy | Event::Cut => {
                    let modifiers = ui.input(|i| i.modifiers);
                    clipboard::copy(ctx, doc, event == Event::Cut, line_clipboard, modifiers);
                }
                Event::Key { key, pressed: true, modifiers, .. } => {
                    let ctrl = modifiers.command || modifiers.ctrl;
                    let shift = modifiers.shift;

                    if ctrl {
                        match key {
                            Key::ArrowLeft => doc.move_left(shift, true),
                            Key::ArrowRight => doc.move_right(shift, true),
                            Key::Home => doc.move_to_boundary(CursorBoundary::DocumentStart, shift),
                            Key::End => doc.move_to_boundary(CursorBoundary::DocumentEnd, shift),
                            Key::Z | Key::Y => {
                                let redo = key == Key::Y || shift;
                                let changed = if redo { doc.redo() } else { doc.undo() };
                                if changed {
                                    rows::request_unfold(ui, ui.id().with("editor-pane"), doc);
                                }
                            }
                            Key::A => doc.select_all(),
                            Key::C if !has_copy => {
                                clipboard::copy(ctx, doc, false, line_clipboard, modifiers)
                            }
                            Key::X if !has_cut => {
                                clipboard::copy(ctx, doc, true, line_clipboard, modifiers)
                            }
                            Key::V if !has_paste => {
                                if let Some(text) = read_from_clipboard() {
                                    clipboard::paste(ctx, doc, &text, line_clipboard);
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
                            Key::Escape
                                if !navigating_snippet
                                    && (doc.cursors.len() > 1
                                        || column::single_selection(ui, doc)) =>
                            {
                                let head = doc.primary_cursor().head;
                                doc.cursors = vec![Cursor::collapsed(head)];
                                doc.history.break_coalesce();
                            }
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
                                // Global bindings, popup acceptance and snippet navigation
                                // have already had first use of this event.
                                if navigating_snippet
                                    || modifiers != Modifiers::NONE
                                    || !crate::emmet::expand_on_tab(&state.settings, doc)
                                {
                                    doc.indent();
                                }
                            }
                            Key::ArrowLeft => {
                                doc.move_left(shift, false);
                            }
                            Key::ArrowRight => {
                                doc.move_right(shift, false);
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
                            Key::Home => doc.move_to_boundary(CursorBoundary::LineStart, shift),
                            Key::End => doc.move_to_boundary(CursorBoundary::LineEnd, shift),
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
            crate::testing::manual_save(state, ctx, tab_id);
        }
    }
}

fn selected_text(doc: &EditorDocument) -> Option<String> {
    let selections: Vec<_> = doc
        .cursors
        .iter()
        .filter(|cursor| !cursor.is_collapsed())
        .map(|cursor| cursor.selected_text(&doc.buffer))
        .collect();
    (!selections.is_empty()).then(|| selections.join(doc.buffer.line_ending().as_str()))
}

fn ensure_cursor_visible(doc: &mut EditorDocument, visible_lines: usize) {
    ensure_line_visible(doc, visible_lines, doc.cursor_position().line);
}

fn ensure_line_visible(doc: &mut EditorDocument, visible_lines: usize, line: usize) {
    if line < doc.scroll.first_visible_line {
        doc.scroll.first_visible_line = line;
    } else if line >= doc.scroll.first_visible_line + visible_lines {
        doc.scroll.first_visible_line = line.saturating_sub(visible_lines.saturating_sub(1));
    }
}

/// Keep the primary caret inside the text viewport after keyboard input.
fn reveal_column(doc: &mut EditorDocument, width: f32, cell: f32, tab_size: usize) {
    reveal_column_at(doc, width, cell, tab_size, doc.cursor_position());
}

fn reveal_column_at(
    doc: &mut EditorDocument,
    width: f32,
    cell: f32,
    tab_size: usize,
    pos: vsr_core::Position,
) {
    let right = (width - cell).max(0.);
    // Most keystrokes fit even if every character is a full-width tab.
    if doc.scroll.offset_x == 0. && pos.character as f32 * tab_size as f32 * cell <= right {
        return;
    }
    let Some(line) = doc.buffer.line_slice(pos.line) else { return };
    let col = line
        .chars()
        .take(pos.character)
        .fold(0, |col, ch| col + rows::cell_width(ch, col, tab_size));
    let x = col as f32 * cell;
    doc.scroll.offset_x = doc.scroll.offset_x.clamp((x - right).max(0.), x);
}

fn visual_col_offset(line: &str, char_col: usize, tab_size: usize) -> f32 {
    let mut col = 0usize;
    for (i, ch) in line.chars().enumerate() {
        if i >= char_col {
            break;
        }
        col += rows::cell_width(ch, col, tab_size);
    }
    col as f32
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Monospace cell width of the default 14pt editor font (~8.4px).
    const DEFAULT_CHAR_WIDTH: f32 = 8.4;

    #[test]
    fn mixed_breaks_match_real_tree_sitter_points_and_incremental_parsing() {
        use vsr_editor::{EditOp, PendingSyntaxEdit, TextBuffer};

        let (grammar, _) = vsr_syntax::grammar_spec(LanguageId::Rust).unwrap();
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&grammar).unwrap();
        let prefix = "/*a\r\n雪\r🌍\u{2028}*/ ";
        let old = "/*b\rβ\u{85}\u{2029}*/";
        let new = "/*c\r\nδ\u{b}\u{c}*/";
        let source = format!("{prefix}{old} fn main() {{}}");
        let mut tree = parser.parse(&source, None).unwrap();
        let mut buffer = TextBuffer::from_text(&source);
        let op = EditOp::new(prefix.chars().count(), old, new);
        let edit = PendingSyntaxEdit::from_op(&buffer, &op);
        let input = vsr_syntax::SyntaxEdit {
            start_byte: edit.start_byte,
            old_end_byte: edit.old_end_byte,
            new_end_byte: edit.new_end_byte,
            start_pos: edit.start_pos,
            old_end_pos: edit.old_end_pos,
            new_end_pos: edit.new_end_pos,
        }
        .to_input_edit();
        let before = tree.root_node().named_child(1).unwrap();
        assert_eq!(input.start_position, before.start_position());
        assert_eq!(input.old_end_position, before.end_position());
        op.apply(&mut buffer);
        tree.edit(&input);
        let full = parser.parse(buffer.text(), None).unwrap();
        assert_eq!(input.new_end_position, full.root_node().named_child(1).unwrap().end_position());
        let incremental = parser.parse(buffer.text(), Some(&tree)).unwrap();
        let function = incremental.root_node().named_child(2).unwrap();
        assert_eq!(function.kind(), "function_item");
        assert_eq!(function.range(), full.root_node().named_child(2).unwrap().range());
    }

    #[test]
    fn wrapped_row_layers_selection_and_brackets_above_semantic_and_lexical_colors() {
        let buffer = vsr_editor::TextBuffer::from_text("head α()z");
        let tokens =
            [vsr_lsp::client::semantic::Token { line: 0, start: 5, end: 8, kind: 0, modifiers: 0 }];
        let semantic = Highlights::fixture(&buffer, &tokens, &[Some(Color32::RED)]);
        let brackets = colorize_brackets_in_lines(&buffer, 0, 1);
        let mut theme = vsr_config::ColorTheme::dark_modern();
        theme.raw_colors.insert("editor.selectionForeground".into(), "#00FF00".into());
        let palette = ThemePalette::from_theme(&theme);
        let syntax = [vsr_syntax::HighlightSpan::new(5, 10, HighlightKind::Comment)];
        let output = egui::Context::default().run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                paint_highlighted_row(
                    ui.painter(),
                    &palette,
                    LanguageId::Rust,
                    "α()z",
                    5,
                    &syntax,
                    &semantic,
                    std::slice::from_ref(&(7..8)),
                    &brackets,
                    20.,
                    20.,
                    24.,
                    9.,
                    4,
                    &FontId::monospace(14.),
                    RenderWhitespace::None,
                    5,
                );
            });
        });
        let job = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == "α()z" => Some(&text.galley.job),
                _ => None,
            })
            .expect("painted row");
        let sections: Vec<_> = job
            .sections
            .iter()
            .map(|s| (&job.text[s.byte_range.clone()], s.format.color))
            .collect();
        assert_eq!(
            sections,
            [
                ("α", Color32::RED),
                ("(", palette.bracket_color(0)),
                (")", Color32::GREEN),
                ("z", palette.tok_comment),
            ]
        );
    }

    #[test]
    fn signature_triggers_only_use_direct_entry() {
        assert_eq!(typed_character(&[Event::Text("(".into())]), Some('('));
        assert_eq!(typed_character(&[Event::Text("a(".into())]), None);
        assert_eq!(typed_character(&[Event::Text("(".into()), Event::Paste(",".into())]), None);
        assert_eq!(typed_character(&[Event::Text("🔥".into())]), Some('🔥'));
    }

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
        let count = journal.len();
        let plan = plan_lsp_did_change(version_before, post_ver, journal)
            .expect("nonempty journal must be sent even without a version delta");
        assert_eq!(plan.version, post_ver);
        assert_eq!(plan.changes.len(), count);
    }

    #[test]
    fn full_sync_before_version_capture_is_distinct_from_an_idle_frame() {
        use vsr_editor::{EditGroup, EditOp};

        let mut doc = EditorDocument::from_text(
            vsr_core::DocumentId::new(1),
            None,
            LanguageId::Rust,
            "a\r\nb",
        );
        doc.apply_ops(
            vec![EditOp::delete(2, "\n")],
            vec![Cursor::collapsed(2)],
            EditGroup::Command,
        );
        let version = doc.version;
        let plan = plan_lsp_did_change(version, version, doc.take_journal())
            .expect("a command splitting CRLF still needs a notification");
        assert_eq!(plan.version, version);
        assert!(plan.changes.is_empty());
        assert!(plan_lsp_did_change(version, version, doc.take_journal()).is_none());
        let plan = plan_lsp_did_change(version - 1, version, vec![])
            .expect("changed version without a usable journal");
        assert!(plan.changes.is_empty());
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
        assert!(plan_lsp_did_change(doc.version, doc.version, Vec::new()).is_none());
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
        let plan = plan_lsp_did_change(version_before, post_ver, journal)
            .expect("version delta must send");
        assert_eq!(plan.version, post_ver);
        assert_eq!(plan.changes.len(), 2, "one plan, both edits, in order");
    }
}

#[cfg(test)]
mod input_tests {
    use super::*;

    mod column;

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    fn frame(ctx: &egui::Context, state: &mut VsrAppState, events: Vec<Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(850., 600.))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(state, ui, 0, true));
        });
    }

    fn editor() -> (egui::Context, VsrAppState) {
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        state.new_untitled_tab();
        state.editor_focused = true;
        (ctx, state)
    }

    fn pointer(pos: egui::Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn click(ctx: &egui::Context, state: &mut VsrAppState, pos: egui::Pos2) {
        frame(ctx, state, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(ctx, state, vec![pointer(pos, pressed)]);
        }
    }

    #[test]
    fn definition_navigation_unfolds_only_ancestors_once() {
        let (ctx, mut state) = editor();
        let doc = state.active_doc_mut().unwrap();
        doc.language = LanguageId::Rust;
        doc.replace_all_text(
            "fn a() {\r\n  if ok {\r\n    target();\r\n  }\r\n}\r\nfn b() {\r\n  other();\r\n}",
        );
        doc.folded_lines.extend([0, 1, 5]);
        let target = vsr_core::Position::new(2, 4);
        doc.set_cursor_position(target);
        state.reveal_target = Some((doc.id, doc.version, target));
        frame(&ctx, &mut state, vec![]);
        let doc = state.active_doc_mut().unwrap();
        assert_eq!(doc.cursor_position(), target);
        assert_eq!(doc.folded_lines.iter().copied().collect::<Vec<_>>(), [5]);
        doc.folded_lines.insert(1);
        frame(&ctx, &mut state, vec![]);
        assert!(state.active_doc().unwrap().folded_lines.contains(&1));
    }

    #[test]
    fn definition_navigation_keeps_a_wrapped_jump_on_small_scroll_and_reveals_after_motion() {
        let (ctx, mut state) = editor();
        state.settings.editor_word_wrap = WordWrap::On;
        state.settings.editor_sticky_scroll_enabled = false;
        let prefix = "🌍Ж\t".repeat(2800);
        let col = prefix.chars().count();
        let doc = state.active_doc_mut().unwrap();
        doc.replace_all_text(&format!("{prefix}target"));
        let target = vsr_core::Position::new(0, col);
        doc.set_cursor_position(target);
        state.reveal_target = Some((doc.id, doc.version, target));

        let draw_at = |state: &mut VsrAppState, width, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 600.))),
                events,
                ..Default::default()
            };
            let mut start = None;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let id = state.active_doc().unwrap().id;
                    let slot = ui.id().with("editor-pane").with(("wrapped-start", id));
                    let idx =
                        state.tabs.iter().position(|t| Some(t.id) == state.active_tab).unwrap();
                    show(state, ui, idx, true);
                    start = ui.data(|d| d.get_temp::<rows::WrappedStart>(slot));
                });
            });
            start.map_or(0, |anchor| anchor.start)
        };

        let draw = |state: &mut VsrAppState, events| draw_at(state, 850., events);
        let start = draw(&mut state, vec![]);
        assert!(start > col / 2 && start < col);
        let original = state.active_tab.unwrap();
        state.new_untitled_tab();
        assert_eq!(draw(&mut state, vec![]), 0);
        state.select_tab(original);
        assert_eq!(draw(&mut state, vec![]), start);
        assert!(draw_at(&mut state, 480., vec![]) > col / 2);
        assert_eq!(draw(&mut state, vec![]), start);
        assert_eq!(state.active_doc().unwrap().cursor_position(), target);
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., -2.),
            modifiers: Modifiers::NONE,
        };
        assert_eq!(draw(&mut state, vec![Event::PointerMoved(pos2(200., 120.)), wheel]), start);
        assert_eq!(draw(&mut state, vec![key(Key::ArrowRight, Modifiers::NONE)]), start);
        assert_eq!(state.active_doc().unwrap().cursor_position().character, col + 1);
        assert_eq!(draw(&mut state, vec![Event::Text("Ж".into())]), start);
        assert_eq!(state.active_doc().unwrap().cursor_position().character, col + 2);
        // Reveal a distant cursor even when the previous origin is already gone.
        assert_eq!(draw(&mut state, vec![key(Key::Home, Modifiers::NONE)]), 0);
        crate::actions::execute_command(&mut state, &ctx, "undo");
        assert!(draw(&mut state, vec![]) > col / 2);
        assert_eq!(state.active_doc().unwrap().cursor_position().character, col + 1);
        assert_eq!(draw(&mut state, vec![key(Key::Home, Modifiers::NONE)]), 0);
        crate::actions::execute_command(&mut state, &ctx, "redo");
        assert!(draw(&mut state, vec![]) > col / 2);
        assert_eq!(state.active_doc().unwrap().cursor_position().character, col + 2);
        assert_eq!(draw(&mut state, vec![key(Key::Home, Modifiers::NONE)]), 0);
        assert!(draw(&mut state, vec![key(Key::End, Modifiers::NONE)]) > col / 2);
        assert_eq!(state.active_doc().unwrap().cursor_position().character, col + 7);
    }

    #[test]
    fn secondary_gutter_click_edits_the_painted_line_without_toggling() {
        let (ctx, mut state) = editor();
        state.settings.editor_font_size = 14.;
        state.settings.editor_sticky_scroll_enabled = false;
        state.settings.editor_word_wrap = WordWrap::Off;
        state.settings.editor_line_numbers = LineNumbers::Off;
        let doc = state.active_doc_mut().unwrap();
        doc.language = LanguageId::Rust;
        doc.replace_all_text("prefix\nfn f() {\n    hidden();\n}\nvisible\nlast");
        doc.scroll.first_visible_line = 1;
        doc.folded_lines.insert(1);
        let pos = pos2(22., 36.);
        frame(&ctx, &mut state, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut state,
                vec![Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
        assert_eq!(state.debug.breakpoints.draft.as_ref().unwrap().line, 4);
        assert!(state.active_doc().unwrap().breakpoints.is_empty());
        assert_eq!(state.active_view, crate::state::ActivityView::Debug);
    }

    #[test]
    fn folding_gutter_click_relocates_only_a_hidden_empty_caret() {
        let (ctx, mut state) = editor();
        state.settings.editor_font_size = 14.;
        state.settings.editor_sticky_scroll_enabled = false;
        state.settings.editor_line_numbers = LineNumbers::Off;
        let doc = state.active_doc_mut().unwrap();
        doc.language = LanguageId::Rust;
        doc.replace_all_text("fn a() {\r\n    body();\r\n}\r\nlast");
        doc.set_cursor_position(vsr_core::Position::new(1, 5));
        let revision = doc.version;
        let header = pos2(40., 17.);
        click(&ctx, &mut state, header);
        let doc = state.active_doc().unwrap();
        assert!(doc.folded_lines.contains(&0));
        assert_eq!(doc.cursor_position(), vsr_core::Position::new(0, 0));
        click(&ctx, &mut state, header);
        let doc = state.active_doc_mut().unwrap();
        assert!(doc.folded_lines.is_empty());
        doc.set_selection(vsr_core::Position::new(1, 5), vsr_core::Position::new(1, 4));
        let cursor = doc.primary_cursor();
        click(&ctx, &mut state, header);
        let doc = state.active_doc().unwrap();
        assert!(doc.folded_lines.is_empty());
        assert_eq!(doc.primary_cursor(), cursor);
        assert_eq!(doc.version, revision);
    }

    #[test]
    fn clicks_below_a_fold_edit_and_break_only_on_the_painted_line() {
        let (ctx, mut state) = editor();
        state.settings.editor_font_size = 14.;
        state.settings.editor_sticky_scroll_enabled = false;
        state.settings.editor_word_wrap = WordWrap::Off;
        state.settings.editor_line_numbers = LineNumbers::Off;
        let doc = state.active_doc_mut().unwrap();
        doc.language = LanguageId::Rust;
        doc.replace_all_text("prefix\nfn f() {\n    hidden();\n}\nvisible\nlast");
        doc.scroll.first_visible_line = 1;
        doc.folded_lines.insert(1);
        click(&ctx, &mut state, pos2(22., 36.));
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.breakpoints.iter().copied().collect::<Vec<_>>(), [4]);
        assert!(doc.folded_lines.contains(&1));
        click(&ctx, &mut state, pos2(52., 36.));
        frame(&ctx, &mut state, vec![Event::Text("ok ".into())]);
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.buffer.line_content(2), "    hidden();");
        assert_eq!(doc.buffer.line_content(4), "ok visible");
        assert_eq!(doc.cursor_position().line, 4);
    }

    #[test]
    fn pointer_on_wrapped_continuation_and_drag_use_the_same_character_boundary() {
        let (ctx, mut state) = editor();
        state.settings.editor_font_size = 14.;
        state.settings.editor_word_wrap = WordWrap::On;
        state.settings.editor_line_numbers = LineNumbers::Off;
        state.settings.editor_sticky_scroll_enabled = false;
        let doc = state.active_doc_mut().unwrap();
        doc.replace_all_text(&format!("{}\nnext", "Ж".repeat(260)));
        doc.scroll.offset_x = 80.;
        let end = pos2(52., 36.);
        click(&ctx, &mut state, end);
        let doc = state.active_doc().unwrap();
        let boundary = doc.primary_cursor().head;
        assert_eq!(doc.scroll.offset_x, 0.);
        assert_eq!(doc.cursor_position().line, 0);
        assert!((10..260).contains(&boundary));
        let start = pos2(52., 16.);
        frame(&ctx, &mut state, vec![Event::PointerMoved(start), pointer(start, true)]);
        frame(&ctx, &mut state, vec![Event::PointerMoved(end)]);
        frame(&ctx, &mut state, vec![pointer(end, false)]);
        assert_eq!(state.active_doc().unwrap().primary_cursor().range(), (0, boundary));
        frame(&ctx, &mut state, vec![Event::Text("ok".into())]);
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.buffer.line_content(0), format!("ok{}", "Ж".repeat(260 - boundary)));
        assert_eq!(doc.buffer.line_content(1), "next");
    }

    #[test]
    fn unwrapped_click_accounts_for_both_scroll_offsets() {
        let (ctx, mut state) = editor();
        state.settings.editor_font_size = 14.;
        state.settings.editor_word_wrap = WordWrap::Off;
        state.settings.editor_line_numbers = LineNumbers::Off;
        state.settings.editor_sticky_scroll_enabled = false;
        let doc = state.active_doc_mut().unwrap();
        doc.replace_all_text(&format!("a\nb\nc\n{}", "z".repeat(230)));
        doc.scroll.first_visible_line = 2;
        frame(&ctx, &mut state, vec![]);
        let cell = ctx.fonts(|fonts| fonts.glyph_width(&FontId::monospace(14.), 'M').round());
        state.active_doc_mut().unwrap().scroll.offset_x = 10. * cell;
        click(&ctx, &mut state, pos2(54., 36.));
        let pos = state.active_doc().unwrap().cursor_position();
        assert_eq!((pos.line, pos.character), (3, 10));
    }

    #[test]
    fn definition_navigation_reveals_unicode_column_once_and_preserves_manual_scroll() {
        let (ctx, mut state) = editor();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jump.txt");
        let prefix = "Ж🌍\t".repeat(900);
        std::fs::write(&path, format!("header\r\n{prefix}target")).unwrap();
        let doc = state.active_doc_mut().unwrap();
        doc.path = Some(path.canonicalize().unwrap());
        doc.replace_all_text(&format!("header\r\n{prefix}target"));
        state.settings.editor_word_wrap = WordWrap::Off;
        let col = prefix.chars().count();
        state.open_file_at(&path, 2, col + 1);
        frame(&ctx, &mut state, vec![]);
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.cursor_position(), vsr_core::Position::new(1, col));
        let font = FontId::monospace(state.tab_options(0).editor_font_size.clamp(9., 36.));
        let cell = ctx.fonts(|f| {
            let ppp = f.pixels_per_point();
            (f.glyph_width(&font, 'M') * ppp).round().max(1.) / ppp
        });
        let target_x = visual_col_offset(&prefix, col, doc.tab_size.max(1)) * cell;
        assert!((0.0..850.).contains(&(target_x - doc.scroll.offset_x)));
        state.active_doc_mut().unwrap().scroll.offset_x = 31.;
        frame(&ctx, &mut state, vec![Event::PointerMoved(pos2(200., 120.))]);
        assert_eq!(state.active_doc().unwrap().scroll.offset_x, 31.);
        state.settings.editor_word_wrap = WordWrap::On;
        state.open_file_at(&path, 2, col + 1);
        frame(&ctx, &mut state, vec![]);
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.scroll.offset_x, 0.);
        assert_eq!(doc.scroll.first_visible_line, 1);
        assert_eq!(doc.cursor_position(), vsr_core::Position::new(1, col));
    }

    #[test]
    fn modified_home_and_end_extend_selection_and_reveal_both_axes() {
        let (ctx, mut state) = editor();
        state.settings.editor_word_wrap = WordWrap::Off;
        let doc = state.active_doc_mut().unwrap();
        doc.replace_all_text(&format!("{}{}\t🌍", "line\n".repeat(90), "x".repeat(1_200)));
        doc.cursors = vec![Cursor::collapsed(3)];
        let end = doc.buffer.len_chars();
        frame(&ctx, &mut state, vec![key(Key::End, Modifiers::CTRL | Modifiers::SHIFT)]);
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.cursors, [Cursor::selection(3, end)]);
        assert!(doc.scroll.first_visible_line > 0);
        assert!(doc.scroll.offset_x > 0.);
        frame(&ctx, &mut state, vec![key(Key::Home, Modifiers::COMMAND | Modifiers::SHIFT)]);
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.cursors, [Cursor::selection(3, 0)]);
        assert_eq!(doc.scroll.first_visible_line, 0);
        assert_eq!(doc.scroll.offset_x, 0.);
        frame(&ctx, &mut state, vec![key(Key::End, Modifiers::COMMAND)]);
        assert_eq!(state.active_doc().unwrap().cursors, [Cursor::collapsed(end)]);
        frame(
            &ctx,
            &mut state,
            vec![key(Key::Home, Modifiers::CTRL), Event::Text("first ".into())],
        );
        assert!(state.active_doc().unwrap().buffer.text().starts_with("first line\n"));
    }

    #[test]
    fn plain_home_and_end_do_not_discard_secondary_carets() {
        let (ctx, mut state) = editor();
        let doc = state.active_doc_mut().unwrap();
        doc.replace_all_text("   a\n\tb");
        doc.cursors = vec![Cursor::collapsed(4), Cursor::collapsed(7)];
        frame(&ctx, &mut state, vec![key(Key::Home, Modifiers::NONE)]);
        assert_eq!(
            state.active_doc().unwrap().cursors,
            [Cursor::collapsed(3), Cursor::collapsed(6)]
        );
        frame(&ctx, &mut state, vec![key(Key::End, Modifiers::SHIFT)]);
        assert_eq!(selected_text(state.active_doc().unwrap()).unwrap(), "a\nb");
    }

    #[test]
    fn lexer_fragments_preserve_document_bytes_after_multibyte_text() {
        let mut syntax = SyntaxHighlighter::new();
        let lang = LanguageId::Sql;
        assert!(!SyntaxHighlighter::has_tree_sitter_grammar(lang));
        let prefix = "-- комментарий 🌍\r\n";
        let query = "SELECT 'мир', 42 FROM books;";
        let start = prefix.len();
        let spans = highlight_fragment(&mut syntax, lang, query, start);
        let full = format!("{prefix}{query}");
        let number = full.find("42").unwrap();
        assert!(spans.iter().any(|s| s.byte_start == number && s.kind == HighlightKind::Number));
        for span in spans {
            assert!(span.byte_start >= start && span.byte_end <= full.len());
            assert!(full.is_char_boundary(span.byte_start) && full.is_char_boundary(span.byte_end));
        }
    }

    #[test]
    fn edits_above_the_fragment_threshold_discard_the_old_syntax_tree() {
        let (ctx, mut state) = editor();
        let initial = "fn first() { work(); }\n";
        let changed = "const LIMIT: i32 = 42;\n";
        let doc = state.active_doc_mut().unwrap();
        doc.language = LanguageId::Rust;
        doc.replace_all_text(initial);
        let (id, version, lang) = (doc.id, doc.version, doc.language);
        frame(&ctx, &mut state, vec![]);
        assert!(state.highlighter.enclosing_scopes(id, version, lang, 0).is_some());

        // Paint two frames above the limit. The final deletion alone is not
        // a complete edit history relative to the original syntax tree.
        let doc = state.active_doc_mut().unwrap();
        doc.cursors = vec![Cursor::selection(initial.len(), initial.len())];
        doc.insert_text(&format!("//{}", "x".repeat(FULL_SYNTAX_LIMIT)));
        frame(&ctx, &mut state, vec![]);
        assert!(state.highlighter.enclosing_scopes(id, version, lang, 0).is_none());
        let doc = state.active_doc_mut().unwrap();
        doc.cursors = vec![Cursor::selection(0, initial.len())];
        doc.insert_text(changed);
        frame(&ctx, &mut state, vec![]);
        let doc = state.active_doc_mut().unwrap();
        doc.cursors = vec![Cursor::selection(changed.len(), doc.buffer.len_chars())];
        doc.delete_selections();
        assert_eq!(doc.buffer.text(), changed);
        let version = doc.version;
        frame(&ctx, &mut state, vec![]);
        assert!(state.highlighter.enclosing_scopes(id, version, lang, 0).is_some());
        let expected = SyntaxHighlighter::new().highlight_range(lang, changed, 0, changed.len());
        assert_eq!(
            state.highlighter.highlight_document_range(
                id,
                version,
                lang,
                changed,
                0,
                changed.len()
            ),
            expected
        );
    }

    #[test]
    fn sticky_click_preserves_selection_and_routes_body_and_disabled_clicks() {
        let (ctx, mut state) = editor();
        state.settings.editor_font_size = 14.;
        state.settings.editor_sticky_scroll_enabled = true;
        let doc = state.active_doc_mut().unwrap();
        doc.language = LanguageId::Rust;
        doc.replace_all_text("impl T {\n\n    fn run() {\n        a();\n        b();\n        c();\n        d();\n    }\n}\n");
        doc.scroll.first_visible_line = 3;
        doc.cursors = vec![Cursor::selection(0, 4)];
        click(&ctx, &mut state, pos2(23., 36.));
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.scroll.first_visible_line, 1);
        assert_eq!(doc.scroll.offset_y, 19.);
        assert!(doc.breakpoints.is_empty());
        assert_eq!(selected_text(doc).as_deref(), Some("impl"));

        state.active_doc_mut().unwrap().scroll.first_visible_line = 3;
        click(&ctx, &mut state, pos2(153., 56.));
        assert_eq!(state.active_doc().unwrap().cursor_position().line, 5);
        click(&ctx, &mut state, pos2(126., 16.));
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.scroll.first_visible_line, 0);
        assert_eq!(doc.cursor_position().line, 5);

        state.settings.editor_sticky_scroll_enabled = false;
        state.active_doc_mut().unwrap().scroll.first_visible_line = 3;
        click(&ctx, &mut state, pos2(179., 16.));
        assert_eq!(state.active_doc().unwrap().cursor_position().line, 3);
    }

    #[test]
    fn sticky_numbers_match_editor_modes_and_active_border_respects_custom_themes() {
        assert_eq!(line_number(LineNumbers::Off, 9, 13), None);
        assert_eq!(line_number(LineNumbers::Interval, 8, 13), None);
        assert_eq!(line_number(LineNumbers::Interval, 9, 13).as_deref(), Some("10"));
        assert_eq!(line_number(LineNumbers::Relative, 9, 13).as_deref(), Some("4"));
        assert_eq!(line_number(LineNumbers::Relative, 13, 13).as_deref(), Some("14"));
        let theme = vsr_config::ColorTheme::dark_modern();
        let mut settings = vsr_config::Settings::default();
        assert_eq!(active_line_border(&theme, &settings), Some(Color32::from_gray(0x28)));
        assert_eq!(active_line_border(&vsr_config::ColorTheme::dark_plus(), &settings), None);
        let mut translucent = theme.clone();
        translucent.colors.editor_bg = "#1F1F1F80".into();
        assert_eq!(active_line_border(&translucent, &settings), None);
        settings.extra.insert(
            "workbench.colorCustomizations".into(),
            serde_json::json!({
                "[Default Dark Modern]": { "editor.lineHighlightBackground": "#2A2D2E" }
            }),
        );
        assert_eq!(active_line_border(&theme, &settings), None);
    }

    #[test]
    fn word_navigation_extends_unicode_selection_and_paste_is_literal() {
        let (ctx, mut state) = editor();
        frame(&ctx, &mut state, vec![Event::Text("шаг 🔑".into())]);
        frame(&ctx, &mut state, vec![key(Key::ArrowLeft, Modifiers::CTRL | Modifiers::SHIFT)]);
        assert_eq!(selected_text(state.active_doc().unwrap()).as_deref(), Some("🔑"));
        frame(&ctx, &mut state, vec![key(Key::V, Modifiers::CTRL), Event::Paste("(".into())]);
        assert_eq!(state.active_doc().unwrap().buffer.text(), "шаг (");
        frame(&ctx, &mut state, vec![key(Key::Z, Modifiers::CTRL)]);
        assert_eq!(state.active_doc().unwrap().buffer.text(), "шаг 🔑");
        frame(&ctx, &mut state, vec![key(Key::Y, Modifiers::CTRL)]);
        assert_eq!(state.active_doc().unwrap().buffer.text(), "шаг (");
    }

    #[test]
    fn cut_copies_each_selection_and_leaves_unselected_text_intact() {
        let mut doc = EditorDocument::from_text(
            vsr_core::DocumentId::new(1),
            None,
            LanguageId::PlainText,
            "я + 🐾!",
        );
        doc.cursors = vec![Cursor::selection(0, 1), Cursor::collapsed(3), Cursor::selection(4, 5)];
        assert_eq!(selected_text(&doc).as_deref(), Some("я\n🐾"));
        doc.delete_selections();
        assert_eq!(doc.buffer.text(), " + !");
        assert!(doc.undo());
        assert_eq!(doc.buffer.text(), "я + 🐾!");
    }

    #[test]
    fn find_fields_own_input_and_replace_all_is_one_edit() {
        let (ctx, mut state) = editor();
        frame(&ctx, &mut state, vec![Event::Text("🌲 один 🌲".into())]);
        crate::actions::execute_command(&mut state, &ctx, "actions.find");
        frame(&ctx, &mut state, vec![]);
        frame(&ctx, &mut state, vec![Event::Text("🌲".into())]);
        assert_eq!(state.find_bar.total_matches, 2);
        frame(&ctx, &mut state, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(state.active_doc().unwrap().primary_cursor().range(), (7, 8));
        crate::actions::execute_command(&mut state, &ctx, "editor.action.startFindReplaceAction");
        frame(&ctx, &mut state, vec![]);
        frame(&ctx, &mut state, vec![Event::Text("мир".into())]);
        assert_eq!(state.active_doc().unwrap().buffer.text(), "🌲 один 🌲");
        frame(&ctx, &mut state, vec![key(Key::Enter, Modifiers::CTRL | Modifiers::COMMAND)]);
        assert_eq!(state.active_doc().unwrap().buffer.text(), "мир один мир");
        assert!(state.active_doc_mut().unwrap().undo());
        assert_eq!(state.active_doc().unwrap().buffer.text(), "🌲 один 🌲");
    }
}
