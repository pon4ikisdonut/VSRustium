//! Keyboard navigation uses the same visible rows as the virtualized tree.
use super::{controls, explorer_id, ActivityView, ExplorerView, TreeRows, VsrAppState};
use egui::{Context, Event, Key};
use std::path::{Path, PathBuf};
use vsr_workspace::{FileNode, FileTree};

mod sections;
pub(super) mod style;
pub(super) use sections::Part;

#[cfg(test)]
mod tests;

// Rows come and go on scroll. Keep a single focus owner for the entire tree,
// just like the editor, without giving egui a button to activate on Enter.
// Expire it if this workspace's tree was hidden for a pass.
#[derive(Clone, Copy)]
struct Focus {
    pass: u64,
    menu: bool,
    part: Part,
}

fn remember(state: &VsrAppState, ctx: &Context, menu: bool, part: Part) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(explorer_id(state), Focus { pass, menu, part }));
}

pub(super) fn release_explorer(state: &VsrAppState, ctx: &Context) {
    ctx.data_mut(|d| d.remove::<Focus>(explorer_id(state)));
}

pub(crate) fn pause_explorer(state: &VsrAppState, ctx: &Context) {
    if let Some(owner) = focus(state, ctx) {
        remember(state, ctx, true, owner.part);
    }
}

pub(crate) fn explorer_focused(state: &VsrAppState, ctx: &Context) -> bool {
    focus(state, ctx).is_some_and(|focus| !focus.menu && focus.part == Part::Tree)
}

fn focus(state: &VsrAppState, ctx: &Context) -> Option<Focus> {
    owner(state, ctx, false)
}

fn owner(state: &VsrAppState, ctx: &Context, tab: bool) -> Option<Focus> {
    if !state.sidebar_visible
        || state.active_view != ActivityView::Explorer
        || state.editor_focused
        || state.terminal_focused
        || state.debug_console_focused
        || state.find_bar.open
        || state.dragged_tab_id.is_some()
    {
        return None;
    }
    let pass = ctx.cumulative_pass_nr();
    let last = ctx.data(|d| d.get_temp::<Focus>(explorer_id(state)))?;
    if pass.saturating_sub(last.pass) > 1
        || (last.part == Part::Tree && state.file_tree.is_none())
        || !ctx.input(|i| i.focused)
        || ctx.memory(|m| m.any_popup_open())
        || crate::app::modal_input_active(state, ctx)
    {
        return None;
    }
    // Tab can preselect the first egui widget before the sidebar draws.
    // Only reclaim a new traversal, never a dialog or an existing field.
    if let Some(id) = ctx.memory(|m| m.focused()) {
        if !tab
            || last.menu
            || ctx.memory(|m| m.had_focus_last_frame(id))
            || crate::app::editing_text_field(ctx)
        {
            return None;
        }
        ctx.memory_mut(|m| m.surrender_focus(id));
    }
    Some(last)
}

pub(super) fn take_keyboard(state: &mut VsrAppState, ctx: &Context) {
    focus_part(state, ctx, Part::Tree);
}

fn focus_part(state: &mut VsrAppState, ctx: &Context, part: Part) {
    controls::take_keyboard(state);
    state.find_bar.request_focus = false;
    state.find_bar.open = false;
    ctx.memory_mut(|m| m.stop_text_input());
    remember(state, ctx, false, part);
    ctx.request_repaint();
}

pub(crate) fn focus_explorer(state: &mut VsrAppState, ctx: &Context) {
    if crate::app::modal_input_active(state, ctx) {
        return;
    }
    state.sidebar_visible = true;
    state.active_view = ActivityView::Explorer;
    ctx.request_repaint();
    if state.file_tree.is_some() {
        ctx.data_mut(|d| {
            let view = d.get_temp_mut_or_default::<ExplorerView>(explorer_id(state));
            view.collapsed = false;
            view.reveal_selection = true;
        });
        take_keyboard(state, ctx);
    }
}

pub(crate) fn rename_file(state: &mut VsrAppState, ctx: &Context) {
    if crate::app::modal_input_active(state, ctx) || crate::app::editing_text_field(ctx) {
        return;
    }
    // The palette releases keyboard focus before executing a command. Resolve
    // the selected path again, never the active editor or a nearby row.
    let target = super::selected_explorer(state, ctx)
        .filter(|view| {
            view.last_file.as_deref() == state.active_tab_ref().and_then(|t| t.file_path())
        })
        .and_then(|view| {
            let tree = state.file_tree.as_ref()?;
            let rows = TreeRows::new(tree);
            let (depth, entry) = rows.row(view.index(&rows)?);
            let path = entry.path.clone();
            if depth == 0 && tree.root().path.as_os_str().is_empty() {
                Some(super::Overlay::RenameWorkspaceFolder { path })
            } else {
                Some(super::Overlay::RenameEntry { path })
            }
        });
    if let Some(overlay) = target {
        super::open_overlay(state, overlay);
    } else {
        state.toast(vsr_core::NotificationLevel::Info, "Select a file or folder in Explorer.");
    }
}

pub(crate) fn finish_rename(state: &mut VsrAppState, ctx: &Context, from: &Path, to: &Path) {
    let Some(mut view) = super::selected_explorer(state, ctx) else { return };
    if view.selection() != Some(from)
        || state.find_bar.open
        || crate::app::modal_input_active(state, ctx)
    {
        return;
    }
    let Some(tree) = state.file_tree.as_ref() else { return };
    // The active document may have been rebound along with the renamed folder.
    view.last_file = state.active_tab_ref().and_then(|tab| tab.file_path()).map(PathBuf::from);
    if let Some(path) = view.selected_file.as_mut().or(view.selected_dir.as_mut()) {
        *path = to.to_owned();
    }
    if view.current(&TreeRows::new(tree), false).is_some() {
        view.moved_folder = Some(to.to_owned());
    }
    ctx.data_mut(|d| d.insert_temp(explorer_id(state), view));
    take_keyboard(state, ctx);
}

// OrderedInput has already offered bindings and chord prefixes to the user.
// Keep the remaining presses in order, even when several share an OS batch.
pub(super) fn keys(state: &mut VsrAppState, ui: &egui::Ui, view: &mut ExplorerView) -> Vec<Key> {
    let ctx = ui.ctx();
    let mut keys = Vec::new();
    // Keep focus while dragging the tree's scrollbar. Secondary presses
    // belong to context menus even when they are over the selected row.
    let (pressed, primary) = ui.input(|i| (i.pointer.any_pressed(), i.pointer.primary_pressed()));
    let tab = !pressed && ui.input(|i| i.events.iter().any(sections::tab));
    let Some(owner) = owner(state, ctx, tab) else {
        release_explorer(state, ctx);
        return keys;
    };
    if owner.menu {
        // The title bar renewed the pause this pass if its menu is still open.
        // On cancellation resume only the former owner. The entire closing
        // batch (e.g. Up followed by Escape) still belongs to the menu.
        if ui.input(|i| {
            i.key_pressed(Key::Escape) && !i.pointer.any_down() && !i.pointer.any_released()
        }) {
            remember(state, ctx, false, owner.part);
            ctx.request_repaint();
        } else if owner.pass != ctx.cumulative_pass_nr() {
            release_explorer(state, ctx);
        }
        return keys;
    }
    if pressed && (!primary || owner.part != Part::Tree || !ui.rect_contains_pointer(ui.max_rect()))
    {
        release_explorer(state, ctx);
        return keys;
    }
    let mut part = owner.part;
    let mut space = false;
    let mut escape = false;
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            if std::mem::take(&mut space) && matches!(event, Event::Text(text) if text == " ") {
                return false;
            }
            if sections::tab(event) {
                let reverse = matches!(event, Event::Key { modifiers, .. } if modifiers.shift);
                part = part.next(view, reverse, state.file_tree.is_some());
                return false;
            }
            let Event::Key { key, pressed: true, modifiers, .. } = event else { return true };
            if !modifiers.is_none() {
                return true;
            }
            if *key == Key::Escape {
                escape = true;
                return false;
            }
            if part != Part::Tree {
                space = *key == Key::Space;
                return !part.handle(view, *key);
            }
            if matches!(
                key,
                Key::ArrowUp
                    | Key::ArrowDown
                    | Key::ArrowLeft
                    | Key::ArrowRight
                    | Key::Home
                    | Key::End
                    | Key::Enter
            ) {
                keys.push(*key);
                return false;
            }
            true
        });
    });
    if escape {
        release_explorer(state, ctx);
        state.editor_focused = state.active_doc().is_some();
        ctx.request_repaint();
    } else {
        if part == Part::Tree && part != owner.part {
            view.reveal_selection = true;
        }
        remember(state, ctx, false, part);
    }
    keys
}

impl<'a> TreeRows<'a> {
    pub(super) fn new(tree: &'a FileTree) -> Self {
        let mut rows = Self::default();
        rows.append(&tree.root().children, 0);
        rows
    }

    pub(super) fn index(&self, path: &Path) -> Option<usize> {
        self.slices.iter().find_map(|(start, _, nodes)| {
            nodes.iter().position(|node| node.path == path).map(|pos| start + pos)
        })
    }

    pub(super) fn parent(&self, index: usize) -> Option<usize> {
        self.parents[self.slices.partition_point(|(start, _, _)| *start <= index) - 1]
    }
}

pub(super) enum Action {
    Select(usize),
    Toggle(PathBuf),
    Open(PathBuf),
}

impl ExplorerView {
    pub(super) fn selection(&self) -> Option<&Path> {
        self.selected_file.as_deref().or(self.selected_dir.as_deref())
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected_file = None;
        self.selected_dir = None;
    }

    pub(super) fn select(&mut self, index: usize, node: &FileNode) {
        self.row_hint = index;
        self.selected_file = (!node.is_dir).then(|| node.path.clone());
        self.selected_dir = node.is_dir.then(|| node.path.clone());
    }

    // The hint avoids a scan on each arrow press in a large, flat directory.
    // An index alone cannot survive a refresh, a reorder, or a root removal.
    fn index(&self, rows: &TreeRows<'_>) -> Option<usize> {
        let path = self.selection()?;
        let index = if self.row_hint < rows.len && rows.row(self.row_hint).1.path == path {
            self.row_hint
        } else {
            rows.index(path)?
        };
        (rows.row(index).1.is_dir == self.selected_dir.is_some()).then_some(index)
    }

    pub(super) fn folder(&self, tree: &FileTree) -> Option<&Path> {
        self.selection()?;
        self.index(&TreeRows::new(tree))?;
        self.selected_dir.as_deref().or_else(|| self.selected_file.as_deref()?.parent())
    }

    pub(super) fn current(&mut self, rows: &TreeRows<'_>, focus: bool) -> Option<usize> {
        if let Some(index) = self.index(rows) {
            self.row_hint = index;
            return Some(index);
        }
        self.clear_selection();
        if !focus || rows.len == 0 {
            return None;
        }
        let index = self.last_file.as_deref().and_then(|path| rows.index(path)).unwrap_or(0);
        self.select(index, rows.row(index).1);
        Some(index)
    }

    pub(super) fn step(&mut self, rows: &TreeRows<'_>, key: Key) -> Option<Action> {
        if rows.len == 0 {
            self.clear_selection();
            return None;
        }
        let index = self.current(rows, false);
        let last = rows.len - 1;
        match key {
            Key::Home => return Some(Action::Select(0)),
            Key::End => return Some(Action::Select(last)),
            Key::ArrowUp => return Some(Action::Select(index.unwrap_or(0).saturating_sub(1))),
            Key::ArrowDown => return Some(Action::Select(index.map_or(0, |i| (i + 1).min(last)))),
            _ => {}
        }
        // Never activate a replacement for a row that just disappeared.
        let index = index?;
        let (_, node) = rows.row(index);
        Some(match key {
            Key::ArrowLeft if node.is_dir && node.expanded => Action::Toggle(node.path.clone()),
            Key::ArrowLeft => Action::Select(rows.parent(index)?),
            Key::ArrowRight if node.is_dir && !node.expanded => Action::Toggle(node.path.clone()),
            Key::ArrowRight if node.expanded && !node.children.is_empty() => {
                Action::Select(index + 1)
            }
            Key::Enter if node.is_dir => Action::Toggle(node.path.clone()),
            Key::Enter => Action::Open(node.path.clone()),
            _ => return None,
        })
    }
}
