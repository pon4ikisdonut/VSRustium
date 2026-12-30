//! A transient, read-only view. The editor still owns the only buffer and history.
use super::Block;
use crate::state::{TabContent, VsrAppState};
use egui::{Color32, Context, Rect, Ui};
use std::borrow::Cow;
use vsr_core::{DocumentId, LanguageId, NotificationLevel};
use vsr_editor::EditorDocument;

pub(crate) struct Side {
    pub(crate) tab: u64,
    focused: bool,
    cache: Option<Cache>,
}

struct Cache {
    revision: (DocumentId, u64),
    colors: [Color32; 4],
    blocks: Result<Vec<Block<'static>>, &'static str>,
}

// Bound both parsing and the number of widgets created on every editor repaint.
fn parse(
    doc: &EditorDocument,
    visuals: &egui::Visuals,
) -> Result<Vec<Block<'static>>, &'static str> {
    if doc.buffer.len_bytes() > 128 * 1024 || doc.buffer.len_lines() > 4096 {
        return Err("Live preview supports up to 128 KiB and 4,096 lines.");
    }
    let source = doc.buffer.text();
    let blocks = super::render(&source, visuals);
    let mut cells = 0;
    let mut sections = 0;
    for block in &blocks {
        match block {
            Block::Table(rows) => cells += rows.len() * rows[0].len(),
            Block::Text(job) => sections += job.sections.len(),
            Block::Code(_) => {}
        }
    }
    if blocks.len() > 512 || cells > 1024 || sections > 16384 {
        return Err("Too much formatting for live preview. Use Markdown: Open Preview.");
    }
    Ok(blocks
        .into_iter()
        .map(|block| match block {
            Block::Text(job) => Block::Text(job),
            Block::Code(code) => Block::Code(code),
            Block::Table(rows) => Block::Table(
                rows.into_iter()
                    .map(|row| row.into_iter().map(|cell| Cow::Owned(cell.into_owned())).collect())
                    .collect(),
            ),
        })
        .collect())
}

impl Side {
    fn body(&mut self, ui: &mut Ui, doc: &EditorDocument) {
        let revision = (doc.id, doc.version);
        let v = ui.visuals();
        let colors = [v.text_color(), v.strong_text_color(), v.weak_text_color(), v.code_bg_color];
        let cache =
            self.cache.get_or_insert_with(|| Cache { revision, colors, blocks: parse(doc, v) });
        if cache.revision != revision || cache.colors != colors {
            *cache = Cache { revision, colors, blocks: parse(doc, v) };
        }
        match &cache.blocks {
            Ok(blocks) => super::paint(ui, blocks.iter().cloned()),
            Err(message) => {
                ui.label(*message);
            }
        }
    }
}

pub(crate) fn open(state: &mut VsrAppState, ctx: &Context) {
    let Some(tab) = state
        .active_tab
        .filter(|_| state.active_doc().is_some_and(|doc| doc.language == LanguageId::Markdown))
    else {
        state.toast(NotificationLevel::Info, "Open a Markdown document first.");
        return;
    };
    if state.markdown_side.as_ref().is_none_or(|side| side.tab != tab) {
        state.markdown_side = Some(Side { tab, focused: false, cache: None });
    }
    ctx.request_repaint();
}

pub(crate) fn focused(state: &VsrAppState) -> bool {
    state.markdown_side.as_ref().is_some_and(|s| s.focused)
        && !state.editor_focused
        && !state.terminal_focused
        && !state.debug_console_focused
}

pub(crate) fn close(state: &mut VsrAppState) {
    if focused(state) {
        state.editor_focused = state.active_doc().is_some();
    }
    state.markdown_side = None;
    state.request_repaint();
}

pub(crate) fn layout(area: Rect, split: bool) -> (Rect, Rect) {
    if area.width() >= if split { 760. } else { 560. } {
        let fraction = if split { 0.34 } else { 0.46 };
        let edge = (area.right() - (area.width() * fraction).min(620.)).floor();
        (area.with_max_x(edge - 1.), area.with_min_x(edge))
    } else {
        // Keep the entire editor width for both groups. In a short viewport
        // retain just the preview header with its close button.
        let height = if area.height() < 200. { 30. } else { area.height() * 0.42 };
        let edge = (area.bottom() - height.min(area.height() * 0.5)).floor();
        (area.with_max_y(edge - 1.), area.with_min_y(edge))
    }
}

/// Resolve the focus change before either split editor handles the keyboard.
pub(crate) fn prepare(state: &mut VsrAppState, ui: &Ui, area: Rect) -> (Rect, Option<Rect>) {
    if state.markdown_side.is_none() {
        return (area, None);
    }
    let had_focus = focused(state);
    let pressed = ui.input(|i| i.pointer.primary_pressed())
        && !crate::app::modal_input_active(state, ui.ctx())
        && !ui.memory(|m| m.any_popup_open());
    let Some(side) = &mut state.markdown_side else { return (area, None) };
    if !state.tabs.iter().any(|tab| tab.id == side.tab
        && matches!(&tab.content, TabContent::Editor(doc) if doc.language == LanguageId::Markdown))
    {
        close(state);
        return (area, None);
    }
    if !area.is_positive() || area.height() < 4. {
        return (area, None);
    }
    // A stacked pair needs the width of one editor. Prefer a preview on
    // the right so both editors keep their usable height.
    let columns = state.split_editor && !state.group_maximized && !state.split_layout.stacked;
    let (editor, preview) = layout(area, columns);
    if !had_focus {
        side.focused = false;
    }
    if pressed {
        side.focused = ui.rect_contains_pointer(preview);
        if side.focused {
            ui.memory_mut(|m| m.stop_text_input());
            state.editor_focused = false;
            state.terminal_focused = false;
            state.debug_console_focused = false;
            state.find_bar.request_focus = false;
        } else if had_focus && ui.rect_contains_pointer(editor) {
            state.editor_focused = state.active_doc().is_some();
        }
    }
    (editor, Some(preview))
}

/// Render *after* source input, including same-frame edits and Undo.
pub(crate) fn show(state: &mut VsrAppState, ui: &mut Ui, rect: Rect) {
    let Some(side) = &mut state.markdown_side else { return };
    let Some(tab) = state.tabs.iter().find(|t| t.id == side.tab) else { return };
    let TabContent::Editor(doc) = &tab.content else { return };
    let mut child =
        ui.new_child(egui::UiBuilder::new().id_salt(("markdown-side", tab.id)).max_rect(rect));
    child.shrink_clip_rect(rect);
    let border = if side.focused { state.palette.focus_border } else { state.palette.border };
    child.painter().rect_stroke(rect, 0, (1., border), egui::StrokeKind::Inside);
    let mut close_clicked = false;
    egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 4)).show(&mut child, |ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 20.),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                close_clicked = ui.small_button("×").on_hover_text("Close Preview").clicked();
                let title = format!("Preview: {}", crate::ui::review::text(&tab.title()));
                let label = ui.add(egui::Label::new(title).truncate());
                if let Some(path) = tab.file_path() {
                    label.on_hover_text(
                        crate::ui::review::text(&path.to_string_lossy()).into_owned(),
                    );
                }
            },
        );
        if ui.available_height() > 8. {
            egui::ScrollArea::vertical()
                .id_salt("body")
                .auto_shrink([false, false])
                .show(ui, |ui| side.body(ui, doc));
        }
    });
    if close_clicked {
        close(state);
    }
}

#[cfg(test)]
#[test]
fn markdown_side_cache_tracks_theme_revision_and_content_limits() {
    let ctx = Context::default();
    let mut doc = EditorDocument::new_untitled(DocumentId(1), "draft");
    let mut side = Side { tab: 1, focused: false, cache: None };
    let draw = |side: &mut Side, doc: &EditorDocument| {
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| side.body(ui, doc));
        });
    };
    doc.insert_text("# Heading");
    ctx.set_visuals(egui::Visuals::dark());
    draw(&mut side, &doc);
    let dark = side.cache.as_ref().unwrap().colors;
    ctx.set_visuals(egui::Visuals::light());
    draw(&mut side, &doc);
    assert_ne!(side.cache.as_ref().unwrap().colors, dark);
    doc.insert_text(&format!("\nA|B\n---|---\n{}", "1|2\n".repeat(512)));
    draw(&mut side, &doc);
    assert!(side.cache.as_ref().unwrap().blocks.is_err());
    assert!(doc.undo());
    draw(&mut side, &doc);
    assert!(side.cache.as_ref().unwrap().blocks.is_ok());
    doc.insert_text(&"x".repeat(128 * 1024));
    draw(&mut side, &doc);
    assert!(side.cache.as_ref().unwrap().blocks.is_err());
}
