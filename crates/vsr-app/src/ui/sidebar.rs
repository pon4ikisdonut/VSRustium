//! Primary Side Bar views: Explorer, Search, Source Control, Run & Debug, Extensions.

use std::collections::BTreeMap;
use std::path::PathBuf;

use egui::{pos2, vec2, Align, Layout, Rect, RichText, ScrollArea, Sense, Stroke, Ui};
use vsr_core::NotificationLevel;
use vsr_git::GitFileChange;

use crate::actions::{
    copy_to_clipboard, execute_command, open_overlay, spawn_git_diff, spawn_git_op, GitOp,
};
use crate::multi::FolderMove;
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
        ActivityView::Testing => crate::testing::sidebar(state, &mut body),
        ActivityView::Extensions => show_extensions(state, &mut body),
        ActivityView::ExtensionViews => crate::host::trees::show(state, &mut body),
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
    sticky: Option<bool>,
    hide_outline: bool,
    hide_timeline: bool,
    outline: bool,
    timeline: bool,
    last_file: Option<PathBuf>,
    selected_dir: Option<PathBuf>,
    selected_file: Option<PathBuf>,
    row_hint: usize,
    reveal_selection: bool,
    moved_folder: Option<PathBuf>,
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
        egui::Label::new(
            RichText::new(title).font(crate::fonts::ui_bold(ui, 11.0)).color(p.side_bar_fg),
        )
        .truncate()
        .sense(Sense::hover())
        .selectable(false),
    );
    (rect, resp.clicked())
}

fn explorer_id(state: &VsrAppState) -> egui::Id {
    egui::Id::new(("explorer", state.workspace_id()))
}

fn selected_explorer(state: &VsrAppState, ctx: &egui::Context) -> Option<ExplorerView> {
    if state.sidebar_visible
        && state.active_view == ActivityView::Explorer
        && !state.editor_focused
        && !state.terminal_focused
        && !state.debug_console_focused
    {
        ctx.data(|d| d.get_temp::<ExplorerView>(explorer_id(state)))
            .filter(|view| !view.collapsed && view.selection().is_some())
    } else {
        None
    }
}

pub(crate) fn find_in_folder(state: &mut VsrAppState, ctx: &egui::Context) {
    let active = state.active_tab_ref().and_then(|tab| tab.file_path());
    let selected = selected_explorer(state, ctx)
        .filter(|view| view.last_file.as_deref() == active)
        .and_then(|view| view.folder(state.file_tree.as_ref()?).map(PathBuf::from));
    let Some(dir) = selected.or_else(|| active?.parent().map(PathBuf::from)) else {
        state.toast(
            NotificationLevel::Info,
            "Select a folder in Explorer or open a workspace file.",
        );
        return;
    };
    search::in_folder(state, ctx, dir);
}

fn show_explorer(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let id = explorer_id(state);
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
                let pinned = view.sticky.unwrap_or_else(|| sticky_enabled(&state.settings));
                if ui.selectable_label(pinned, "Sticky Scroll").clicked() {
                    view.sticky = Some(!pinned);
                }
                ui.separator();
                if ui.button("Open Folder…").clicked() {
                    execute_command(state, ui.ctx(), "workbench.action.files.openFolder");
                }
            },
        );
    });

    let root = state.workspace_root.clone();
    let mut title = if let Some(file) = &state.workspace_file {
        file.file_stem().unwrap_or_default().to_string_lossy().to_uppercase()
    } else if state.folders.len() > 1 {
        "UNTITLED (WORKSPACE)".into()
    } else {
        root.as_deref()
            .map(|dir| dir.file_name().unwrap_or(dir.as_os_str()).to_string_lossy().to_uppercase())
            .unwrap_or_else(|| "NO FOLDER OPENED".into())
    };
    if state.workspace_folders_changed() {
        title.push_str(" •");
    }
    let active = state.active_tab_ref().and_then(|tab| tab.file_path());
    let changed = active != view.last_file.as_deref();
    if changed {
        view.last_file = active.map(PathBuf::from);
        view.clear_selection();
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
            view.clear_selection();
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
                let parent = state
                    .file_tree
                    .as_ref()
                    .filter(|_| !state.editor_focused)
                    .and_then(|tree| view.folder(tree))
                    .or_else(|| view.last_file.as_deref()?.parent())
                    .filter(|path| {
                        (path.starts_with(dir)
                            || state.folders.iter().any(|(folder, _)| path.starts_with(folder)))
                            && path.is_dir()
                    })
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

fn sticky_enabled(settings: &vsr_config::Settings) -> bool {
    settings
        .extra
        .get("workbench.tree.enableStickyScroll")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

/// Keep contiguous siblings together, so even a directory with 100,000 files
/// needs just one slice. Only expanded folders split a run of sibling rows.
#[derive(Default)]
struct TreeRows<'a> {
    slices: Vec<(usize, usize, &'a [vsr_workspace::FileNode])>,
    // One parent index per slice, regardless of the number of files in that slice.
    parents: Vec<Option<usize>>,
    len: usize,
}

impl<'a> TreeRows<'a> {
    fn append(&mut self, children: &'a [vsr_workspace::FileNode], depth: usize) {
        self.append_in(children, depth, None);
    }

    fn append_in(
        &mut self,
        children: &'a [vsr_workspace::FileNode],
        depth: usize,
        parent: Option<usize>,
    ) {
        let mut start = 0;
        for (index, dir) in children.iter().take_while(|node| node.is_dir).enumerate() {
            if dir.expanded && !dir.children.is_empty() {
                let siblings = &children[start..=index];
                self.slices.push((self.len, depth, siblings));
                self.parents.push(parent);
                self.len += siblings.len();
                self.append_in(&dir.children, depth + 1, Some(self.len - 1));
                start = index + 1;
            }
        }
        if start < children.len() {
            self.slices.push((self.len, depth, &children[start..]));
            self.parents.push(parent);
            self.len += children.len() - start;
        }
    }

    fn row(&self, index: usize) -> (usize, &'a vsr_workspace::FileNode) {
        let i = self.slices.partition_point(|(start, _, _)| *start <= index);
        let (start, depth, nodes) = self.slices[i - 1];
        (depth, &nodes[index - start])
    }

    /// Walk from the first visible entry to its ancestors without scanning its siblings.
    fn pinned(&self, mut first: usize, limit: usize) -> Vec<usize> {
        let mut result = Vec::new();
        if first >= self.len {
            return result;
        }
        while result.len() < limit {
            let Some(parent) = self.parent(first) else { break };
            result.push(parent);
            first = parent;
        }
        result.reverse();
        result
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
    let keys = explorer::keys(state, ui);
    let focused = explorer_focused(state, ui.ctx());
    let focus = std::mem::take(&mut view.reveal_selection);
    let reveal = reveal || (focus && view.selection().is_none());
    let Some(tree) = state.file_tree.as_mut() else { return };
    let active = view.last_file.as_deref();
    let root = active
        .and_then(|path| state.folders.iter().find(|(f, _)| path.starts_with(f)))
        .map_or(root, |(f, _)| f.as_path());
    let mut remove = None;
    let mut reorder = None;
    let multi = tree.root().path.as_os_str().is_empty();
    if let Some(path) = active.filter(|path| reveal && path.starts_with(root)) {
        if multi {
            let _ = tree.expand(root);
        }
        let parents = path.ancestors().skip(1).take_while(|dir| *dir != root).collect::<Vec<_>>();
        for dir in parents.into_iter().rev() {
            if !matches!(tree.expand(dir), Ok(true)) {
                break;
            }
        }
    }

    let mut rows = TreeRows::new(tree);
    let mut open_file = None;
    let mut folder_error = None;
    let previous = view.row_hint;
    let mut destination = if focus || focused {
        view.current(&rows, focus).filter(|index| focus || *index != previous)
    } else {
        None
    };
    for key in keys {
        match view.step(&rows, key) {
            Some(explorer::Action::Select(index)) => {
                view.select(index, rows.row(index).1);
                destination = Some(index);
            }
            Some(explorer::Action::Toggle(dir)) => {
                if let Err(error) = tree.toggle_expand(&dir) {
                    folder_error = Some(error);
                }
                rows = TreeRows::new(tree);
                destination = view.current(&rows, false);
                if folder_error.is_some() {
                    break;
                }
            }
            Some(explorer::Action::Open(path)) => {
                open_file = Some(path);
                break;
            }
            None => {}
        }
    }
    let pin_limit = if view.sticky.unwrap_or_else(|| sticky_enabled(&state.settings)) {
        ((ui.available_height() / (4.0 * ROW)) as usize).min(5)
    } else {
        0
    };
    let mut scroll = ScrollArea::vertical().id_salt(root).auto_shrink([false, false]);
    let moved = view.moved_folder.take();
    let active = view.last_file.as_deref();
    let target =
        moved.as_deref().or_else(|| active.filter(|path| reveal && path.starts_with(root)));
    if let Some(index) = destination.or_else(|| rows.index(target?)) {
        let y = index as f32 * ROW;
        let height = ui.available_height();
        let id = ui.make_persistent_id(egui::Id::new(root));
        let offset = egui::scroll_area::State::load(ui.ctx(), id).unwrap_or_default().offset.y;
        if y < offset + pin_limit as f32 * ROW || y + ROW > offset + height {
            scroll =
                scroll.vertical_scroll_offset((y - (height * 0.5 / ROW).floor() * ROW).max(0.0));
        }
    }
    let mut toggle_dir = None;
    let mut clicked_folder = None;
    let mut find_folder = None;
    let mut next_overlay = None;
    let p = &state.palette;
    let guides = ui.rect_contains_pointer(ui.available_rect_before_wrap());
    let ctx = ui.ctx().clone();
    let mut reveal_parent = None;
    let output = scroll.show_rows(ui, ROW, rows.len, |ui, range| {
        let clip = ui.clip_rect();
        let hidden = ((clip.top() - ui.cursor().top()).max(0.0) / ROW).floor() as usize;
        let pinned = rows.pinned(range.start + hidden, pin_limit);
        let end = clip.top() + pinned.len() as f32 * ROW;
        let body = Rect::from_min_max(pos2(clip.left(), end), clip.max);
        let header = pinned.iter().copied().enumerate().map(|(order, idx)| (idx, Some(order)));
        for (idx, slot) in range.map(|idx| (idx, None)).chain(header) {
            let (depth, row) = rows.row(idx);
            let (rect, hit) = if let Some(order) = slot {
                let top = clip.top() + order as f32 * ROW;
                let rect = Rect::from_min_size(
                    pos2(ui.max_rect().left(), top),
                    vec2(ui.available_width(), ROW),
                );
                (rect, rect.intersect(clip))
            } else {
                let (_, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
                (rect, rect.intersect(body))
            };
            if !hit.is_positive() {
                continue;
            }
            let resp = ui.interact(hit, ui.id().with(&row.path), Sense::click());
            let selection = if focused {
                view.selection()
            } else if state.editor_focused {
                active
            } else {
                view.selection().or(active)
            };
            let selected = selection == Some(row.path.as_path());
            let painter = &ui.painter_at(hit);
            if slot.is_some() {
                painter.rect_filled(rect, 0, p.side_bar_bg);
            }
            if selected {
                let color =
                    if state.editor_focused { p.list_hover_bg } else { p.list_active_selection_bg };
                painter.rect_filled(rect, 0, color);
                if focused {
                    painter.rect_stroke(rect, 0, (1., p.focus_border), egui::StrokeKind::Inside);
                }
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
            } else if p.file_icons.visible() {
                p.file_icons.paint(painter, pos2(x + 16.0, cy), &row.path, 16.0, p.side_bar_fg);
                x + 28.0
            } else {
                x + 10.0
            };

            let git = state.git.badge(&row.path, row.is_dir);
            let badge = git.map(|label| decoration_color(p, label));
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
            if let Some(status) = git.filter(|_| !row.is_dir) {
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    status,
                    egui::FontId::proportional(12.0),
                    badge.unwrap_or(p.side_bar_fg),
                );
            } else if let Some(color) = badge {
                painter.circle_filled(center, 3.5, color);
            }
            if resp.clicked() {
                if row.is_dir {
                    clicked_folder = Some(idx);
                }
                if slot.is_some() && resp.interact_pointer_pos().is_some_and(|pos| pos.x > x + 9.0)
                {
                    reveal_parent = Some(idx);
                } else if row.is_dir {
                    toggle_dir = Some(row.path.clone());
                    if slot.is_some() {
                        reveal_parent = Some(idx);
                    }
                } else {
                    open_file = Some(row.path.clone());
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
                    if ui.button("Find in Folder…").clicked() {
                        find_folder = Some(row.path.clone());
                        ui.close_menu();
                    }
                    ui.separator();
                }
                if multi && depth == 0 {
                    if ui.button("Rename Workspace Folder…").clicked() {
                        next_overlay =
                            Some(Overlay::RenameWorkspaceFolder { path: row.path.clone() });
                        ui.close_menu();
                    }
                    if state.folders.len() > 1 {
                        let index = state.folders.iter().position(|(path, _)| path == &row.path);
                        for (title, direction) in [
                            ("Move Folder Up", FolderMove::Up),
                            ("Move Folder Down", FolderMove::Down),
                            ("Move Folder to Top", FolderMove::First),
                            ("Move Folder to Bottom", FolderMove::Last),
                        ] {
                            let enabled = index
                                .and_then(|i| direction.destination(i, state.folders.len()))
                                .is_some();
                            if ui.add_enabled(enabled, egui::Button::new(title)).clicked() {
                                reorder = Some((row.path.clone(), direction));
                                ui.close_menu();
                            }
                        }
                    }
                    if state.folders.len() > 1
                        && ui.button("Remove Folder from Workspace").clicked()
                    {
                        remove = Some(row.path.clone());
                        ui.close_menu();
                    }
                    if ui.button("Copy Path").clicked() {
                        copy_to_clipboard(&ctx, &row.path.to_string_lossy());
                        ui.close_menu();
                    }
                    return;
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
                let base = state
                    .folders
                    .iter()
                    .find(|(dir, _)| row.path.starts_with(dir))
                    .map_or(root, |(dir, _)| dir.as_path());
                if let Ok(rel) = row.path.strip_prefix(base) {
                    if ui.button("Copy Relative Path").clicked() {
                        copy_to_clipboard(&ctx, &rel.to_string_lossy());
                        ui.close_menu();
                    }
                }
            });

            if slot.is_some() {
                // The full path tooltip can cover a pinned row at the top of a narrow pane.
                resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            } else {
                resp.on_hover_ui(|ui| {
                    // The initial tooltip area uses a provisional height. In
                    // short windows it can overlap the row and consume the
                    // next mouse press. Place it using its measured size now.
                    if ui.is_sizing_pass() {
                        ui.ctx().request_discard("Measure Explorer path tooltip");
                    }
                    ui.label(crate::ui::review::text(&row.path.to_string_lossy()).as_ref());
                });
            }
        }
        if !pinned.is_empty() {
            ui.painter().hline(clip.x_range(), end - 0.5, Stroke::new(1.0_f32, p.side_bar_border));
        }
    });
    if let Some(index) = reveal_parent {
        let mut current = output.state;
        current.offset.y = index.saturating_sub(pin_limit) as f32 * ROW;
        current.store(ui.ctx(), output.id);
        ui.ctx().request_repaint();
    }
    if let Some(index) = clicked_folder {
        view.select(index, rows.row(index).1);
    }
    if let Some(dir) = toggle_dir {
        if let Err(error) = tree.toggle_expand(&dir) {
            folder_error = Some(error);
        }
    }
    if clicked_folder.is_some() {
        explorer::take_keyboard(state, &ctx);
    }
    if let Some(error) = folder_error {
        state.toast(NotificationLevel::Error, format!("Could not open folder: {error}"));
    }
    if let Some(dir) = find_folder {
        search::in_folder(state, &ctx, dir);
    } else if let Some((path, direction)) = reorder {
        match state.move_workspace_folder(&path, direction) {
            Ok(()) => {
                view.moved_folder = Some(path);
                ui.ctx().request_repaint();
            }
            Err(error) => state.toast(NotificationLevel::Error, error.to_string()),
        }
    } else if let Some(path) = remove {
        state.remove_folder(&path);
    }
    if let Some(path) = open_file {
        if state.open_file(&path).is_some() {
            view.clear_selection();
            release_explorer(state, &ctx);
        }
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
    key: Option<egui::Id>,
) -> egui::Response {
    let (auto, rect) = ui.allocate_space(vec2(ui.available_width(), ROW));
    let resp = ui.interact(rect, key.unwrap_or(auto), Sense::click());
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

pub(super) type OutlineRows =
    std::sync::OnceLock<Result<Vec<(usize, vsr_lsp::LspDocumentSymbol)>, String>>;
type OutlineCache = (egui::Id, std::sync::Weak<vsr_lsp::LspClient>, std::sync::Weak<OutlineRows>);

fn outline_key(
    doc: &vsr_editor::EditorDocument,
    client: &std::sync::Arc<vsr_lsp::LspClient>,
) -> egui::Id {
    egui::Id::new((
        doc.id,
        doc.version,
        doc.language,
        &doc.path,
        doc.has_journal(),
        std::sync::Arc::as_ptr(client),
    ))
}

// Breadcrumbs can observe an existing Outline. Looking it up cannot start
// a server, keep a superseded request alive, or send a symbol request.
pub(super) fn cached_outline(
    state: &VsrAppState,
    ui: &Ui,
    doc: &vsr_editor::EditorDocument,
) -> Option<std::sync::Arc<OutlineRows>> {
    let (key, owner, data) =
        ui.data(|d| d.get_temp::<OutlineCache>(egui::Id::new("cached-outline")))?;
    let client = state.lsp_host.document_client(doc.path.as_deref()?, doc.language)?;
    if doc.has_journal()
        || client.status() != vsr_lsp::LspStatus::Ready
        || !std::sync::Arc::ptr_eq(&client, &owner.upgrade()?)
        || key != outline_key(doc, &client)
    {
        return None;
    }
    data.upgrade()
}

fn show_outline(state: &mut VsrAppState, ui: &mut Ui) {
    let Some(doc) = state.active_doc() else {
        return panel_message(ui, "Open a file to see its symbols.");
    };
    let Some(path) = doc.path.as_ref() else {
        return panel_message(ui, "Save this file to see its symbols.");
    };
    let Some(client) = state.lsp_host.document_client(path, doc.language) else {
        return panel_message(ui, "No symbol provider is available for this file.");
    };
    let key = outline_key(doc, &client);
    let owner = std::sync::Arc::downgrade(&client);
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
    ui.data_mut(|d| {
        d.insert_temp(
            egui::Id::new("cached-outline"),
            (key, owner, std::sync::Arc::downgrade(&data)),
        )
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
        if panel_row(ui, &state.palette, *depth, glyph, &symbol.name, None).clicked() {
            jump = crate::lsp_host::position_from_lsp(&doc.buffer, symbol.selection_range.start);
        }
    });
    if let Some(pos) = jump {
        let path = path.clone();
        state.terminal_focused = false;
        state.open_file_at(&path, pos.line + 1, pos.character + 1);
    }
}

fn show_timeline(state: &mut VsrAppState, ui: &mut Ui) {
    let Some(path) = state.active_tab_ref().and_then(|tab| tab.file_path()) else {
        return panel_message(ui, "Open a file to see its history.");
    };
    if state.remote.is_mounted() {
        return panel_message(ui, "Timeline requires a local repository.");
    }
    let Some((root, repository)) = state.git.for_path(path) else {
        return panel_message(ui, "This file is outside the workspace repositories.");
    };
    let document = state.active_doc().map(|doc| doc.id);
    let key = egui::Id::new((
        document,
        path,
        root,
        &repository.snapshot.status.head_oid,
        state.git.session().as_ptr(),
        std::sync::Arc::as_ptr(&repository.mutation),
    ));
    let data = panel_data(state, ui, key, || crate::compare_saved::timeline::load(state, path));
    panel_rows(ui, &data, "No commits found for this file.", |ui, commit| {
        let label = format!("{}  {}", &commit.oid()[..7], commit.subject);
        let id = ui.id().with((key, commit.oid()));
        let resp = panel_row(ui, &state.palette, 0, '\u{eafc}', &label, Some(id));
        if crate::app::modal_input_active(state, ui.ctx()) {
            return;
        }
        // Diff tabs have a file path but no active editor buffer.
        let mut compare = document.is_some() && resp.clicked();
        let mut copy = document.is_none() && resp.clicked();
        resp.context_menu(|ui| {
            if document.is_some() && ui.button("Compare with Editor").clicked() {
                compare = true;
                ui.close_menu();
            }
            if ui.button("Copy Commit ID").clicked() {
                copy = true;
                ui.close_menu();
            }
        });
        if compare {
            crate::compare_saved::open_commit(state, ui.ctx(), commit);
        } else if copy {
            copy_to_clipboard(ui.ctx(), commit.oid());
        }
        timeline_tooltip(resp, commit, document.is_some());
    });
}

fn timeline_tooltip(
    resp: egui::Response,
    commit: &crate::compare_saved::timeline::Entry,
    editor: bool,
) {
    let screen = resp.ctx.screen_rect();
    let room = (resp.rect.top() - screen.top()).max(screen.bottom() - resp.rect.bottom());
    if room < 2. * ROW {
        return;
    }
    resp.on_hover_ui(|ui| {
        // The provisional tooltip area can cover the entire pane. Use its
        // measured size before the next press, and never wrap a long subject
        // or filename back over the row in a short window.
        if ui.is_sizing_pass() {
            ui.ctx().request_discard("Measure Timeline tooltip");
        }
        let line = ui
            .text_style_height(&egui::TextStyle::Body)
            .max(ui.text_style_height(&egui::TextStyle::Monospace))
            + ui.spacing().item_spacing.y;
        let rows = ((room - ui.spacing().menu_margin.sum().y - 10.) / line) as usize;
        let action =
            if editor { "Click to compare with editor" } else { "Click to copy commit ID" };
        let hint =
            if editor { "Right-click to copy commit ID" } else { "Open the file to compare" };
        let date = chrono::DateTime::from_timestamp(commit.timestamp, 0)
            .map(|date| date.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M · ").to_string())
            .unwrap_or_default();
        let lines = [
            RichText::new(action),
            RichText::new(hint),
            RichText::new(&commit.subject).strong(),
            RichText::new(format!("{date}{}", commit.author)),
            RichText::new(commit.path()).monospace(),
            RichText::new(commit.oid()).monospace(),
        ];
        for text in lines.into_iter().take(rows) {
            ui.add(egui::Label::new(text).truncate());
        }
    });
}

mod controls;
mod explorer;
pub(super) use controls::confirmation_modal;
use explorer::release_explorer;
pub(crate) use explorer::{
    explorer_focused, finish_rename, focus_explorer, pause_explorer, rename_file,
};
mod debug;
mod extensions;
mod search;
mod source_control;

use debug::show_debug;
use extensions::show_extensions;
pub(crate) use search::focus_search;
use search::show_search;
use source_control::show_source_control;

#[cfg(test)]
mod explorer_tests {
    use super::*;
    use vsr_workspace::FileTree;

    #[test]
    fn timeline_compare_click_opens_the_editor_comparison() -> anyhow::Result<()> {
        use crate::git_roots::stash::tests::{git, setup};
        use std::time::{Duration, Instant};
        let tmp = tempfile::tempdir()?;
        let (mut state, ctx, _, b) = setup(tmp.path())?;
        let tab = state.open_file(&b.join("note.txt")).unwrap();
        state.active_doc_mut().unwrap().insert_text("draft ");
        let head = git(&b, &["rev-parse", "HEAD"]);
        let label = format!("{}  base", &head[..7]);
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(240., 140.))),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| show_timeline(&mut state, ui));
            })
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        let pos = loop {
            let output = frame(vec![]);
            if let Some(pos) = output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            }) {
                break pos;
            }
            assert!(Instant::now() < deadline, "Missing Timeline row");
            std::thread::sleep(Duration::from_millis(10));
        };
        frame(vec![egui::Event::PointerMoved(pos)]);
        assert_ne!(
            ctx.layer_id_at(pos).map(|id| id.order),
            Some(egui::Order::Tooltip),
            "Timeline tooltip intercepted the first press"
        );
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert_eq!(state.overlay, Overlay::CompareSaved { tab_id: tab });
        assert_eq!(state.active_doc().unwrap().to_save_bytes(), b"draft base\n");
        Ok(())
    }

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
    fn sticky_folders_follow_the_visible_file_across_sibling_projects() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let a = root.join("a");
        let b = root.join("b");
        std::fs::create_dir_all(a.join("src/util"))?;
        std::fs::create_dir_all(&b)?;
        for i in 0..80 {
            std::fs::write(a.join(format!("src/util/test_{i:03}")), "")?;
        }
        std::fs::write(b.join("first.txt"), "")?;
        let mut tree =
            FileTree::from_folders(&[(a.clone(), "App".into()), (b.clone(), "Lib".into())], &[])?;
        for dir in [&a, &a.join("src"), &a.join("src/util"), &b] {
            tree.expand(dir)?;
        }
        let mut rows = TreeRows::default();
        rows.append(&tree.root().children, 0);
        assert_eq!(rows.len, 85);
        assert_eq!(rows.parents.len(), rows.slices.len());
        assert_eq!(rows.pinned(65, 5), vec![0, 1, 2]);
        assert_eq!(rows.pinned(65, 2), vec![1, 2]);
        assert!(rows.pinned(65, 0).is_empty());
        assert!(rows.pinned(83, 5).is_empty());
        assert_eq!(rows.pinned(84, 5), vec![83]);
        assert!(rows.pinned(85, 5).is_empty());
        Ok(())
    }

    #[test]
    fn clicking_a_pinned_folder_does_not_open_the_file_beneath_it() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let dir = root.join("src");
        std::fs::create_dir(&dir)?;
        for i in 0..80 {
            std::fs::write(dir.join(format!("test_{i:03}.txt")), "")?;
        }
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join(".config"),
            root.join(".data"),
            root.join(".cache"),
        );
        let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        app.workspace_root = Some(root.clone());
        app.file_tree = Some(FileTree::new(&root, &[])?);
        let mut view =
            ExplorerView { last_file: Some(dir.join("test_060.txt")), ..Default::default() };
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(260., 320.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    explorer_tree(&mut app, ui, &root, &mut view, true);
                });
            });
        };
        let pos = pos2(65., 10.);
        frame(vec![]);
        frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert_eq!(view.selected_dir, Some(dir));
        assert!(app.tabs.is_empty());
        Ok(())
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
