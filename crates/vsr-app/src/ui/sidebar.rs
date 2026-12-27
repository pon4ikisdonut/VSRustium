//! Primary Side Bar views: Explorer, Search, Source Control, Run & Debug, Extensions.

use std::collections::BTreeMap;
use std::path::PathBuf;

use egui::{pos2, vec2, Align, Layout, Rect, RichText, ScrollArea, Sense, Stroke, Ui};
use vsr_core::NotificationLevel;
use vsr_git::GitFileChange;
use vsr_lsp::ExtensionSource;

use crate::actions::{
    copy_to_clipboard, execute_command, open_overlay, spawn_git_diff, spawn_git_op, GitOp,
};
use crate::state::{ActivityView, Overlay, VsrAppState};
use crate::ui::icons;

/// Renders the active Primary Side Bar view.
pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    // Reserve the entire panel, even if a view contains only narrow labels.
    // The SidePanel uses the allocated width as its width on the next frame.
    let (_, mut rect) = ui.allocate_space(ui.available_size());
    ui.painter().rect_filled(rect, 0, state.palette.side_bar_bg);
    ui.painter().vline(
        rect.right() - 0.5,
        rect.y_range(),
        Stroke::new(1.0_f32, state.palette.side_bar_border),
    );
    rect.max.x -= 1.0;
    let mut body = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    body.set_clip_rect(rect.intersect(ui.clip_rect()));
    match state.active_view {
        ActivityView::Explorer => show_explorer(state, &mut body),
        ActivityView::Search => show_search(state, &mut body),
        ActivityView::SourceControl => show_source_control(state, &mut body),
        ActivityView::Debug => show_debug(state, &mut body),
        ActivityView::Extensions => show_extensions(state, &mut body),
    }
}

fn header_bar(
    ui: &mut Ui,
    p: &crate::theme::ThemePalette,
    title: &str,
    actions: impl FnOnce(&mut Ui),
) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 35.0), Sense::hover());
    ui.painter().text(
        rect.left_center() + vec2(20.0, 0.0),
        egui::Align2::LEFT_CENTER,
        title,
        egui::FontId::proportional(11.0),
        p.side_bar_fg,
    );
    let mut bar = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(title)
            .max_rect(rect.shrink2(vec2(8.0, 0.0)))
            .layout(Layout::right_to_left(Align::Center)),
    );
    bar.spacing_mut().item_spacing.x = 0.0;
    actions(&mut bar);
}

const ROW: f32 = 22.0;
const INDENT: f32 = 8.0;

#[derive(Clone, Default)]
struct ExplorerView {
    collapsed: bool,
    hide_outline: bool,
    hide_timeline: bool,
    outline: bool,
    timeline: bool,
    last_file: Option<PathBuf>,
    selected_dir: Option<PathBuf>,
}

fn explorer_button(
    ui: &mut Ui,
    p: &crate::theme::ThemePalette,
    icon: char,
    tip: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    if resp.hovered() || resp.is_pointer_button_down_on() {
        ui.painter().rect_filled(rect.shrink(1.0), 4, p.list_hover_bg);
    }
    icons::codicon(ui.painter(), rect.center(), icon, 16.0, p.side_bar_fg);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

fn section_header(
    ui: &mut Ui,
    p: &crate::theme::ThemePalette,
    title: &str,
    expanded: bool,
    toolbar_width: f32,
    divider: bool,
) -> (Rect, bool) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let mut label = rect;
    label.max.x -= toolbar_width;
    let resp = ui
        .interact(label, ui.id().with(("section", title, divider)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let painter = ui.painter();
    painter.rect_filled(rect, 0, p.side_bar_section_header_bg);
    if divider {
        painter.hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0_f32, p.side_bar_border));
    }
    icons::codicon(
        painter,
        rect.left_center() + vec2(10.0, 0.0),
        if expanded { '\u{eab4}' } else { '\u{eab6}' },
        16.0,
        p.side_bar_fg,
    );
    label.min.x += 20.0;
    let mut text = ui.new_child(
        egui::UiBuilder::new().max_rect(label).layout(Layout::left_to_right(Align::Center)),
    );
    text.add(
        egui::Label::new(RichText::new(title).size(11.0).strong().color(p.side_bar_fg))
            .truncate()
            .sense(Sense::hover())
            .selectable(false),
    );
    (rect, resp.clicked())
}

fn show_explorer(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let id = ui.id().with(("explorer", &state.workspace_root));
    let mut view = ui.data_mut(|d| d.remove_temp::<ExplorerView>(id)).unwrap_or_default();
    ui.spacing_mut().item_spacing.y = 0.0;
    header_bar(ui, &p, "EXPLORER", |ui| {
        let more = explorer_button(ui, &p, '\u{ea7c}', "Views and More Actions…");
        let popup = more.id.with("views");
        if more.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup));
        }
        egui::popup::popup_below_widget(
            ui,
            popup,
            &more,
            egui::popup::PopupCloseBehavior::CloseOnClick,
            |ui| {
                ui.set_min_width(170.0);
                if ui.selectable_label(!view.hide_outline, "Outline").clicked() {
                    view.hide_outline = !view.hide_outline;
                }
                if ui.selectable_label(!view.hide_timeline, "Timeline").clicked() {
                    view.hide_timeline = !view.hide_timeline;
                }
                ui.separator();
                if ui.button("Open Folder…").clicked() {
                    execute_command(state, ui.ctx(), "workbench.action.files.openFolder");
                }
            },
        );
    });

    let root = state.workspace_root.clone();
    let title = root
        .as_deref()
        .map(|dir| dir.file_name().unwrap_or(dir.as_os_str()).to_string_lossy().to_uppercase())
        .unwrap_or_else(|| "NO FOLDER OPENED".into());
    let active = state.active_tab_ref().and_then(|tab| tab.file_path());
    let changed = active != view.last_file.as_deref();
    if changed {
        view.last_file = active.map(PathBuf::from);
    }
    if changed || state.editor_focused {
        view.selected_dir = None;
    }

    let tool_width = if root.is_some() && ui.rect_contains_pointer(ui.available_rect_before_wrap())
    {
        4.0 * ROW + 8.0
    } else {
        0.0
    };
    let (rect, clicked) = section_header(ui, &p, &title, !view.collapsed, tool_width, false);
    if clicked {
        view.collapsed = !view.collapsed;
    }
    if let Some(dir) = root.as_deref().filter(|_| tool_width > 0.0) {
        let mut bar = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("folder_actions")
                .max_rect(rect.shrink2(vec2(6.0, 0.0)))
                .layout(Layout::right_to_left(Align::Center)),
        );
        bar.spacing_mut().item_spacing.x = 0.0;
        if explorer_button(&mut bar, &p, '\u{eac5}', "Collapse Folders in Explorer").clicked() {
            if let Some(tree) = state.file_tree.as_mut() {
                let mut dirs = Vec::new();
                collect_expanded(tree.root(), &mut dirs);
                for path in dirs {
                    tree.collapse(&path);
                }
            }
            view.selected_dir = None;
        }
        if explorer_button(&mut bar, &p, '\u{eb37}', "Refresh Explorer").clicked() {
            if let Some(tree) = &mut state.file_tree {
                if let Err(err) = tree.refresh_dir(dir) {
                    state.toast(NotificationLevel::Error, format!("Refresh failed: {err}"));
                }
            }
            state.spawn_file_index(dir);
            state.spawn_git_status();
        }
        for (glyph, tip, is_dir) in
            [('\u{ea80}', "New Folder…", true), ('\u{ea7f}', "New File…", false)]
        {
            if explorer_button(&mut bar, &p, glyph, tip).clicked() {
                let parent = view
                    .selected_dir
                    .as_deref()
                    .or_else(|| view.last_file.as_deref()?.parent())
                    .filter(|path| path.starts_with(dir) && path.is_dir())
                    .unwrap_or(dir);
                open_overlay(state, Overlay::CreateEntry { parent_dir: parent.to_owned(), is_dir });
                view.collapsed = false;
            }
        }
    }

    let header_count = usize::from(!view.hide_outline) + usize::from(!view.hide_timeline);
    let body_count = usize::from(!view.hide_outline && view.outline)
        + usize::from(!view.hide_timeline && view.timeline);
    let available = (ui.available_height() - header_count as f32 * ROW).max(0.0);
    let body_h = if view.collapsed {
        available / body_count.max(1) as f32
    } else {
        (available * 0.26).min(220.0)
    };
    if !view.collapsed {
        let h = available - body_count as f32 * body_h;
        let mut body = explorer_body(ui, "files", h);
        if let Some(dir) = root.as_deref() {
            explorer_tree(state, &mut body, dir, &mut view, changed || clicked);
        } else {
            ScrollArea::vertical().show(&mut body, |ui| {
                egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 12)).show(ui, |ui| {
                    ui.label(
                        RichText::new("You have not yet opened a folder.")
                            .size(13.0)
                            .color(p.side_bar_fg),
                    );
                    ui.add_space(12.0);
                    let (rect, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
                    ui.painter().rect_filled(
                        rect,
                        2,
                        if resp.hovered() { p.accent_hover } else { p.accent },
                    );
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Open Folder",
                        egui::FontId::proportional(13.0),
                        p.accent_foreground,
                    );
                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        execute_command(state, ui.ctx(), "workbench.action.files.openFolder");
                    }
                });
            });
        }
    }
    if !view.hide_outline {
        if section_header(ui, &p, "OUTLINE", view.outline, 0.0, true).1 {
            view.outline = !view.outline;
            ui.ctx().request_discard("Resize Explorer outline");
        }
        if view.outline {
            show_outline(state, &mut explorer_body(ui, "outline", body_h));
        }
    }
    if !view.hide_timeline {
        if section_header(ui, &p, "TIMELINE", view.timeline, 0.0, true).1 {
            view.timeline = !view.timeline;
            ui.ctx().request_discard("Resize Explorer timeline");
        }
        if view.timeline {
            show_timeline(state, &mut explorer_body(ui, "timeline", body_h));
        }
    }
    ui.data_mut(|d| d.insert_temp(id, view));
}

fn explorer_body(ui: &mut Ui, id: &str, height: f32) -> Ui {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
    let mut body = ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(rect));
    body.set_clip_rect(ui.clip_rect().intersect(rect));
    body
}

fn collect_expanded(node: &vsr_workspace::FileNode, paths: &mut Vec<PathBuf>) {
    for dir in node.children.iter().take_while(|n| n.is_dir) {
        if dir.expanded {
            paths.push(dir.path.clone());
        }
        collect_expanded(dir, paths);
    }
}

/// Keep contiguous siblings together, so even a directory with 100,000 files
/// needs just one slice. Only expanded folders split a run of sibling rows.
#[derive(Default)]
struct TreeRows<'a> {
    slices: Vec<(usize, usize, &'a [vsr_workspace::FileNode])>,
    len: usize,
}

impl<'a> TreeRows<'a> {
    fn append(&mut self, children: &'a [vsr_workspace::FileNode], depth: usize) {
        let mut start = 0;
        for (index, dir) in children.iter().take_while(|node| node.is_dir).enumerate() {
            if dir.expanded && !dir.children.is_empty() {
                let siblings = &children[start..=index];
                self.slices.push((self.len, depth, siblings));
                self.len += siblings.len();
                self.append(&dir.children, depth + 1);
                start = index + 1;
            }
        }
        if start < children.len() {
            self.slices.push((self.len, depth, &children[start..]));
            self.len += children.len() - start;
        }
    }

    fn row(&self, index: usize) -> (usize, &'a vsr_workspace::FileNode) {
        let i = self.slices.partition_point(|(start, _, _)| *start <= index);
        let (start, depth, nodes) = self.slices[i - 1];
        (depth, &nodes[index - start])
    }
}

// Dark Modern uses brighter colors for gutter marks than for file decorations.
fn decoration_color(p: &crate::theme::ThemePalette, badge: &str) -> egui::Color32 {
    use egui::Color32;
    match badge {
        "!" => p.git_conflict,
        "U" => p.git_untracked,
        "I" => p.muted_fg,
        "D" => p.git_deleted,
        "A" if p.is_dark && p.git_added == Color32::from_rgb(0x2e, 0xa0, 0x43) => {
            Color32::from_rgb(0x81, 0xb8, 0x8b)
        }
        "A" => p.git_added,
        _ if p.is_dark && p.git_modified == Color32::from_rgb(0x00, 0x78, 0xd4) => {
            Color32::from_rgb(0xe2, 0xc0, 0x8d)
        }
        _ => p.git_modified,
    }
}

fn explorer_tree(
    state: &mut VsrAppState,
    ui: &mut Ui,
    root: &std::path::Path,
    view: &mut ExplorerView,
    reveal: bool,
) {
    let Some(tree) = state.file_tree.as_mut() else { return };
    let active = view.last_file.as_deref();
    if let Some(path) = active.filter(|path| reveal && path.starts_with(root)) {
        let parents = path.ancestors().skip(1).take_while(|dir| *dir != root).collect::<Vec<_>>();
        for dir in parents.into_iter().rev() {
            if !matches!(tree.expand(dir), Ok(true)) {
                break;
            }
        }
    }

    let mut rows = TreeRows::default();
    rows.append(&tree.root().children, 0);
    let mut scroll = ScrollArea::vertical().id_salt(root).auto_shrink([false, false]);
    if let Some(path) = active.filter(|path| reveal && path.starts_with(root)) {
        let index = rows.slices.iter().find_map(|(start, _, nodes)| {
            nodes.iter().position(|node| node.path == path).map(|pos| start + pos)
        });
        if let Some(index) = index {
            let y = index as f32 * ROW;
            let height = ui.available_height();
            let id = ui.make_persistent_id(egui::Id::new(root));
            let offset = egui::scroll_area::State::load(ui.ctx(), id).unwrap_or_default().offset.y;
            if y < offset || y + ROW > offset + height {
                scroll = scroll.vertical_scroll_offset((y - height * 0.5).max(0.0));
            }
        }
    }
    let mut toggle_dir = None;
    let mut open_file = None;
    let mut next_overlay = None;
    let p = &state.palette;
    let guides = ui.rect_contains_pointer(ui.available_rect_before_wrap());
    let ctx = ui.ctx().clone();
    scroll.show_rows(ui, ROW, rows.len, |ui, range| {
        for idx in range {
            let (depth, row) = rows.row(idx);
            let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
            let resp = ui.interact(rect, ui.id().with(&row.path), Sense::click());
            let selected = view.selected_dir.as_deref().or(active) == Some(row.path.as_path());
            let painter = ui.painter();
            if selected {
                let color =
                    if state.editor_focused { p.list_hover_bg } else { p.list_active_selection_bg };
                painter.rect_filled(rect, 0, color);
            } else if resp.hovered() || resp.context_menu_opened() {
                painter.rect_filled(rect, 0, p.list_hover_bg);
            }

            let base = rect.left() + 16.0;
            if guides {
                for level in 0..depth {
                    painter.vline(
                        base + level as f32 * INDENT + 0.5,
                        rect.y_range(),
                        Stroke::new(1.0_f32, p.side_bar_fg.gamma_multiply(0.2)),
                    );
                }
            }

            let x = base + depth as f32 * INDENT;
            let cy = rect.center().y;
            let name_x = if row.is_dir {
                icons::codicon(
                    painter,
                    pos2(x, cy),
                    if row.expanded { '\u{eab4}' } else { '\u{eab6}' },
                    16.0,
                    p.side_bar_fg,
                );
                x + 10.0
            } else {
                icons::file_icon(painter, pos2(x + 16.0, cy), &row.path, 16.0, p.side_bar_fg);
                x + 28.0
            };

            let git = if row.is_dir {
                None
            } else {
                row.path.strip_prefix(state.git_repo_root.as_deref().unwrap_or(root)).ok().and_then(
                    |path| {
                        let key = path.to_string_lossy();
                        #[cfg(windows)]
                        let key = key.replace('\\', "/");
                        state.git_status_map.get(&*key).copied()
                    },
                )
            };
            let badge = if row.is_dir {
                state.git_dir_badges.get(&row.path).map(String::as_str)
            } else {
                git.map(|status| status.short_label())
            }
            .map(|label| decoration_color(p, label));
            let text_color = if selected && !state.editor_focused {
                p.list_active_selection_fg
            } else {
                badge.unwrap_or(p.side_bar_fg)
            };
            let right = rect.right() - if badge.is_some() { 28.0 } else { 6.0 };
            if name_x < right {
                let clip = Rect::from_min_max(pos2(name_x, rect.top()), pos2(right, rect.bottom()));
                painter.with_clip_rect(clip).text(
                    pos2(name_x, cy),
                    egui::Align2::LEFT_CENTER,
                    &row.name,
                    egui::FontId::proportional(13.0),
                    text_color,
                );
            }
            let center = pos2(rect.right() - 15.0, cy);
            if let Some(status) = git {
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    status.short_label(),
                    egui::FontId::proportional(12.0),
                    badge.unwrap_or(p.side_bar_fg),
                );
            } else if let Some(color) = badge {
                painter.circle_filled(center, 3.5, color);
            }
            if resp.clicked() {
                if row.is_dir {
                    toggle_dir = Some(row.path.clone());
                } else {
                    open_file = Some(row.path.clone());
                    view.selected_dir = None;
                }
            }
            resp.context_menu(|ui| {
                if row.is_dir {
                    if ui.button("New File...").clicked() {
                        next_overlay = Some(Overlay::CreateEntry {
                            parent_dir: row.path.clone(),
                            is_dir: false,
                        });
                        ui.close_menu();
                    }
                    if ui.button("New Folder...").clicked() {
                        next_overlay = Some(Overlay::CreateEntry {
                            parent_dir: row.path.clone(),
                            is_dir: true,
                        });
                        ui.close_menu();
                    }
                    ui.separator();
                }
                if ui.button("Rename...").clicked() {
                    next_overlay = Some(Overlay::RenameEntry { path: row.path.clone() });
                    ui.close_menu();
                }
                if ui.button("Delete...").clicked() {
                    next_overlay =
                        Some(Overlay::ConfirmDelete { path: row.path.clone(), is_dir: row.is_dir });
                    ui.close_menu();
                }
                ui.separator();
                if ui.button("Copy Path").clicked() {
                    copy_to_clipboard(&ctx, &row.path.to_string_lossy());
                    ui.close_menu();
                }
                if let Ok(rel) = row.path.strip_prefix(root) {
                    if ui.button("Copy Relative Path").clicked() {
                        copy_to_clipboard(&ctx, &rel.to_string_lossy());
                        ui.close_menu();
                    }
                }
            });

            resp.on_hover_ui(|ui| {
                ui.label(row.path.to_string_lossy());
            });
        }
    });
    if let Some(dir) = toggle_dir {
        match tree.toggle_expand(&dir) {
            Ok(_) => {
                view.selected_dir = Some(dir);
                state.editor_focused = false;
                state.terminal_focused = false;
            }
            Err(err) => {
                state.toast(NotificationLevel::Error, format!("Could not open folder: {err}"))
            }
        }
    }
    if let Some(path) = open_file {
        state.terminal_focused = false;
        state.open_file(&path);
    }
    if let Some(overlay) = next_overlay {
        open_overlay(state, overlay);
    }
}

// Keep one result per panel. A new key drops the previous receiver, so stale
// replies cannot replace the current file's history or document symbols.
type PanelData<T> = std::sync::Arc<std::sync::OnceLock<Result<Vec<T>, String>>>;

fn panel_data<T: Send + Sync + 'static, F>(
    state: &VsrAppState,
    ui: &Ui,
    key: egui::Id,
    fetch: impl FnOnce() -> F,
) -> PanelData<T>
where
    F: std::future::Future<Output = Result<Vec<T>, String>> + Send + 'static,
{
    let id = ui.id().with("data");
    if let Some((old, rows)) = ui.data(|d| d.get_temp::<(egui::Id, PanelData<T>)>(id)) {
        if old == key {
            return rows;
        }
    }
    let data = PanelData::<T>::default();
    ui.data_mut(|d| d.insert_temp(id, (key, data.clone())));
    let pending = std::sync::Arc::downgrade(&data);
    let future = fetch();
    let ctx = ui.ctx().clone();
    state.runtime.spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(220)).await;
        if pending.strong_count() == 0 {
            return;
        }
        let result = future.await;
        if let Some(output) = pending.upgrade() {
            let _ = output.set(result);
            ctx.request_repaint();
        }
    });
    data
}

fn panel_message(ui: &mut Ui, message: &str) {
    egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 6)).show(ui, |ui| {
        ui.label(RichText::new(message).size(13.0));
    });
}

fn panel_rows<T>(ui: &mut Ui, data: &PanelData<T>, empty: &str, mut draw: impl FnMut(&mut Ui, &T)) {
    match data.get() {
        None => panel_message(ui, "Loading…"),
        Some(Err(message)) => panel_message(ui, message),
        Some(Ok(rows)) if rows.is_empty() => panel_message(ui, empty),
        Some(Ok(rows)) => {
            ScrollArea::vertical().auto_shrink([false, false]).show_rows(
                ui,
                ROW,
                rows.len(),
                |ui, range| {
                    for row in &rows[range] {
                        draw(ui, row);
                    }
                },
            );
        }
    }
}

fn panel_row(
    ui: &mut Ui,
    p: &crate::theme::ThemePalette,
    depth: usize,
    glyph: char,
    label: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 0, p.list_hover_bg);
    }
    let center = rect.left_center() + vec2(20.0 + depth as f32 * INDENT, 0.0);
    icons::codicon(ui.painter(), center, glyph, 16.0, p.side_bar_fg);
    ui.painter().with_clip_rect(rect).text(
        center + vec2(12.0, 0.0),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        p.side_bar_fg,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn show_outline(state: &mut VsrAppState, ui: &mut Ui) {
    let Some(doc) = state.active_doc() else {
        return panel_message(ui, "Open a file to see its symbols.");
    };
    let Some(path) = doc.path.as_ref() else {
        return panel_message(ui, "Save this file to see its symbols.");
    };
    let Some(client) = state.lsp_host.client(doc.language) else {
        return panel_message(ui, "No symbol provider is available for this file.");
    };
    let key = egui::Id::new((doc.id, doc.version, path, std::sync::Arc::as_ptr(&client)));
    let data = panel_data(state, ui, key, || {
        let uri = vsr_lsp::path_to_file_uri(path);
        async move {
            fn flatten(
                rows: &mut Vec<(usize, vsr_lsp::LspDocumentSymbol)>,
                symbols: Vec<vsr_lsp::LspDocumentSymbol>,
                depth: usize,
            ) {
                for mut symbol in symbols {
                    let children = std::mem::take(&mut symbol.children);
                    rows.push((depth, symbol));
                    flatten(rows, children, depth + 1);
                }
            }
            let symbols = client.document_symbol(&uri).await.map_err(|e| e.to_string())?;
            let mut rows = Vec::new();
            flatten(&mut rows, symbols, 0);
            Ok(rows)
        }
    });
    let mut jump = None;
    panel_rows(ui, &data, "No symbols found in this file.", |ui, (depth, symbol)| {
        let glyph = match symbol.kind {
            2..=4 => '\u{ea8b}',
            5 => '\u{eb5b}',
            6 | 9 | 12 => '\u{ea8c}',
            10 => '\u{ea95}',
            23 => '\u{ea91}',
            _ => '\u{ea88}',
        };
        if panel_row(ui, &state.palette, *depth, glyph, &symbol.name).clicked() {
            jump = crate::lsp_host::position_from_lsp(&doc.buffer, symbol.selection_range.start);
        }
    });
    if let Some(pos) = jump {
        let path = path.clone();
        state.terminal_focused = false;
        state.open_file_at(&path, pos.line + 1, pos.character + 1);
    }
}

fn show_timeline(state: &VsrAppState, ui: &mut Ui) {
    let Some(path) = state.active_tab_ref().and_then(|tab| tab.file_path()) else {
        return panel_message(ui, "Open a file to see its history.");
    };
    let Some(root) = state.git_repo_root.as_ref().filter(|dir| path.starts_with(dir)) else {
        return panel_message(ui, "This file is outside the current Git repository.");
    };
    let key = egui::Id::new((path, &state.git_status.head_oid));
    let data = panel_data(state, ui, key, || {
        let relative = path.strip_prefix(root).unwrap_or(path).to_owned();
        let repo = root.clone();
        async move {
            vsr_git::GitService::new()
                .file_history(&repo, &relative, 50)
                .await
                .map_err(|err| err.to_string())
        }
    });
    panel_rows(ui, &data, "No commits found for this file.", |ui, commit| {
        let resp = panel_row(ui, &state.palette, 0, '\u{eafc}', &commit.subject);
        if resp.clicked() {
            copy_to_clipboard(ui.ctx(), &commit.hash);
        }
        resp.on_hover_ui(|ui| {
            ui.label(&commit.subject);
            ui.label(format!("{} · {}", commit.short_hash, commit.author_name));
            if let Some(date) = chrono::DateTime::from_timestamp(commit.timestamp, 0) {
                ui.label(date.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string());
            }
            ui.label("Click to copy commit ID");
        });
    });
}

fn show_search(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    header_bar(ui, &p, "SEARCH", |_| {});

    let mut trigger = false;
    let mut preview_trigger = false;
    let mut apply_trigger = false;
    let mut toggle_replace = false;

    egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 4)).show(ui, |ui| {
        // Search input row with replace toggle button
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.search.query)
                    .hint_text("Search")
                    .desired_width(f32::INFINITY),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                trigger = true;
            }
            if resp.changed() {
                trigger = true;
                state.invalidate_replace_preview();
            }

            if ui
                .small_button(if state.search.show_replace { "−" } else { "+" })
                .on_hover_text(if state.search.show_replace {
                    "Hide Replace"
                } else {
                    "Replace in Files"
                })
                .clicked()
            {
                toggle_replace = true;
            }
        });

        // Replace input row (shown when show_replace is true)
        if state.search.show_replace {
            ui.add_space(2.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.search.replace_text)
                    .hint_text("Replace")
                    .desired_width(f32::INFINITY),
            );
            if resp.changed() {
                state.invalidate_replace_preview();
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                preview_trigger = true;
            }
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui
                .selectable_label(state.search.case_sensitive, "Aa")
                .on_hover_text("Match Case")
                .clicked()
            {
                state.search.case_sensitive = !state.search.case_sensitive;
                trigger = true;
                state.invalidate_replace_preview();
            }
            if ui
                .selectable_label(state.search.whole_word, "ab")
                .on_hover_text("Match Whole Word")
                .clicked()
            {
                state.search.whole_word = !state.search.whole_word;
                trigger = true;
                state.invalidate_replace_preview();
            }
            if ui
                .selectable_label(state.search.use_regex, ".*")
                .on_hover_text("Use Regular Expression")
                .clicked()
            {
                state.search.use_regex = !state.search.use_regex;
                trigger = true;
                state.invalidate_replace_preview();
            }
        });

        ui.add_space(4.0);
        let inc = ui.add(
            egui::TextEdit::singleline(&mut state.search.include_glob)
                .hint_text("files to include (e.g. *.rs)")
                .desired_width(f32::INFINITY),
        );
        if inc.changed() {
            state.invalidate_replace_preview();
        }
        let exc = ui.add(
            egui::TextEdit::singleline(&mut state.search.exclude_glob)
                .hint_text("files to exclude")
                .desired_width(f32::INFINITY),
        );
        if exc.changed() {
            state.invalidate_replace_preview();
        }
        if (inc.lost_focus() || exc.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            trigger = true;
        }

        // Action buttons: Search, Preview, Replace All
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.small_button("Search").on_hover_text("Search in workspace").clicked() {
                trigger = true;
            }
            if state.search.show_replace {
                let preview_enabled =
                    !state.search.query.is_empty() && !state.search.replace_running;
                if ui
                    .add_enabled(preview_enabled, egui::Button::new("Preview"))
                    .on_hover_text("Preview replacements")
                    .clicked()
                {
                    preview_trigger = true;
                }
                let apply_enabled =
                    !state.search.replace_preview.is_empty() && !state.search.replace_running;
                if ui
                    .add_enabled(apply_enabled, egui::Button::new("Replace All"))
                    .on_hover_text("Apply all replacements")
                    .clicked()
                {
                    apply_trigger = true;
                }
            }
        });

        if trigger {
            state.trigger_workspace_search();
        }
        if preview_trigger {
            state.trigger_replace_preview();
        }
        if apply_trigger {
            state.trigger_replace_all();
        }
        if toggle_replace {
            state.search.show_replace = !state.search.show_replace;
            state.invalidate_replace_preview();
        }

        ui.add_space(6.0);
        if let Some(err) = &state.search.error {
            ui.colored_label(p.error_fg, err);
        } else if state.search.running {
            ui.label(RichText::new("Searching...").size(11.5).color(p.muted_fg));
        } else if !state.search.query.is_empty() {
            let n = state.search.summary.results.len();
            let files = state.search.summary.files_searched;
            let suffix = if state.search.summary.truncated { "+" } else { "" };
            ui.label(
                RichText::new(format!("{n}{suffix} results across {files} files searched"))
                    .size(11.5)
                    .color(p.muted_fg),
            );
        }

        // Replace status messages
        if state.search.show_replace {
            ui.add_space(4.0);
            if let Some(err) = &state.search.replace_error {
                ui.colored_label(p.error_fg, err);
            } else if state.search.replace_running {
                ui.label(RichText::new("Working...").size(11.5).color(p.muted_fg));
            } else if let Some(applied) = &state.search.replace_applied {
                let modified = applied.files_modified;
                let replacements = applied.replacements_applied;
                let applied_count = applied
                    .results
                    .iter()
                    .filter(|r| {
                        matches!(r.outcome, vsr_workspace::ReplaceFileOutcome::Applied { .. })
                    })
                    .count();
                let conflict_count = applied
                    .results
                    .iter()
                    .filter(|r| {
                        matches!(
                            r.outcome,
                            vsr_workspace::ReplaceFileOutcome::Modified(_)
                                | vsr_workspace::ReplaceFileOutcome::Deleted
                        )
                    })
                    .count();
                let error_count = applied
                    .results
                    .iter()
                    .filter(|r| matches!(r.outcome, vsr_workspace::ReplaceFileOutcome::Error(_)))
                    .count();
                let partial = applied.cancelled
                    || (applied_count > 0 && (conflict_count > 0 || error_count > 0));
                let mut parts =
                    vec![format!("Replaced {replacements} occurrence(s) in {modified} file(s)")];
                if applied.cancelled {
                    parts.push("cancelled".to_owned());
                }
                if conflict_count > 0 {
                    parts.push(format!("{conflict_count} conflict(s)"));
                }
                if error_count > 0 {
                    parts.push(format!("{error_count} error(s)"));
                }
                if partial {
                    parts.push("(partial apply)".to_owned());
                }
                let label = parts.join(" — ");
                let color = if conflict_count > 0 || error_count > 0 {
                    p.git_modified
                } else if applied.cancelled {
                    p.warning_fg
                } else {
                    p.muted_fg
                };
                ui.label(RichText::new(label).size(11.5).color(color));
            } else if !state.search.replace_preview.is_empty() {
                let total: usize =
                    state.search.replace_preview.iter().map(|p| p.replacement_count).sum();
                ui.label(
                    RichText::new(format!(
                        "Preview: {total} replacement(s) in {} line(s)",
                        state.search.replace_preview.len()
                    ))
                    .size(11.5)
                    .color(p.muted_fg),
                );
            }
        }
    });

    let root = state.workspace_root.clone();

    // Show replace preview rows (old/new) when preview is available
    if state.search.show_replace && !state.search.replace_preview.is_empty() {
        ui.add_space(6.0);
        ui.label(RichText::new("PREVIEW").size(10.5).strong().color(p.muted_fg));
        ScrollArea::vertical().auto_shrink([false, false]).max_height(200.0).show(ui, |ui| {
            let mut grouped_preview: BTreeMap<PathBuf, Vec<_>> = BTreeMap::new();
            for preview in &state.search.replace_preview {
                grouped_preview.entry(preview.path.clone()).or_default().push(preview.clone());
            }
            for (path, previews) in &grouped_preview {
                let rel = root
                    .as_ref()
                    .and_then(|r| path.strip_prefix(r).ok())
                    .map(|r| r.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned());
                ui.collapsing(
                    RichText::new(format!("{rel}  ({})", previews.len()))
                        .size(11.5)
                        .color(p.side_bar_fg),
                    |ui| {
                        for preview in previews {
                            // Old line (red strikethrough style)
                            let old_label =
                                format!("-{}: {}", preview.line, preview.old_line.trim());
                            ui.label(
                                RichText::new(old_label)
                                    .size(10.5)
                                    .monospace()
                                    .color(p.git_deleted),
                            );
                            // New line (green)
                            let new_label =
                                format!("+{}: {}", preview.line, preview.new_line.trim());
                            ui.label(
                                RichText::new(new_label).size(10.5).monospace().color(p.git_added),
                            );
                        }
                    },
                );
            }
        });
        ui.add_space(4.0);
    }

    // Show search results
    let mut grouped: BTreeMap<PathBuf, Vec<_>> = BTreeMap::new();
    for res in &state.search.summary.results {
        grouped.entry(res.path.clone()).or_default().push(res.clone());
    }

    let mut jump: Option<(PathBuf, usize, usize)> = None;
    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for (path, matches) in &grouped {
            let rel = root
                .as_ref()
                .and_then(|r| path.strip_prefix(r).ok())
                .map(|r| r.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            ui.collapsing(
                RichText::new(format!("{rel}  ({})", matches.len()))
                    .size(12.0)
                    .color(p.side_bar_fg),
                |ui| {
                    for m in matches {
                        let snippet: String = m.line_text.trim().chars().take(80).collect();
                        let label = format!("{}: {}", m.line, snippet);
                        if ui
                            .selectable_label(false, RichText::new(label).size(11.5).monospace())
                            .clicked()
                        {
                            jump = Some((m.path.clone(), m.line, m.column));
                        }
                    }
                },
            );
        }
    });

    if let Some((path, line, col)) = jump {
        state.open_file_at(&path, line, col);
    }
}

fn show_source_control(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let mut refresh = false;
    header_bar(ui, &p, "SOURCE CONTROL", |ui| {
        if ui.small_button("R").on_hover_text("Refresh Git Status").clicked() {
            refresh = true;
        }
    });

    if refresh {
        state.spawn_git_status();
    }

    if state.git_repo_root.is_none() {
        egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
            ui.label(
                RichText::new("No Git repository detected in the opened folder.")
                    .size(12.0)
                    .color(p.muted_fg),
            );
        });
        return;
    }

    let mut pending_ops: Vec<GitOp> = Vec::new();
    let mut open_diff: Option<(String, bool)> = None;

    egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 4)).show(ui, |ui| {
        let branch_label =
            state.git_status.branch.clone().unwrap_or_else(|| "HEAD (detached)".to_owned());
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("scm_branch_picker")
                .selected_text(RichText::new(&branch_label).size(11.5).strong())
                .width(135.0)
                .show_ui(ui, |ui| {
                    for b in &state.git_branches {
                        if !b.is_remote
                            && ui.selectable_label(b.is_current, &b.name).clicked()
                            && !b.is_current
                        {
                            pending_ops.push(GitOp::Checkout(b.name.clone()));
                        }
                    }
                });
            if state.git_status.ahead > 0 || state.git_status.behind > 0 {
                ui.label(
                    RichText::new(format!(
                        "{}↓ {}↑",
                        state.git_status.behind, state.git_status.ahead
                    ))
                    .size(11.0)
                    .color(p.muted_fg),
                );
            }
        });

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui.small_button("Fetch").on_hover_text("git fetch --prune").clicked() {
                pending_ops.push(GitOp::Fetch);
            }
            if ui.small_button("Pull").on_hover_text("git pull --no-edit").clicked() {
                pending_ops.push(GitOp::Pull);
            }
            if ui.small_button("Push").on_hover_text("git push").clicked() {
                pending_ops.push(GitOp::Push);
            }
            if ui.small_button("Stash").on_hover_text("git stash push").clicked() {
                pending_ops.push(GitOp::StashPush(None));
            }
            if ui.small_button("Pop").on_hover_text("git stash pop").clicked() {
                pending_ops.push(GitOp::StashPop);
            }
        });

        if ui.checkbox(&mut state.git_blame_enabled, "Inline Blame").changed()
            && state.git_blame_enabled
        {
            if let Some(path) = state.active_doc().and_then(|d| d.path.clone()) {
                state.spawn_git_blame(&path);
            }
        }

        if let Some(err) = &state.git_error {
            ui.colored_label(p.error_fg, err);
        }

        ui.add_space(6.0);
        ui.add(
            egui::TextEdit::multiline(&mut state.git_commit_message)
                .hint_text(if state.git_amend {
                    "Amend message (optional)"
                } else {
                    "Commit message"
                })
                .desired_rows(2)
                .desired_width(f32::INFINITY),
        );
        ui.checkbox(&mut state.git_amend, "Amend last commit");
        ui.add_space(4.0);
        let btn_label = if state.git_amend { "Amend" } else { "Commit" };
        let commit_btn = egui::Button::new(RichText::new(btn_label).color(p.accent_foreground))
            .fill(p.accent)
            .min_size(vec2(ui.available_width(), 24.0));
        let enabled = state.git_amend || !state.git_commit_message.trim().is_empty();
        if ui.add_enabled(enabled, commit_btn).clicked() {
            let msg = state.git_commit_message.trim().to_owned();
            state.git_commit_message.clear();
            if state.git_amend {
                let opt = if msg.is_empty() { None } else { Some(msg) };
                pending_ops.push(GitOp::Amend(opt));
            } else {
                pending_ops.push(GitOp::Commit(msg));
            }
        }
    });

    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if !state.git_status.staged.is_empty() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("STAGED CHANGES ({})", state.git_status.staged.len()))
                        .size(11.0)
                        .strong()
                        .color(p.muted_fg),
                );
                if ui.small_button("− All").on_hover_text("Unstage All").clicked() {
                    pending_ops.push(GitOp::UnstageAll);
                }
            });
            for entry in &state.git_status.staged {
                scm_row(ui, &p, entry, true, &mut pending_ops, &mut open_diff);
            }
        }

        let unstaged_total = state.git_status.unstaged.len() + state.git_status.untracked.len();
        if unstaged_total > 0 {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("CHANGES ({unstaged_total})"))
                        .size(11.0)
                        .strong()
                        .color(p.muted_fg),
                );
                if ui.small_button("+ All").on_hover_text("Stage All").clicked() {
                    pending_ops.push(GitOp::StageAll);
                }
            });
            for entry in &state.git_status.unstaged {
                scm_row(ui, &p, entry, false, &mut pending_ops, &mut open_diff);
            }
            for entry in &state.git_status.untracked {
                scm_row(ui, &p, entry, false, &mut pending_ops, &mut open_diff);
            }
        }

        if state.git_status.is_clean() {
            ui.add_space(12.0);
            ui.label(RichText::new("Working tree clean.").size(12.0).color(p.muted_fg));
        }
    });

    for op in pending_ops {
        spawn_git_op(state, op);
    }
    if let Some((rel, staged)) = open_diff {
        spawn_git_diff(state, rel, staged);
    }
}

fn scm_row(
    ui: &mut Ui,
    p: &crate::theme::ThemePalette,
    entry: &GitFileChange,
    staged: bool,
    pending_ops: &mut Vec<GitOp>,
    open_diff: &mut Option<(String, bool)>,
) {
    ui.horizontal(|ui| {
        let name = std::path::Path::new(&entry.path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| entry.path.clone());
        let label_resp = ui.add(
            egui::Label::new(RichText::new(name).size(12.0).color(p.git_state_color(entry.state)))
                .sense(Sense::click()),
        );
        if label_resp.on_hover_text(&entry.path).clicked() {
            *open_diff = Some((entry.path.clone(), staged));
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(entry.state.short_label())
                    .size(10.5)
                    .monospace()
                    .color(p.git_state_color(entry.state)),
            );
            if staged {
                if ui.small_button("−").on_hover_text("Unstage").clicked() {
                    pending_ops.push(GitOp::Unstage(entry.path.clone()));
                }
            } else {
                if ui.small_button("+").on_hover_text("Stage").clicked() {
                    pending_ops.push(GitOp::Stage(entry.path.clone()));
                }
                if !matches!(entry.state, vsr_git::GitFileState::Untracked)
                    && ui.small_button("↺").on_hover_text("Discard Changes").clicked()
                {
                    pending_ops.push(GitOp::Discard(entry.path.clone()));
                }
            }
        });
    });
}

fn show_debug(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    header_bar(ui, &p, "RUN AND DEBUG", |_| {});

    egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.label(RichText::new("Debug Session").size(12.0).strong().color(p.foreground));
        ui.label(RichText::new(&state.debug.status_message).size(11.5).color(p.muted_fg));
        ui.add_space(8.0);

        use crate::launch::Selection;
        let active = state.dap_host.has_session();
        let launch = &mut state.debug.launch;
        ui.horizontal(|ui| {
            let selected = match &launch.selection {
                Selection::Named(name) => name,
                Selection::Automatic | Selection::Manual => "Manual",
            };
            egui::ComboBox::from_id_salt("debug_launch_profile")
                .selected_text(selected)
                .width((ui.available_width() - 38.0).max(64.0))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut launch.selection, Selection::Manual, "Manual");
                    for name in &launch.names {
                        ui.selectable_value(
                            &mut launch.selection,
                            Selection::Named(name.clone()),
                            name,
                        );
                    }
                });
            if ui.small_button("↻").on_hover_text("Reload .vscode/launch.json").clicked() {
                launch.reload(state.workspace_root.as_deref());
            }
        });
        if let Some(error) = &launch.error {
            ui.label(RichText::new(error).size(11.5).color(p.git_deleted));
        }
        let manual = !matches!(launch.selection, Selection::Named(_));
        if manual {
            ui.label(RichText::new("Adapter command").size(11.0).color(p.muted_fg));
            ui.add(
                egui::TextEdit::singleline(&mut state.debug.selected_adapter)
                    .desired_width(f32::INFINITY),
            );

            ui.add_space(4.0);
            ui.label(RichText::new("Program path").size(11.0).color(p.muted_fg));
            ui.add(
                egui::TextEdit::singleline(&mut state.debug.program_path)
                    .hint_text("./target/debug/my-app")
                    .desired_width(f32::INFINITY),
            );

            ui.add_space(4.0);
            ui.label(RichText::new("Arguments").size(11.0).color(p.muted_fg));
            ui.add(
                egui::TextEdit::singleline(&mut state.debug.args_text)
                    .hint_text("arg1 arg2 --flag")
                    .desired_width(f32::INFINITY),
            );
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!active, egui::Button::new("▶ Start")).clicked() {
                state.start_debug_session();
            }
            if ui.add_enabled(active, egui::Button::new("■ Stop")).clicked() {
                state.stop_debug_session();
            }
        });

        // Debug control toolbar (shown when session is active)
        if state.debug.running || state.debug.dap_state == Some(vsr_lsp::DapState::Stopped) {
            ui.add_space(8.0);
            ui.label(RichText::new("DEBUG CONTROLS").size(10.5).strong().color(p.muted_fg));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if ui.small_button("⏵ Continue").on_hover_text("Continue (F5)").clicked() {
                    state.debug_control("continue");
                }
                if ui.small_button("⏭ Next").on_hover_text("Step Over (F10)").clicked() {
                    state.debug_control("next");
                }
                if ui.small_button("⏬ Step In").on_hover_text("Step Into (F11)").clicked() {
                    state.debug_control("stepIn");
                }
                if ui.small_button("⏫ Step Out").on_hover_text("Step Out (Shift+F11)").clicked() {
                    state.debug_control("stepOut");
                }
                if ui.small_button("⏸ Pause").on_hover_text("Pause").clicked() {
                    state.debug_control("pause");
                }
            });
        }

        if manual {
            ui.add_space(10.0);
            ui.label(RichText::new("DETECTED ADAPTERS").size(10.5).strong().color(p.muted_fg));
            for entry in vsr_lsp::discover_debug_adapters() {
                let ok = entry.is_available() && entry.spec.uses_stdio();
                let color = if ok { p.git_added } else { p.muted_fg };
                let label = if !entry.spec.uses_stdio() {
                    "TCP unsupported"
                } else if ok {
                    "found"
                } else {
                    "missing"
                };
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(
                            state.debug.selected_adapter == entry.spec.command,
                            RichText::new(entry.spec.command).size(12.0).monospace(),
                        )
                        .clicked()
                        && entry.spec.uses_stdio()
                    {
                        state.debug.selected_adapter = entry.spec.command.to_owned();
                    }
                    ui.label(RichText::new(format!("({label})")).size(11.0).color(color));
                });
            }
        }

        // Threads / Stack / Variables display
        if !state.debug.threads.is_empty() || !state.debug.stack_frames.is_empty() {
            ui.add_space(10.0);
            ui.label(RichText::new("CALL STACK").size(10.5).strong().color(p.muted_fg));
            for frame in &state.debug.stack_frames {
                let selected = state.debug.selected_frame == Some(frame.id);
                let label = format!(
                    "{} {}:{}",
                    frame.name,
                    frame
                        .source_path
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    frame.line
                );
                if ui
                    .selectable_label(selected, RichText::new(label).size(11.5).monospace())
                    .clicked()
                {
                    state.debug.selected_frame = Some(frame.id);
                    state.dap_host.request_scopes(frame.id);
                }
            }

            if !state.debug.scopes.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new("VARIABLES").size(10.5).strong().color(p.muted_fg));
                for scope in &state.debug.scopes {
                    ui.label(
                        RichText::new(format!("▸ {}", scope.name))
                            .size(11.5)
                            .strong()
                            .color(p.side_bar_fg),
                    );
                    if let Some(vars) = state.debug.variables.get(&scope.variables_reference) {
                        for var in vars {
                            let kind_suffix =
                                var.kind.as_ref().map(|k| format!(" : {k}")).unwrap_or_default();
                            ui.label(
                                RichText::new(format!(
                                    "  {} = {}{}",
                                    var.name, var.value, kind_suffix
                                ))
                                .size(11.0)
                                .monospace()
                                .color(p.muted_fg),
                            );
                        }
                    }
                }
            }
        }

        ui.add_space(10.0);
        ui.label(RichText::new("BREAKPOINTS").size(10.5).strong().color(p.muted_fg));
        let mut bp_count = 0;
        for tab in &state.tabs {
            if let crate::state::TabContent::Editor(doc) = &tab.content {
                for &line in &doc.breakpoints {
                    bp_count += 1;
                    ui.label(
                        RichText::new(format!("{} : {}", doc.display_name(), line + 1))
                            .size(11.5)
                            .monospace(),
                    );
                }
            }
        }
        if bp_count == 0 {
            ui.label(
                RichText::new("Click the editor gutter to toggle breakpoints.")
                    .size(11.5)
                    .color(p.muted_fg),
            );
        }
    });
}

fn show_extensions(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let mut refresh = false;
    header_bar(ui, &p, "EXTENSIONS", |ui| {
        if ui.small_button("R").on_hover_text("Rescan Extensions").clicked() {
            refresh = true;
        }
    });

    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.extensions_query)
                    .hint_text("Search discovered extensions")
                    .desired_width(f32::INFINITY),
            );
            if ui
                .checkbox(&mut state.include_vscode_extensions, "Inspect ~/.vscode/extensions (read-only)")
                .changed()
            {
                refresh = true;
            }
            ui.label(
                RichText::new("Note: VSRustium reads declarative package.json manifests (themes/languages/commands); JS extension host is not included.")
                    .size(10.5)
                    .color(p.muted_fg),
            );
        });

    if refresh {
        state.refresh_extensions();
    }

    let query = state.extensions_query.clone();
    let matches: Vec<_> = state.extensions.search(&query).into_iter().cloned().collect();

    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if matches.is_empty() {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
                ui.label(
                    RichText::new("No extensions found in registry.").size(12.0).color(p.muted_fg),
                );
            });
            return;
        }
        for ext in matches {
            let selected = state.extensions_selected_id.as_deref() == Some(ext.id.as_str());
            let source_tag = match ext.source {
                ExtensionSource::VsRustium => "native",
                ExtensionSource::VsCodeReadOnly => "vscode",
            };
            let title =
                format!("{}  v{} [{}]", ext.manifest.title(), ext.manifest.version, source_tag);
            if ui.selectable_label(selected, RichText::new(title).size(12.0).strong()).clicked() {
                state.extensions_selected_id = Some(ext.id.clone());
            }
            if selected {
                egui::Frame::new().inner_margin(egui::Margin::symmetric(14, 2)).show(ui, |ui| {
                    if !ext.manifest.description.is_empty() {
                        ui.label(
                            RichText::new(&ext.manifest.description).size(11.0).color(p.muted_fg),
                        );
                    }
                    let c = &ext.manifest.contributes;
                    ui.label(
                        RichText::new(format!(
                            "themes: {} | langs: {} | commands: {} | grammars: {}",
                            c.themes.len(),
                            c.languages.len(),
                            c.commands.len(),
                            c.grammars.len()
                        ))
                        .size(10.5)
                        .color(p.muted_fg),
                    );
                });
            }
        }
    });
}

#[cfg(test)]
mod explorer_tests {
    use super::*;
    use vsr_workspace::FileTree;

    #[test]
    fn sibling_ranges_match_the_workspace_tree_across_expand_and_collapse() {
        let temp = tempfile::tempdir().expect("create test workspace");
        let root = temp.path();
        for dir in ["one/sub", "two", "three"] {
            std::fs::create_dir_all(root.join(dir)).expect("create folder");
        }
        for file in ["one/sub/nested", "one/test", "two/file", "aaa", "bbb"] {
            std::fs::write(root.join(file), "data").expect("write fixture");
        }
        let mut tree = FileTree::new(root, &[]).expect("create tree");
        for name in ["one", "one/sub", "two", "three", "one", "two"] {
            tree.toggle_expand(&root.join(name)).expect("toggle");
            let mut rows = TreeRows::default();
            rows.append(&tree.root().children, 0);
            let visible = tree.visible_rows();
            assert_eq!(rows.len, visible.len());
            for (idx, expected) in visible.iter().enumerate() {
                let (depth, node) = rows.row(idx);
                assert_eq!(depth, expected.depth);
                assert_eq!(node.path, expected.path);
            }
        }
        let mut expanded = vec![];
        collect_expanded(tree.root(), &mut expanded);
        assert!(expanded.contains(&root.join("one/sub")));
    }

    #[test]
    fn sidebar_width_is_stable_and_folder_actions_do_not_toggle_the_root() {
        let temp = tempfile::tempdir().expect("create workspace");
        let root = temp.path();
        let dir = root.join("dir");
        std::fs::create_dir(&dir).expect("create subdirectory");
        let mut app = VsrAppState::new(None, crate::LogBuffer::default()).expect("app");
        app.workspace_root = Some(root.to_owned());
        app.file_tree = Some(FileTree::new(root, &[]).expect("create tree"));
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let frame = |app: &mut VsrAppState, events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 600.0))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                let panel = egui::SidePanel::left("sidebar")
                    .frame(egui::Frame::NONE)
                    .default_width(260.0)
                    .show(ctx, |ui| show(app, ui));
                assert_eq!(panel.response.rect.width(), 260.0);
            });
        };
        let click = |app: &mut VsrAppState, x, y| {
            let pos = pos2(x, y);
            frame(app, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    app,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };
        click(&mut app, 40.0, 46.0);
        click(&mut app, 40.0, 68.0);
        assert!(!app.file_tree.as_ref().expect("tree").root().children[0].expanded);
        click(&mut app, 40.0, 46.0);
        click(&mut app, 40.0, 68.0);
        assert!(app.file_tree.as_ref().expect("tree").root().children[0].expanded);
        click(&mut app, 242.0, 46.0);
        assert!(!app.file_tree.as_ref().expect("tree").root().children[0].expanded);
        click(&mut app, 40.0, 68.0);
        assert!(app.file_tree.as_ref().expect("tree").root().children[0].expanded);
        click(&mut app, 176.0, 46.0);
        assert!(
            matches!(app.overlay, Overlay::CreateEntry {parent_dir, is_dir: false} if parent_dir == dir)
        );
    }
}
