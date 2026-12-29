//! Editor group area: tab bar, split pane, breadcrumbs, Welcome screen, Diff viewer, Settings.

use std::path::Path;
use std::sync::Arc;

use egui::{
    pos2, vec2, Align, Align2, Color32, FontId, Layout, Rect, RichText, ScrollArea, Sense, Stroke,
    Ui,
};
use vsr_git::DiffLineKind;

use crate::actions::execute_command;
use crate::git_roots::hunk::{self, Preview};
use crate::preview::side;
use crate::state::quick_open::{tab_root, FolderScope};
use crate::state::{EditorTab, TabContent, VsrAppState};
use crate::theme::ThemePalette;
use crate::ui::{code_editor, icons, settings_view};

#[cfg(test)]
mod split_tests;

/// Minimum width of an editor tab in logical pixels (fit/shrink floor).
pub const MIN_TAB_WIDTH: f32 = 80.0;
/// Maximum width of an editor tab in logical pixels.
pub const MAX_TAB_WIDTH: f32 = 240.0;
/// Assumed average glyph advance for a tab title at 12.5px.
const TAB_TITLE_CHAR_WIDTH: f32 = 7.4;
/// Horizontal chrome around a tab title (badge, padding, close button).
const TAB_TITLE_CHROME_WIDTH: f32 = 54.0;

/// Fit-to-content width of a single editor tab title, clamped to
/// [`MIN_TAB_WIDTH`]..=[`MAX_TAB_WIDTH`].
fn fit_tab_width(title: &str) -> f32 {
    (title.chars().count() as f32 * TAB_TITLE_CHAR_WIDTH + TAB_TITLE_CHROME_WIDTH)
        .clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH)
}

/// Pure fit/shrink layout for the editor tab strip.
///
/// `titles` are the tab titles in strip order and `available_width` is the
/// width available to the strip (excluding the split-editor button). Returns
/// one width per tab.
///
/// Each tab first fits its content clamped to [`MIN_TAB_WIDTH`]..=[`MAX_TAB_WIDTH`]
/// (short titles can be ~80px wide, long titles cap at 240px). When the total
/// fit width exceeds `available_width`, tabs shrink proportionally to their
/// shrinkable width but never below [`MIN_TAB_WIDTH`]; any remaining overflow
/// is handled by the horizontal scroll area.
pub fn editor_tab_widths<S: AsRef<str>>(titles: &[S], available_width: f32) -> Vec<f32> {
    let fit: Vec<f32> = titles.iter().map(|t| fit_tab_width(t.as_ref())).collect();
    shrink_tab_widths(fit, available_width)
}

fn shrink_tab_widths(fit: Vec<f32>, available_width: f32) -> Vec<f32> {
    if fit.is_empty() {
        return fit;
    }
    let total: f32 = fit.iter().sum();
    if total <= available_width {
        return fit;
    }
    let min_total = MIN_TAB_WIDTH * fit.len() as f32;
    let target = available_width.max(min_total);
    let excess = total - target;
    let shrinkable: f32 = fit.iter().map(|w| w - MIN_TAB_WIDTH).sum();
    if shrinkable <= 0.0 {
        return fit;
    }
    fit.into_iter()
        .map(|w| {
            let share = (w - MIN_TAB_WIDTH) / shrinkable * excess;
            (w - share).max(MIN_TAB_WIDTH)
        })
        .collect()
}

fn pane_rects(area: Rect) -> Option<[Rect; 2]> {
    if !area.is_positive() || area.width() < 320.0 {
        return None;
    }
    let middle = area.center().x.floor();
    let mut left = area;
    left.max.x = middle;
    let mut right = area;
    right.min.x = middle + 1.0;
    Some([left, right])
}

// Before a split, only the outer quarters start a new group. Once both
// groups are visible, their actual rectangles are the drop targets.
fn drop_target(area: Rect, pos: egui::Pos2, split: bool) -> Option<(bool, Rect)> {
    let [left, right] = pane_rects(area)?;
    let edge = area.width() * 0.25;
    if left.contains(pos) && (split || pos.x <= area.left() + edge) {
        Some((false, left))
    } else if right.contains(pos) && (split || pos.x >= area.right() - edge) {
        Some((true, right))
    } else {
        None
    }
}

fn tab_drag_allowed(state: &VsrAppState, ui: &Ui) -> bool {
    matches!(state.overlay, crate::state::Overlay::None)
        && !state.lsp_picker_open()
        && !ui.memory(|m| m.any_popup_open() || m.top_modal_layer().is_some())
        && ui.input(|i| {
            i.focused
                && (i.pointer.primary_down() || i.pointer.primary_released())
                && !i.key_pressed(egui::Key::Escape)
                && !i.events.iter().any(|e| {
                    matches!(e, egui::Event::PointerGone | egui::Event::WindowFocused(false))
                })
        })
}

fn tab_drop_preview(state: &mut VsrAppState, ui: &Ui, area: Rect) -> Option<Rect> {
    let id = state.dragged_tab_id?;
    let released = ui.input(|i| i.pointer.primary_released());
    // A release ends the gesture even outside the viewport or on the tab strip.
    if released {
        state.dragged_tab_id = None;
    }
    if !tab_drag_allowed(state, ui) || !ui.rect_contains_pointer(area) {
        return None;
    }
    let pos = ui.input(|i| i.pointer.interact_pos())?;
    let (right, rect) = drop_target(area, pos, state.split_editor)?;
    state.tab_drop_peer(id, right)?;
    if released {
        ui.memory_mut(|m| m.stop_text_input());
        state.place_tab(id, right);
        ui.ctx().request_repaint();
        return None;
    }
    Some(rect)
}

/// Renders the central editor area (tabs, breadcrumbs, active view or Welcome tab).
pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let can_drag = tab_drag_allowed(state, ui);
    if !can_drag
        || ui.input(|i| i.pointer.primary_pressed())
        || state.dragged_tab_id.is_some_and(|id| !state.tabs.iter().any(|tab| tab.id == id))
    {
        state.dragged_tab_id = None;
    }
    if !state.tabs.is_empty() {
        show_tab_bar(state, ui, can_drag);
    }
    let (area, markdown) = side::prepare(state, ui, ui.available_rect_before_wrap());
    let preview = tab_drop_preview(state, ui, area);
    if !area.is_positive() {
        return;
    }
    if state.tabs.is_empty() {
        show_empty(state, ui, area);
        return;
    }

    if let (Some([left_id, right_id]), Some([left, right])) = (state.split_tabs(), pane_rects(area))
    {
        // Resolve focus before either editor consumes input. Switch only on press,
        // so a selection dragged across the divider stays with its source.
        let other = if state.right_pane_active { left } else { right };
        if ui.input(|i| i.pointer.primary_pressed())
            && ui.rect_contains_pointer(other)
            && matches!(state.overlay, crate::state::Overlay::None)
            && !state.lsp_picker_open()
            && !ui.memory(|m| m.any_popup_open())
        {
            ui.memory_mut(|m| m.stop_text_input());
            state.focus_other_pane();
        }
        let right_focused = state.right_pane_active;
        for (rect, id, on_right) in [(left, left_id, false), (right, right_id, true)] {
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("editor_pane", on_right))
                    .max_rect(rect)
                    .layout(Layout::top_down(Align::LEFT)),
            );
            child.shrink_clip_rect(rect);
            show_active_content(state, &mut child, Some(id), right_focused == on_right);
        }
        let separator = Rect::from_min_max(left.right_top(), right.left_bottom());
        ui.painter().rect_filled(separator, 0, state.palette.border);
    } else if markdown.is_some() {
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt("source").max_rect(area));
        child.shrink_clip_rect(area);
        show_active_content(state, &mut child, state.active_tab, true);
    } else {
        show_active_content(state, ui, state.active_tab, true);
    }
    if let Some(rect) = markdown {
        side::show(state, ui, rect);
    }
    if let Some(rect) = preview {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0, state.palette.accent.gamma_multiply(0.24));
        painter.rect_stroke(
            rect,
            0,
            Stroke::new(1.0_f32, state.palette.focus_border),
            egui::StrokeKind::Inside,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    }
}

/// Reserve a fixed-height strip without inheriting egui's vertical widget spacing.
fn strip(ui: &mut Ui, height: f32) -> Rect {
    let spacing = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.spacing_mut().item_spacing.y = spacing;
    rect
}

#[derive(Clone, Copy)]
enum TabAction {
    Select(u64),
    Pin(u64, bool),
    Close(u64),
    CloseOthers(u64),
    Reorder(u64, u64),
    Command(&'static str),
}

fn tab_menu(ui: &mut Ui, state: &VsrAppState, tab: &EditorTab, action: &mut Option<TabAction>) {
    ui.set_min_width(180.0);
    let pinned = state.tab_pinned(tab.id);
    if ui.button(if pinned { "Unpin Editor" } else { "Pin Editor" }).clicked() {
        *action = Some(TabAction::Pin(tab.id, !pinned));
        ui.close_menu();
    }
    ui.separator();
    for (name, event) in [
        ("Close", TabAction::Close(tab.id)),
        ("Close Others", TabAction::CloseOthers(tab.id)),
        ("Close Saved", TabAction::Command("workbench.action.closeSavedEditors")),
        ("Close All", TabAction::Command("workbench.action.closeAllEditors")),
    ] {
        if ui.button(name).clicked() {
            *action = Some(event);
            ui.close_menu();
        }
    }
    if let Some(path) = tab.file_path() {
        ui.separator();
        if ui.button("Copy Path").clicked() {
            crate::actions::copy_to_clipboard(ui.ctx(), &path.to_string_lossy());
            ui.close_menu();
        }
        if let Some(rel) = tab_root(state, path).and_then(|root| path.strip_prefix(root).ok()) {
            if ui.button("Copy Relative Path").clicked() {
                crate::actions::copy_to_clipboard(ui.ctx(), &rel.to_string_lossy());
                ui.close_menu();
            }
        }
    }
}

fn show_tab_bar(state: &mut VsrAppState, ui: &mut Ui, can_drag: bool) {
    let p = &state.palette;
    let bar = strip(ui, 35.0);
    let mut action = None;
    let painter = ui.painter_at(bar);
    painter.rect_filled(bar, 0, p.tab_bar_bg);
    painter.rect_filled(
        Rect::from_min_size(bar.left_bottom() - vec2(0.0, 1.0), vec2(bar.width(), 1.0)),
        0,
        p.tab_border,
    );
    let mut strip = bar;
    let show_split = bar.width() >= 140.0;
    let show_markdown = bar.width() >= 190.0
        && state.active_doc().is_some_and(|doc| doc.language == vsr_core::LanguageId::Markdown);
    strip.max.x -= if show_split { 56.0 } else { 30.0 };
    if show_markdown {
        strip.max.x -= 25.0;
    }
    let titles: Vec<_> = state
        .tabs
        .iter()
        .map(|tab| painter.layout_no_wrap(tab.title(), FontId::proportional(13.0), p.foreground))
        .collect();
    let title_inset = |tab: &EditorTab, pinned: bool| {
        if p.file_icons.visible()
            || pinned
            || matches!(
                tab.content,
                TabContent::Welcome | TabContent::Settings | TabContent::Shortcuts
            )
        {
            31.0
        } else {
            11.0
        }
    };
    let widths = shrink_tab_widths(
        titles
            .iter()
            .zip(&state.tabs)
            .map(|(title, tab)| {
                (title.size().x.ceil() + 31.0 + title_inset(tab, state.tab_pinned(tab.id)))
                    .clamp(MIN_TAB_WIDTH, MAX_TAB_WIDTH)
            })
            .collect(),
        strip.width(),
    );
    let total: f32 = widths.iter().sum();
    let scroll_id = ui.id().with("editor_tabs_scroll");
    // Pinning can move the selected tab without changing the selection.
    let active_position = state
        .active_tab
        .and_then(|id| state.tabs.iter().position(|tab| tab.id == id).map(|idx| (id, idx)));
    let (mut offset, last_active, last_width, had_icons) = ui.data(|d| {
        d.get_temp::<(f32, Option<(u64, usize)>, f32, bool)>(scroll_id).unwrap_or_default()
    });
    let (pointer, released) =
        ui.input(|i| (i.pointer.interact_pos(), i.pointer.primary_released()));
    if strip.width() > 0.0 && total > strip.width() {
        if active_position != last_active
            || last_width != strip.width()
            || had_icons != p.file_icons.visible()
        {
            if let Some((_, idx)) = active_position {
                let left: f32 = widths[..idx].iter().sum();
                offset = offset.max(left + widths[idx] - strip.width()).min(left);
            }
        }
        if ui.rect_contains_pointer(strip) {
            let scroll = ui.input(|i| i.smooth_scroll_delta);
            offset -= scroll.x + scroll.y;
        }
    }
    offset = offset.clamp(0.0, (total - strip.width()).max(0.0));
    ui.data_mut(|d| {
        d.insert_temp(scroll_id, (offset, active_position, strip.width(), p.file_icons.visible()))
    });

    let mut x = strip.left() - offset.round();
    let painter = painter.with_clip_rect(strip);
    for ((tab, title), width) in state.tabs.iter().zip(titles).zip(widths) {
        let rect = Rect::from_min_max(
            pos2(x.round(), strip.top()),
            pos2((x + width).round(), strip.bottom()),
        );
        x += width;
        let visible = rect.intersect(strip);
        if !visible.is_positive() {
            continue;
        }
        let y = rect.center().y;
        let id = ui.id().with(("editor_tab", tab.id));
        let resp = ui.interact(visible, id, Sense::click_and_drag());
        let close = Rect::from_center_size(pos2(rect.right() - 15.0, y), vec2(20.0, 20.0));
        let close_resp = ui.interact(close.intersect(strip), id.with("close"), Sense::click());
        let active = state.active_tab == Some(tab.id);
        let pinned = state.tab_pinned(tab.id);
        let hovered = resp.hovered() || close_resp.hovered();
        let bg = if active {
            p.tab_active_bg
        } else if hovered {
            p.list_hover_bg
        } else {
            p.tab_inactive_bg
        };
        let fg = if active { p.tab_active_fg } else { p.tab_inactive_fg };
        let mut fill = rect;
        fill.max.x -= 1.0;
        if !active {
            fill.max.y -= 1.0;
        }
        painter.rect_filled(fill, 0, bg);
        painter.rect_filled(
            Rect::from_min_size(fill.right_top(), vec2(1.0, rect.height())),
            0,
            p.tab_border,
        );
        if active {
            painter.rect_filled(
                Rect::from_min_size(fill.left_top(), vec2(fill.width(), 1.0)),
                0,
                p.tab_active_border_top,
            );
        }
        let icon = pos2(rect.left() + 18.0, y);
        match tab.content {
            _ if pinned => icons::codicon(&painter, icon, '\u{eba0}', 16.0, fg),
            TabContent::Welcome => icons::codicon(&painter, icon, '\u{ec29}', 16.0, p.info_fg),
            TabContent::Shortcuts => icons::codicon(&painter, icon, '\u{ea65}', 16.0, fg),
            TabContent::Settings => icons::codicon(&painter, icon, '\u{eb51}', 16.0, fg),
            _ => p.file_icons.paint(
                &painter,
                icon,
                tab.file_path().unwrap_or_else(|| Path::new("")),
                16.0,
                fg,
            ),
        }
        let text_rect = Rect::from_min_max(
            rect.left_top() + vec2(title_inset(tab, pinned), 0.0),
            pos2(close.left() - 3.0, rect.bottom()),
        );
        let origin = pos2(text_rect.left(), y - title.size().y * 0.5);
        painter.with_clip_rect(text_rect).galley_with_override_text_color(origin, title, fg);
        if close_resp.hovered() {
            painter.rect_filled(close, 4, p.input_border);
        }
        if tab.is_dirty() && !close_resp.hovered() {
            painter.circle_filled(close.center(), 4.0, p.tab_modified_dot);
        } else if active || hovered {
            icons::codicon(&painter, close.center(), '\u{ea76}', 16.0, p.foreground);
        }
        if close_resp.clicked()
            || (!pinned && (close_resp.middle_clicked() || resp.middle_clicked()))
        {
            action = Some(TabAction::Close(tab.id));
        } else if resp.clicked() {
            action = Some(TabAction::Select(tab.id));
        }
        close_resp.on_hover_text("Close (Ctrl+W)");
        resp.context_menu(|ui| tab_menu(ui, state, tab, &mut action));
        if can_drag && resp.drag_started_by(egui::PointerButton::Primary) {
            state.dragged_tab_id = Some(tab.id);
        }
        if let Some(dragged) = state.dragged_tab_id {
            if dragged != tab.id
                && state.tab_pinned(dragged) == pinned
                && pointer.is_some_and(|pos| visible.contains(pos))
            {
                let edge =
                    if state.tabs.iter().take_while(|t| t.id != tab.id).any(|t| t.id == dragged) {
                        rect.right_top() - vec2(2.0, 0.0)
                    } else {
                        rect.left_top()
                    };
                painter.rect_filled(
                    Rect::from_min_size(edge, vec2(2.0, rect.height())),
                    0,
                    p.accent,
                );
                if released {
                    action = Some(TabAction::Reorder(dragged, tab.id));
                }
            }
        } else if pinned || tab.file_path().is_some() {
            resp.on_hover_ui(|ui| {
                if pinned {
                    ui.strong("Pinned Editor");
                }
                if let Some(path) = tab.file_path() {
                    ui.label(path.to_string_lossy());
                } else {
                    ui.label(tab.title());
                }
            });
        }
    }
    let tool = |x: f32, glyph: char| {
        let r = Rect::from_center_size(pos2(bar.right() - x, bar.center().y), vec2(22.0, 22.0));
        let resp = ui.interact(r.intersect(bar), ui.id().with(glyph), Sense::click());
        let painter = ui.painter_at(bar);
        if resp.hovered() {
            painter.rect_filled(r, 4, p.list_hover_bg);
        }
        icons::codicon(&painter, r.center(), glyph, 16.0, p.foreground);
        resp
    };
    if show_markdown
        && tool(67.0, '\u{eb28}').on_hover_text("Open Preview to the Side (Ctrl+K V)").clicked()
    {
        action = Some(TabAction::Command("markdown.showPreviewToSide"));
    }
    if show_split {
        let tip = if state.split_editor { "Join Editors" } else { "Split Editor Right (Ctrl+\\)" };
        if tool(42.0, '\u{eb56}').on_hover_text(tip).clicked() {
            action = Some(TabAction::Command("workbench.action.splitEditor"));
        }
    }
    let more = tool(17.0, '\u{ea7c}').on_hover_text("More Actions...");
    let popup = more.id.with("menu");
    if more.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    egui::popup_below_widget(ui, popup, &more, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        if total > strip.width() {
            ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                for tab in &state.tabs {
                    let title = if state.tab_pinned(tab.id) {
                        format!("{}  (Pinned)", tab.title())
                    } else {
                        tab.title()
                    };
                    if ui.selectable_label(Some(tab.id) == state.active_tab, title).clicked() {
                        action = Some(TabAction::Select(tab.id));
                    }
                }
            });
            ui.separator();
        }
        if let Some(tab) = state.active_tab_ref() {
            tab_menu(ui, state, tab, &mut action);
        }
    });

    match action {
        Some(TabAction::Select(id)) => {
            ui.memory_mut(|m| m.stop_text_input());
            state.select_tab(id);
        }
        Some(TabAction::Pin(id, pinned)) => state.set_tab_pinned(id, pinned),
        Some(TabAction::Close(id)) => state.request_close_tab(id),
        Some(TabAction::CloseOthers(id)) => state.close_other_tabs(id),
        Some(TabAction::Reorder(from, to)) => state.reorder_tab(from, to),
        Some(TabAction::Command(command)) => execute_command(state, ui.ctx(), command),
        None => {}
    }
}

/// Lay out the path from the leaf backwards so narrow panes keep the file visible.
fn breadcrumbs(state: &mut VsrAppState, ui: &mut Ui, index: usize) {
    let Some(path) = state.tabs[index].file_path() else { return };
    let extra = &state.settings.extra;
    let mode = extra.get("breadcrumbs.filePath").and_then(serde_json::Value::as_str);
    if extra.get("breadcrumbs.enabled").and_then(serde_json::Value::as_bool) == Some(false)
        || mode == Some("off")
    {
        return;
    }
    let icons = state.palette.file_icons.visible()
        && extra.get("breadcrumbs.icons").and_then(serde_json::Value::as_bool) != Some(false);
    let p = &state.palette;
    let bar = strip(ui, 22.0);
    let painter = ui.painter_at(bar);
    let workspace = tab_root(state, path);
    let mut parts = Vec::new();
    let mut width = 0.0;
    for part in path.ancestors() {
        let is_root = Some(part) == workspace;
        let name = if is_root {
            if state.folders.len() < 2 {
                break;
            }
            let Some((_, name)) = state.folders.iter().find(|(root, _)| root == part) else {
                break;
            };
            name.clone()
        } else {
            let Some(name) = part.file_name() else { break };
            name.to_string_lossy().into_owned()
        };
        let label = painter.layout_no_wrap(name, FontId::proportional(13.0), p.breadcrumb_fg);
        let w = label.size().x.ceil()
            + if part != path {
                16.0
            } else if icons {
                22.0
            } else {
                2.0
            };
        if !parts.is_empty() && width + w > bar.width() - 20.0 {
            break;
        }
        parts.push((part, label, w));
        width += w;
        if is_root || mode == Some("last") {
            break;
        }
    }
    let mut x = bar.left() + 14.0;
    let y = bar.center().y;
    let mut folder = None;
    for (part, label, w) in parts.into_iter().rev() {
        let hit = Rect::from_min_size(pos2(x, bar.top()), vec2(w, bar.height())).intersect(bar);
        let resp = ui.interact(hit, ui.id().with(("breadcrumb", part)), Sense::click());
        let fg = if resp.hovered() { p.foreground } else { p.breadcrumb_fg };
        let leaf = part == path;
        let text_x = if leaf && icons {
            p.file_icons.paint(&painter, pos2(x + 8.0, y), path, 16.0, fg);
            x + 20.0
        } else if leaf {
            x
        } else {
            icons::codicon(&painter, pos2(x + w - 8.0, y), '\u{eab6}', 16.0, fg);
            x
        };
        painter.galley_with_override_text_color(pos2(text_x, y - label.size().y * 0.5), label, fg);
        if resp.clicked() {
            folder = if leaf { path.parent() } else { Some(part) };
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_ui(|ui| {
            ui.label(part.to_string_lossy());
            if workspace.is_some() {
                ui.weak("Search in this folder");
            }
        });
        x += w;
    }

    if let Some(dir) = folder {
        if let Some(scope) = FolderScope::for_file(state, path, dir) {
            // Folder names are not Quick Input provider prefixes or fuzzy
            // patterns. Keep the actual directory, even with duplicate labels.
            crate::actions::open_overlay(state, crate::state::Overlay::QuickOpenFolder(scope));
        } else if let Some(file) = rfd::FileDialog::new().set_directory(dir).pick_file() {
            state.open_file(&file);
        }
    }
}

fn show_active_content(
    state: &mut VsrAppState,
    ui: &mut Ui,
    tab_id_opt: Option<u64>,
    is_primary: bool,
) {
    let Some(tab_id) = tab_id_opt else { return };

    let Some(tab_idx) = state.tabs.iter().position(|t| t.id == tab_id) else {
        return;
    };

    breadcrumbs(state, ui, tab_idx);
    if ui.available_height() <= 0.0 {
        return;
    }
    let p = state.palette.clone();

    // External modification conflict banner
    if let Some(path) = state.tabs[tab_idx].file_path().map(std::path::Path::to_path_buf) {
        if let Some(conflict) = state.conflict_state(&path).cloned() {
            let is_dirty = state.tabs[tab_idx].is_dirty();
            let (msg, color) = match &conflict {
                crate::state::ConflictState::Modified(_) => {
                    if is_dirty {
                        (
                            "File was modified externally. Your buffer has unsaved changes. \
                             Use 'Overwrite anyway' to save over the external changes, \
                             or 'Dismiss' to keep your changes and re-check on next save."
                                .to_owned(),
                            p.git_modified,
                        )
                    } else {
                        (
                            "File was modified externally. Reload to discard your changes, \
                             or save to overwrite."
                                .to_owned(),
                            p.git_modified,
                        )
                    }
                }
                crate::state::ConflictState::Deleted => (
                    "File was deleted externally. Reload is unavailable; saving will fail."
                        .to_owned(),
                    p.error_fg,
                ),
                crate::state::ConflictState::Error(e) => {
                    (format!("Conflict check failed: {e}"), p.error_fg)
                }
            };
            egui::Frame::new()
                .fill(if p.is_dark {
                    egui::Color32::from_rgba_unmultiplied(0x9E, 0x6A, 0x03, 40)
                } else {
                    egui::Color32::from_rgba_unmultiplied(0xFF, 0xF0, 0xC0, 255)
                })
                .inner_margin(egui::Margin::symmetric(10, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(msg).size(11.5).color(color));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Dismiss").clicked() {
                                state.clear_conflict(&path);
                            }
                            if is_dirty {
                                // For dirty buffers, offer an explicit overwrite action
                                // that refreshes the snapshot and permits save.
                                if matches!(
                                    conflict,
                                    crate::state::ConflictState::Modified(_)
                                ) && ui
                                    .small_button("Overwrite anyway")
                                    .on_hover_text(
                                        "Refresh snapshot and allow saving over external changes"
                                    )
                                    .clicked()
                                {
                                    state.overwrite_conflict_anyway(&path);
                                }
                            } else {
                                // Reload is only available for clean buffers
                                if ui
                                    .small_button("Reload")
                                    .on_hover_text("Reload from disk")
                                    .clicked()
                                {
                                    state.reload_clean_buffer(&path);
                                }
                            }
                        });
                    });
                });
        }
    }

    enum KindTag {
        Editor,
        Diff(Arc<Preview>),
        Settings,
    }
    let tag = match &state.tabs[tab_idx].content {
        TabContent::Editor(_) => KindTag::Editor,
        TabContent::Diff { diff, .. } => KindTag::Diff(diff.clone()),
        TabContent::Settings => KindTag::Settings,
        TabContent::Shortcuts => return crate::keybindings::show(state, ui, tab_id, is_primary),
        TabContent::Welcome => return show_welcome(state, ui),
    };

    match tag {
        KindTag::Editor => {
            code_editor::show(state, ui, tab_idx, is_primary);
        }
        KindTag::Diff(diff) => {
            show_diff_view(state, ui, tab_id, &diff);
        }
        KindTag::Settings => {
            settings_view::show(state, ui);
        }
    }
}

fn show_diff_view(state: &mut VsrAppState, ui: &mut Ui, tab: u64, diff: &Arc<Preview>) {
    let p = &state.palette;
    let rel_path = &diff.path;
    let staged = diff.staged;
    let selected = state.active_tab == Some(tab)
        && state.git.current.root.as_ref().is_some_and(|root| {
            state
                .tabs
                .iter()
                .any(|t| t.id == tab && t.file_path() == Some(root.join(rel_path).as_path()))
        });
    let busy = state.git.current.mutation.try_lock().is_err();
    // Refresh replaces the preview and can put another hunk under the pointer.
    // egui counts clicks across widgets, so remember only the preceding click
    // in the active diff, independently of the preview's widget IDs.
    let slot = egui::Id::new("diff_hunk_click");
    let previous = if selected && !busy && ui.input(|i| i.pointer.primary_clicked()) {
        ui.data_mut(|d| d.remove_temp::<(u64, bool, egui::Pos2)>(slot))
    } else {
        None
    };
    let mut clicked = None;
    let mut side_by_side = state.diff_side_by_side;
    let added_bg =
        Color32::from_rgba_unmultiplied(0x2E, 0xA0, 0x43, if p.is_dark { 55 } else { 40 });
    let deleted_bg =
        Color32::from_rgba_unmultiplied(0xF8, 0x51, 0x49, if p.is_dark { 55 } else { 40 });

    egui::Frame::new().fill(p.editor_bg).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        let mode = if staged { "Staged Index Diff" } else { "Working Tree Diff" };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{rel_path}  —  {mode}"))
                    .size(13.0)
                    .strong()
                    .color(p.foreground),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if side_by_side { "Switch to Inline" } else { "Side-by-Side" };
                if ui.small_button(label).clicked() {
                    side_by_side = !side_by_side;
                }
                if ui.add_enabled(selected && !busy, egui::Button::new("Refresh").small()).clicked()
                {
                    crate::actions::request_diff(
                        state,
                        rel_path.clone(),
                        staged,
                        Some(Arc::downgrade(diff)),
                    );
                }
            });
        });
        if !selected {
            ui.weak(
                "Select this repository in Source Control and focus the diff to stage changes.",
            );
        } else if let Some(reason) = diff.problem() {
            ui.weak(reason);
        } else if busy {
            ui.weak("Git operation in progress…");
        }
        ui.add_space(6.0);
        ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
            if diff.hunks.is_empty() {
                ui.label(
                    RichText::new("No text diff hunks (binary file or clean diff).")
                        .size(12.0)
                        .color(p.muted_fg),
                );
                return;
            }
            for (n, hunk) in diff.hunks.iter().enumerate() {
                ui.push_id((tab, Arc::as_ptr(diff), n), |ui| {
                    ui.horizontal(|ui| {
                        if diff.problem().is_none() {
                            let label = if staged { "Unstage Hunk" } else { "Stage Hunk" };
                            let response =
                                ui.add_enabled(selected && !busy, egui::Button::new(label).small());
                            if response.clicked() {
                                if response.clicked_by(egui::PointerButton::Primary) {
                                    let target = (tab, staged, response.rect.center());
                                    ui.data_mut(|d| d.insert_temp(slot, target));
                                }
                                let repeat = (response.double_clicked()
                                    || response.triple_clicked())
                                    && previous.is_some_and(|(id, direction, pos)| {
                                        id == tab
                                            && direction == staged
                                            && response.rect.contains(pos)
                                    });
                                if !repeat {
                                    clicked = Some(n);
                                }
                            }
                        }
                        ui.label(
                            RichText::new(&hunk.header).monospace().size(12.0).color(p.accent),
                        );
                    });
                });
                if side_by_side {
                    // Pair deletions and additions side-by-side inside each hunk
                    let mut dels: Vec<&vsr_git::DiffLine> = Vec::new();
                    let mut adds: Vec<&vsr_git::DiffLine> = Vec::new();
                    let flush_pairs =
                        |ui: &mut Ui,
                         dels: &mut Vec<&vsr_git::DiffLine>,
                         adds: &mut Vec<&vsr_git::DiffLine>| {
                            let pairs = dels.len().max(adds.len());
                            for i in 0..pairs {
                                let left = dels.get(i).copied();
                                let right = adds.get(i).copied();
                                ui.columns(2, |cols| {
                                    if let Some(l) = left {
                                        let ln = l.old_line.map_or_else(
                                            || "    ".to_owned(),
                                            |n| format!("{n:>4}"),
                                        );
                                        egui::Frame::new().fill(deleted_bg).show(
                                            &mut cols[0],
                                            |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.label(
                                                    RichText::new(format!("{ln} - {}", l.content))
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(p.git_deleted),
                                                );
                                            },
                                        );
                                    } else {
                                        cols[0].label("");
                                    }
                                    if let Some(r) = right {
                                        let ln = r.new_line.map_or_else(
                                            || "    ".to_owned(),
                                            |n| format!("{n:>4}"),
                                        );
                                        egui::Frame::new().fill(added_bg).show(
                                            &mut cols[1],
                                            |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.label(
                                                    RichText::new(format!("{ln} + {}", r.content))
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(p.git_added),
                                                );
                                            },
                                        );
                                    } else {
                                        cols[1].label("");
                                    }
                                });
                            }
                            dels.clear();
                            adds.clear();
                        };

                    for line in &hunk.lines {
                        match line.kind {
                            DiffLineKind::Deleted => dels.push(line),
                            DiffLineKind::Added => adds.push(line),
                            DiffLineKind::Context => {
                                flush_pairs(ui, &mut dels, &mut adds);
                                let old_s = line
                                    .old_line
                                    .map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
                                let new_s = line
                                    .new_line
                                    .map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
                                ui.columns(2, |cols| {
                                    cols[0].label(
                                        RichText::new(format!("{old_s}   {}", line.content))
                                            .monospace()
                                            .size(12.0)
                                            .color(p.editor_fg),
                                    );
                                    cols[1].label(
                                        RichText::new(format!("{new_s}   {}", line.content))
                                            .monospace()
                                            .size(12.0)
                                            .color(p.editor_fg),
                                    );
                                });
                            }
                        }
                    }
                    flush_pairs(ui, &mut dels, &mut adds);
                } else {
                    for line in &hunk.lines {
                        let (prefix, bg, fg) = match line.kind {
                            DiffLineKind::Added => ("+", added_bg, p.git_added),
                            DiffLineKind::Deleted => ("-", deleted_bg, p.git_deleted),
                            DiffLineKind::Context => (" ", Color32::TRANSPARENT, p.editor_fg),
                        };
                        let old_s =
                            line.old_line.map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
                        let new_s =
                            line.new_line.map_or_else(|| "    ".to_owned(), |n| format!("{n:>4}"));
                        egui::Frame::new().fill(bg).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(format!("{old_s} {new_s} {prefix} {}", line.content))
                                    .monospace()
                                    .size(12.5)
                                    .color(fg),
                            );
                        });
                    }
                }
                ui.add_space(8.0);
            }
        });
    });
    state.diff_side_by_side = side_by_side;
    if let Some(n) = clicked {
        hunk::start(state, ui.ctx(), tab, diff.clone(), n);
    }
}

fn link_color(p: &ThemePalette) -> Color32 {
    if p.is_dark {
        Color32::from_rgb(0x4d, 0xaa, 0xfc)
    } else {
        p.accent
    }
}

fn welcome_link(
    ui: &mut Ui,
    p: &ThemePalette,
    row: Rect,
    glyph: Option<char>,
    text: &str,
) -> egui::Response {
    let painter = ui.painter_at(row);
    let color = link_color(p);
    let mut origin = row.left_center();
    if let Some(icon) = glyph {
        icons::codicon(&painter, origin + vec2(10.0, 0.0), icon, 20.0, color);
        origin.x += 26.0;
    }
    let label = painter.text(origin, Align2::LEFT_CENTER, text, FontId::proportional(14.0), color);
    let mut hit = row;
    hit.max.x = hit.max.x.min(label.right() + 2.0);
    let resp = ui
        .interact(hit, ui.next_auto_id(), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    ui.skip_ahead_auto_ids(1);
    if resp.hovered() || resp.has_focus() {
        painter
            .line_segment([label.left_bottom(), label.right_bottom()], Stroke::new(1.0_f32, color));
    }
    resp
}

fn welcome_actions(ui: &mut Ui, state: &mut VsrAppState) {
    let p = &state.palette;
    let mut command = None;
    let mut folder = None;
    ui.label(RichText::new("Start").size(18.0).color(p.foreground));
    ui.add_space(8.0);
    for (icon, label, cmd) in [
        ('\u{ea7f}', "New File...", "workbench.action.files.newUntitledFile"),
        ('\u{ea94}', "Open File...", "workbench.action.files.openFile"),
        ('\u{eaf7}', "Open Folder...", "workbench.action.files.openFolder"),
        ('\u{eb85}', "Show All Commands", "workbench.action.showCommands"),
    ] {
        let row = strip(ui, 26.0);
        if welcome_link(ui, p, row, Some(icon), label).clicked() {
            command = Some(cmd);
        }
    }

    ui.add_space(28.0);
    ui.label(RichText::new("Recent").size(18.0).color(p.foreground));
    ui.add_space(8.0);
    let recent = state.recent_workspaces.entries();
    if recent.is_empty() {
        let row = strip(ui, 24.0);
        let text = ui.painter_at(row).text(
            row.left_center(),
            Align2::LEFT_CENTER,
            "No recent folders.",
            FontId::proportional(14.0),
            p.foreground,
        );
        let mut link = row;
        link.min.x = text.right() + 5.0;
        if link.width() < 112.0 {
            link = strip(ui, 24.0);
        }
        if welcome_link(ui, p, link, None, "Open a folder...").clicked() {
            command = Some("workbench.action.files.openFolder");
        }
    } else {
        let home = dirs::home_dir();
        for entry in recent.iter().take(5) {
            let row = strip(ui, 24.0);
            let name = welcome_link(ui, p, row, None, &entry.name);
            if let Some(parent) = entry.path.parent() {
                let display = home
                    .as_deref()
                    .and_then(|h| parent.strip_prefix(h).ok())
                    .map(|rel| Path::new("~").join(rel))
                    .unwrap_or_else(|| parent.to_owned());
                ui.painter_at(row).text(
                    pos2(name.rect.right() + 6.0, row.center().y),
                    Align2::LEFT_CENTER,
                    display.to_string_lossy(),
                    FontId::proportional(13.0),
                    p.muted_fg,
                );
            }
            if name
                .on_hover_ui(|ui| {
                    ui.label(entry.path.to_string_lossy());
                })
                .clicked()
            {
                folder = Some(entry.path.clone());
            }
        }
        if recent.len() > 5 {
            let row = strip(ui, 24.0);
            let more = welcome_link(ui, p, row, None, "More...");
            let id = more.id.with("recent");
            if more.clicked() {
                ui.memory_mut(|m| m.toggle_popup(id));
            }
            egui::popup_below_widget(ui, id, &more, egui::PopupCloseBehavior::CloseOnClick, |ui| {
                ui.set_min_width(240.0);
                ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                    for entry in recent {
                        if ui.button(entry.path.to_string_lossy()).clicked() {
                            folder = Some(entry.path.clone());
                        }
                    }
                });
            });
        }
    }
    if let Some(cmd) = command {
        execute_command(state, ui.ctx(), cmd);
    }
    if let Some(path) = folder {
        crate::multi::guard::open(state, ui.ctx(), path);
    }
}

fn walkthroughs(ui: &mut Ui, state: &mut VsrAppState) {
    let p = &state.palette;
    let mut command = None;
    ui.label(RichText::new("Walkthroughs").size(18.0).color(p.foreground));
    ui.add_space(10.0);
    let id = ui.id().with("walkthrough");
    let mut open = ui.data(|d| d.get_temp::<usize>(id));
    for (idx, (icon, title, description, steps)) in [
        (
            '\u{ea61}',
            "Get Started with VSRustium",
            "Customize your editor and start coding.",
            [
                ("Choose a Color Theme", "workbench.action.selectTheme"),
                ("Create a New File", "workbench.action.files.newUntitledFile"),
            ],
        ),
        (
            '\u{eaa4}',
            "Learn the Fundamentals",
            "Open a project, then search across its files.",
            [
                ("Open a Folder", "workbench.action.files.openFolder"),
                ("Search Across Files", "workbench.view.search"),
            ],
        ),
        (
            '\u{eb44}',
            "Boost Your Productivity",
            "Run commands without leaving the editor.",
            [
                ("Open the Command Palette", "workbench.action.showCommands"),
                ("Create a Terminal", "workbench.action.terminal.new"),
            ],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let expanded = open == Some(idx);
        let show_description = expanded || idx == 0;
        let width = ui.available_width();
        let description = ui.painter().layout(
            description.to_owned(),
            FontId::proportional(13.0),
            p.foreground,
            (width - 30.0).max(1.0),
        );
        let header_height = if show_description { 48.0 + description.size().y } else { 42.0 };
        let rect = strip(ui, header_height + if expanded { 62.0 } else { 0.0 });
        let mut header = rect;
        header.max.y = rect.top() + header_height;
        let resp = ui
            .interact(header, id.with(idx), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let painter = ui.painter_at(rect);
        let highlighted = resp.hovered() || resp.has_focus();
        let bg = if highlighted {
            p.input_border
        } else if p.is_dark {
            Color32::from_gray(43)
        } else {
            p.side_bar_bg
        };
        painter.rect_filled(rect, 5, bg);
        let origin = rect.left_top();
        icons::codicon(&painter, origin + vec2(25.0, 21.0), icon, 20.0, link_color(p));
        painter.text(
            origin + vec2(44.0, 21.0),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(14.0),
            p.foreground,
        );
        if show_description {
            painter.galley(origin + vec2(15.0, 37.0), description, p.foreground);
        }
        if expanded {
            for (step, (label, cmd)) in steps.into_iter().enumerate() {
                let row = Rect::from_min_size(
                    header.left_bottom() + vec2(15.0, step as f32 * 25.0),
                    vec2((width - 30.0).max(0.0), 25.0),
                );
                if welcome_link(ui, p, row, None, label).clicked() {
                    command = Some(cmd);
                }
            }
        }
        if resp.clicked() {
            open = (!expanded).then_some(idx);
            ui.data_mut(|d| {
                if let Some(idx) = open {
                    d.insert_temp(id, idx);
                } else {
                    d.remove::<usize>(id);
                }
            });
        }
        ui.add_space(8.0);
    }
    if let Some(cmd) = command {
        execute_command(state, ui.ctx(), cmd);
    }
}

fn startup_checkbox(ui: &mut Ui, state: &mut VsrAppState) {
    const KEY: &str = "workbench.startupEditor";
    let p = &state.palette;
    let checked = !matches!(
        state.settings.extra.get(KEY).and_then(|v| v.as_str()),
        Some("none" | "newUntitledFile")
    );
    let row = strip(ui, 32.0);
    let label = ui.painter().layout_no_wrap(
        "Show welcome page on startup".into(),
        FontId::proportional(13.0),
        p.foreground,
    );
    let mut bounds = Rect::from_center_size(row.center(), vec2(label.size().x + 23.0, 20.0));
    if bounds.left() < row.left() {
        bounds = bounds.translate(vec2(row.left() - bounds.left(), 0.0));
    }
    let resp = ui.interact(bounds.intersect(row), ui.id().with("welcome_startup"), Sense::click());
    let check = Rect::from_center_size(bounds.left_center() + vec2(8.0, 0.0), vec2(16.0, 16.0));
    let painter = ui.painter_at(row);
    painter.rect_filled(check, 3, p.input_bg);
    let border = if resp.hovered() || resp.has_focus() { p.focus_border } else { p.input_border };
    painter.rect_stroke(check, 3, Stroke::new(1.0_f32, border), egui::StrokeKind::Inside);
    if checked {
        icons::codicon(&painter, check.center(), '\u{eab2}', 16.0, p.foreground);
    }
    painter.galley(bounds.left_center() + vec2(23.0, -label.size().y * 0.5), label, p.foreground);
    if resp.clicked() {
        let value = serde_json::Value::from(if checked { "none" } else { "welcomePage" });
        // Write the user setting only, never the active workspace's merged values.
        let path = state.paths.settings_path();
        let saved = vsr_config::Settings::load_from_file(&path).and_then(|mut settings| {
            settings.extra.insert(KEY.into(), value.clone());
            settings.save_to_file(&path)
        });
        match saved {
            Ok(()) => {
                state.settings.extra.insert(KEY.into(), value);
            }
            Err(err) => state.toast(
                vsr_core::NotificationLevel::Error,
                format!("Could not save startup setting: {err}"),
            ),
        }
    }
}

fn show_welcome(state: &mut VsrAppState, ui: &mut Ui) {
    let area = ui.available_rect_before_wrap();
    let mut content = area;
    if area.height() > 120.0 {
        content.max.y -= 46.0;
        let footer = Rect::from_min_max(content.left_bottom(), area.right_bottom());
        let mut bottom = ui.new_child(egui::UiBuilder::new().max_rect(footer));
        startup_checkbox(&mut bottom, state);
    }
    let mut pane = ui.new_child(egui::UiBuilder::new().max_rect(content));
    pane.shrink_clip_rect(content);
    ScrollArea::vertical().id_salt("welcome").auto_shrink([false, false]).show(&mut pane, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let pad = (ui.available_width() * 0.07).clamp(6.0, 56.0);
        let width = (ui.available_width() - 2.0 * pad).clamp(1.0, 800.0);
        let columns = width >= 600.0;
        let left = ((ui.available_width() - width) / 2.0).max(0.0);
        ui.add_space(((content.height() - 470.0) * 0.38).clamp(22.0, 144.0));
        let rect = Rect::from_min_size(
            ui.next_widget_position() + vec2(left, 0.0),
            vec2(width, content.height()),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.shrink_clip_rect(Rect::from_x_y_ranges(rect.x_range(), ui.clip_rect().y_range()));
            let p = &state.palette;
            let scale = (width / 320.0).clamp(0.65, 1.0);
            ui.label(RichText::new("VSRustium").size(40.0 * scale).color(p.foreground));
            ui.label(RichText::new("Editing evolved").size(26.0 * scale).color(p.muted_fg));
            ui.add_space(31.0);
            if columns {
                ui.spacing_mut().item_spacing.x = 40.0;
                ui.columns(2, |cols| {
                    welcome_actions(&mut cols[0], state);
                    walkthroughs(&mut cols[1], state);
                });
            } else {
                welcome_actions(ui, state);
                ui.add_space(26.0);
                walkthroughs(ui, state);
            }
            ui.add_space(24.0);
        });
    });
}

fn show_empty(state: &mut VsrAppState, ui: &mut Ui, area: Rect) {
    let p = &state.palette;
    let rows = [
        ("Show All Commands", &["Ctrl", "Shift", "P"][..], "workbench.action.showCommands"),
        ("Go to File", &["Ctrl", "P"], "workbench.action.quickOpen"),
        ("Find in Files", &["Ctrl", "Shift", "F"], "workbench.view.search"),
        ("Toggle Terminal", &["Ctrl", "`"], "workbench.action.terminal.toggleTerminal"),
        ("Open Settings", &["Ctrl", ","], "workbench.action.openSettings"),
    ];
    let painter = ui.painter_at(area);
    let logo = (area.height() - 225.0).clamp(0.0, 256.0).min(area.width() * 0.75);
    let height = logo + if logo > 0.0 { 32.0 } else { 0.0 } + rows.len() as f32 * 29.0;
    let top = (area.center().y - height * 0.5).max(area.top());
    if logo > 0.0 {
        let color =
            if p.is_dark { Color32::from_black_alpha(65) } else { Color32::from_black_alpha(16) };
        icons::codicon(&painter, pos2(area.center().x, top + logo * 0.5), '\u{ec29}', logo, color);
    }
    let mut command = None;
    for (index, (action, keys, cmd)) in rows.into_iter().enumerate() {
        let y = top + height - (rows.len() - index) as f32 * 29.0 + 14.0;
        if y + 10.0 > area.bottom() {
            break;
        }
        let center = pos2(area.center().x, y);
        let hit = Rect::from_center_size(center, vec2(290.0, 26.0)).intersect(area);
        let resp = ui
            .interact(hit, ui.id().with(("empty", index)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let color = if resp.hovered() { p.foreground } else { p.muted_fg };
        if area.width() < 280.0 {
            painter.text(center, Align2::CENTER_CENTER, action, FontId::proportional(13.0), color);
        } else {
            painter.text(
                center - vec2(7.0, 0.0),
                Align2::RIGHT_CENTER,
                action,
                FontId::proportional(13.0),
                color,
            );
            let mut x = center.x + 7.0;
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    painter.text(
                        pos2(x + 5.0, y),
                        Align2::CENTER_CENTER,
                        "+",
                        FontId::proportional(12.0),
                        color,
                    );
                    x += 10.0;
                }
                let key =
                    painter.layout_no_wrap(key.to_string(), FontId::proportional(11.0), color);
                let width = key.size().x.ceil() + 9.0;
                let rect = Rect::from_center_size(pos2(x + width * 0.5, y), vec2(width, 19.0));
                painter.rect_filled(rect, 3, p.input_bg);
                painter.rect_stroke(
                    rect,
                    3,
                    Stroke::new(1.0_f32, p.input_border),
                    egui::StrokeKind::Inside,
                );
                painter.galley(rect.center() - key.size() * 0.5, key, color);
                x += width;
            }
        }
        if resp.clicked() {
            command = Some(cmd);
        }
    }
    if let Some(cmd) = command {
        execute_command(state, ui.ctx(), cmd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Overlay;

    #[test]
    fn tab_menu_and_breadcrumbs_follow_the_files_root_after_a_move() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            base.join("config"),
            base.join("data"),
            base.join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let first = base.join("first-root");
        let second = base.join("second-root");
        for root in [&first, &second] {
            std::fs::create_dir_all(root.join("src"))?;
            std::fs::write(root.join("src/example.txt"), "test")?;
        }
        assert!(state.activate_folders(
            vec![(first.clone(), "Same".into()), (second.clone(), "Same".into())],
            None
        ));
        let inactive = state.open_file(&first.join("src/example.txt")).unwrap();
        let active = state.open_file(&second.join("src/example.txt")).unwrap();
        state.move_workspace_folder(&second, crate::multi::FolderMove::Up)?;
        assert_eq!(state.active_tab, Some(active));
        let index = state.tabs.iter().position(|tab| tab.id == inactive).unwrap();
        assert_eq!(tab_root(&state, state.tabs[index].file_path().unwrap()), Some(first.as_path()));
        assert!(tab_root(&state, &base.join("outside.txt")).is_none());
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let frame = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                breadcrumbs(&mut state, ui, index);
                tab_menu(ui, &state, &state.tabs[index], &mut None);
            });
        });
        let painted = |name| {
            frame
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == name))
        };
        assert!(painted("Copy Relative Path") && painted("src") && painted("example.txt"));
        assert!(painted("Same") && !painted("first-root"));
        let file = state.tabs[index].file_path().unwrap();
        let inactive_scope = FolderScope::for_file(&state, file, &first).unwrap();
        assert_eq!(inactive_scope.step(&state, true).unwrap().dir, first.join("src"));
        assert!(inactive_scope.step(&state, false).is_none());
        assert!(FolderScope::for_file(&state, file, &second).is_none());
        for (mode, file_visible, folder_visible) in
            [("last", true, false), ("off", false, false), ("invalid", true, true)]
        {
            state.settings.extra.insert("breadcrumbs.filePath".into(), mode.into());
            state.settings.extra.insert("breadcrumbs.icons".into(), false.into());
            let frame = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| breadcrumbs(&mut state, ui, index));
            });
            let has = |name| {
                frame
                    .shapes
                    .iter()
                    .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == name))
            };
            assert_eq!(has("example.txt"), file_visible);
            assert_eq!(has("src"), folder_visible);
            assert_eq!(has("Same"), folder_visible);
        }
        Ok(())
    }

    #[test]
    fn welcome_is_singleton_and_respects_startup_and_open_files() {
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).expect("state");
        let ctx = egui::Context::default();
        state.settings.extra.remove("workbench.startupEditor");
        state.open_startup_editor();
        let welcome = state.active_tab;
        assert!(matches!(state.active_tab_ref().map(|t| &t.content), Some(TabContent::Welcome)));
        execute_command(&mut state, &ctx, "workbench.action.showWelcomePage");
        assert_eq!(state.active_tab, welcome);
        assert_eq!(state.tabs.len(), 1);
        execute_command(&mut state, &ctx, "workbench.action.closeActiveEditor");
        assert!(state.tabs.is_empty());
        state.settings.extra.insert("workbench.startupEditor".into(), "none".into());
        state.open_startup_editor();
        assert!(state.tabs.is_empty());
        let file = state.new_untitled_tab();
        state.settings.extra.remove("workbench.startupEditor");
        state.open_startup_editor();
        assert_eq!(state.active_tab, Some(file));
    }

    #[test]
    fn close_all_confirms_every_unsaved_editor() {
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).expect("state");
        state.open_welcome_tab();
        let a = state.new_untitled_tab();
        state.active_doc_mut().expect("a").insert_text("first");
        let b = state.new_untitled_tab();
        state.active_doc_mut().expect("b").insert_text("second");
        execute_command(&mut state, &egui::Context::default(), "workbench.action.closeAllEditors");
        assert_eq!(state.tabs.len(), 2);
        let Overlay::ConfirmCloseTab { tab_id, remaining, bulk: true } = state.overlay.clone()
        else {
            panic!("expected confirmation");
        };
        assert_eq!(tab_id, a);
        state.close_tab(tab_id);
        state.request_close_tabs(remaining);
        assert!(matches!(state.overlay, Overlay::ConfirmCloseTab { tab_id, .. } if tab_id == b));
        assert!(state.has_dirty_tabs());
    }

    #[test]
    fn welcome_layout_and_new_file_action_work_in_narrow_and_wide_panes() {
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).expect("state");
        state.open_welcome_tab();
        let mut frame = |width, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 740.0))),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| show(&mut state, ui));
            })
        };
        for width in [340.0, 1000.0] {
            let output = frame(width, Vec::new());
            let position = |label| {
                output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => {
                            Some(t.visual_bounding_rect().center())
                        }
                        _ => None,
                    })
                    .expect("visible label")
            };
            let start = position("Start");
            let walkthroughs = position("Walkthroughs");
            if width < 600.0 {
                assert!(walkthroughs.y > start.y + 100.0);
            } else {
                assert!((walkthroughs.y - start.y).abs() < 5.0);
                let pos = position("New File...");
                for pressed in [true, false] {
                    frame(
                        width,
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                    );
                }
            }
        }
        assert!(state.active_doc().is_some());
    }

    #[test]
    fn short_titles_fit_near_minimum_width() {
        let widths = editor_tab_widths(&["a.rs"], 1000.0);
        assert_eq!(widths.len(), 1);
        // 4 chars * 7.4 + 54 = 83.6, inside [80, 240].
        assert!((widths[0] - 83.6).abs() < 0.01);

        let widths = editor_tab_widths(&["a"], 1000.0);
        // 1 char * 7.4 + 54 = 61.4, clamped up to the 80px floor.
        assert!((widths[0] - MIN_TAB_WIDTH).abs() < 0.01);
    }

    #[test]
    fn long_titles_cap_at_maximum_width() {
        let title = "a".repeat(100);
        let widths = editor_tab_widths(&[title], 10_000.0);
        assert!((widths[0] - MAX_TAB_WIDTH).abs() < 0.01);
    }

    #[test]
    fn fitting_tabs_are_not_shrunk() {
        let titles = vec!["a.rs".to_owned(), "b.rs".to_owned()];
        let widths = editor_tab_widths(&titles, 1000.0);
        assert!((widths[0] - 83.6).abs() < 0.01);
        assert!((widths[1] - 83.6).abs() < 0.01);
    }

    #[test]
    fn tabs_shrink_proportionally_to_fit_available_width() {
        let titles = vec!["a".repeat(60), "b".repeat(60)]; // each fits at 240px
        let widths = editor_tab_widths(&titles, 300.0);
        assert!((widths.iter().sum::<f32>() - 300.0).abs() < 0.01);
        assert!(widths.iter().all(|w| *w >= MIN_TAB_WIDTH));
        assert!((widths[0] - 150.0).abs() < 0.01);
        assert!((widths[1] - 150.0).abs() < 0.01);
    }

    #[test]
    fn tabs_never_shrink_below_minimum_width() {
        let titles = vec!["a".repeat(60), "b".repeat(60)];
        // 100px is below the 2 * 80px floor: both tabs stay at the floor and
        // the remaining overflow is left to the horizontal scroll area.
        let widths = editor_tab_widths(&titles, 100.0);
        assert!(widths.iter().all(|w| (*w - MIN_TAB_WIDTH).abs() < 0.01));
    }

    #[test]
    fn empty_titles_yield_no_widths() {
        let widths: Vec<f32> = editor_tab_widths(&[] as &[&str], 500.0);
        assert!(widths.is_empty());
    }
}
