//! Ctrl+Tab previews a frozen order. Only releasing Ctrl changes the editor.
use super::{editing_text_field, modal_input_active, VsrApp, VsrAppState};
use crate::ui::review;
use egui::{pos2, vec2, Color32, Context, Event, FontId, Key, Painter, Rect};
use std::path::Path;
use std::time::Duration;

#[cfg(test)]
mod tests;

pub(crate) const PREVIOUS: &str = "workbench.action.quickOpenPreviousRecentlyUsedEditor";
pub(crate) const LEAST: &str = "workbench.action.quickOpenLeastRecentlyUsedEditor";

pub(super) fn command(id: &str) -> bool {
    matches!(id, PREVIOUS | LEAST)
}

pub(super) fn is_tab(event: &Event) -> bool {
    matches!(event, Event::Key { key: Key::Tab, pressed: true, modifiers, .. }
        if modifiers.ctrl && !modifiers.mac_cmd && !modifiers.alt)
}

#[derive(Default)]
pub(crate) struct History {
    order: Vec<u64>,
    selected: Option<usize>,
}

impl History {
    pub(crate) fn cancel(&mut self) {
        self.selected = None;
    }

    pub(crate) fn closed(&mut self, id: u64) {
        self.cancel();
        self.order.retain(|&tab| tab != id);
    }

    pub(crate) fn visit(&mut self, id: u64) {
        self.closed(id);
        self.order.insert(0, id);
    }
}

pub(super) fn step(state: &mut VsrAppState, command: &str) {
    let Some(active) = state.active_tab else { return };
    let history = &mut state.mru;
    // Session restoration may choose the active editor after opening its tabs.
    if history.order.first() != Some(&active) {
        history.visit(active);
    }
    let count = history.order.len();
    if count < 2 {
        return;
    }
    let index = history.selected.unwrap_or_default();
    history.selected =
        Some(if command == LEAST { (index + count - 1) % count } else { (index + 1) % count });
}

fn commit(state: &mut VsrAppState, ctx: &Context) {
    let Some(index) = state.mru.selected.take() else { return };
    let id = state.mru.order[index];
    if state.active_tab != Some(id) && state.tabs.iter().any(|t| t.id == id) {
        ctx.memory_mut(|m| m.stop_text_input());
        state.select_tab(id);
    }
}

// Invoked directly from the palette or a different user-assigned chord.
pub(crate) fn select(state: &mut VsrAppState, ctx: &Context, command: &str) {
    step(state, command);
    commit(state, ctx);
}

impl VsrApp {
    pub(super) fn widget_owns_tab(&self, ctx: &Context) -> bool {
        let state = &self.state;
        state.find_bar.open
            || state.terminal_focused
            || state.debug_console_focused
            || state.dragged_tab_id.is_some()
            || modal_input_active(state, ctx)
            || editing_text_field(ctx)
            || ctx.memory(|m| m.any_popup_open())
    }

    pub(super) fn can_switch(&self, ctx: &Context) -> bool {
        !self.input.closing()
            && !self.state.should_quit
            && !self.widget_owns_tab(ctx)
            && ctx.input(|i| {
                i.focused
                    && !i.viewport().close_requested()
                    && !i.events.contains(&Event::WindowFocused(false))
            })
    }

    pub(super) fn begin_switch(&mut self, ctx: &Context) {
        if self.state.mru.selected.is_none() {
            return;
        }
        if !self.can_switch(ctx) || ctx.input(|i| i.pointer.any_pressed()) {
            self.state.mru.cancel();
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.state.mru.cancel();
            ctx.input_mut(|i| {
                i.events
                    .retain(|e| !matches!(e, Event::Key { key: Key::Escape, pressed: true, .. }))
            });
            return;
        }
        // A release may arrive with the first keystroke for the next editor.
        // While Ctrl is still down, an unrelated command acts on the original.
        let other = ctx.input(|i| {
            i.events
                .iter()
                .find(|e| {
                    matches!(
                        e,
                        Event::Key { pressed: true, .. }
                            | Event::Text(_)
                            | Event::Paste(_)
                            | Event::Cut
                            | Event::Copy
                            | Event::Ime(_)
                    ) && !is_tab(e)
                })
                .map(|e| match e {
                    Event::Key { modifiers, .. } => modifiers.ctrl,
                    _ => i.modifiers.ctrl,
                })
        });
        match other {
            Some(false) => commit(&mut self.state, ctx),
            Some(true) => self.state.mru.cancel(),
            None => {}
        }
    }

    pub(super) fn finish_switch(&mut self, ctx: &Context) {
        if self.state.mru.selected.is_none() {
            return;
        }
        if !self.can_switch(ctx) {
            self.state.mru.cancel();
        } else if ctx.input(|i| i.modifiers.ctrl) || self.input.more_switch_input() {
            // egui-winit reports modifier changes without a separate Ctrl key.
            ctx.request_repaint_after(Duration::from_millis(32));
        } else {
            commit(&mut self.state, ctx);
        }
    }
}

// Prefer the most specific named folder. An ambiguous workspace alias must
// never make two distinct parents appear identical in the switcher.
fn folder_label(state: &VsrAppState, parent: &Path) -> String {
    if let Some(root) = crate::state::quick_open::tab_root(state, parent) {
        if let Some((_, name)) = state.folders.iter().find(|(path, _)| path == root) {
            if !name.trim().is_empty()
                && !state.folders.iter().any(|(path, alias)| path != root && alias == name)
            {
                let relative = parent.strip_prefix(root).unwrap_or(parent);
                let label = if relative.as_os_str().is_empty() {
                    name.clone()
                } else {
                    format!("{name}/{}", relative.to_string_lossy().replace('\\', "/"))
                };
                return review::text(&label).into_owned();
            }
        }
    }
    let path = parent.to_string_lossy();
    review::text(path.strip_prefix(r"\\?\").unwrap_or(&path)).into_owned()
}

fn header(painter: &Painter, card: Rect, count: String, fg: Color32) {
    let font = FontId::proportional(12.);
    for label in [
        format!("Open editors   {count}     ·     Release Ctrl to switch     ·     Esc to cancel"),
        format!("{count}    ·    Release Ctrl to switch    ·    Esc to cancel"),
        format!("{count}   ·   Release Ctrl   ·   Esc cancels"),
        format!("{count}   ·   Release Ctrl"),
        count,
    ] {
        let text = painter.layout_no_wrap(label, font.clone(), fg);
        if text.size().x <= card.width() - 24. {
            painter.galley(card.min + vec2(12., 17. - text.size().y / 2.), text, fg);
            break;
        }
    }
}

fn fitted(
    painter: &Painter,
    label: String,
    size: f32,
    fg: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(label, FontId::proportional(size), fg);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.));
    painter.layout_job(job)
}

// Paint only a small window around the selection. No focusable widget, tab
// activation, document load or focus-change autosave while cycling.
pub(super) fn show(state: &VsrAppState, ctx: &Context) {
    let Some(selected) = state.mru.selected else { return };
    if modal_input_active(state, ctx) {
        return;
    }
    let tabs = &state.mru.order;
    let p = &state.palette;
    let screen = ctx.screen_rect();
    let row = 28.;
    let width = (screen.width() - 24.).clamp(1., 560.);
    if width < 50. || screen.height() < 70. {
        return;
    }
    let visible = tabs.len().min((((screen.height() - 64.) / row) as usize).clamp(1, 8));
    let start = selected.saturating_sub(visible / 2).min(tabs.len() - visible);
    let card = Rect::from_center_size(screen.center(), vec2(width, 42. + row * visible as f32));
    let painter = ctx
        .layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("editor_switcher"),
        ))
        .with_clip_rect(card);
    painter.rect_filled(card, 6., p.border);
    painter.rect_filled(card.shrink(1.), 5., p.panel_bg);
    header(&painter, card, format!("{} / {}", selected + 1, tabs.len()), p.muted_fg);
    for (offset, id) in tabs[start..start + visible].iter().enumerate() {
        let Some(tab) = state.tabs.iter().find(|tab| tab.id == *id) else { continue };
        let top = card.top() + 33. + row * offset as f32;
        let bounds = Rect::from_min_size(pos2(card.left() + 6., top), vec2(width - 12., row));
        let active = start + offset == selected;
        if active {
            painter.rect_filled(bounds, 3., p.list_active_selection_bg);
        }
        let fg = if active { p.list_active_selection_fg } else { p.foreground };
        let mut label = review::text(&tab.title()).into_owned();
        if tab.is_dirty() {
            label.insert_str(0, "● ");
        }
        let left = bounds.left_center() + vec2(8., 0.);
        let right = bounds.right_center() - vec2(8., 0.);
        let available = right.x - left.x;
        let parent = tab.file_path().and_then(|path| path.parent()).filter(|_| available >= 90.);
        let limit = if parent.is_some() { available * 0.52 } else { available };
        let title = fitted(&painter, label, 13., fg, limit);
        let remaining = available - title.size().x - 12.;
        painter.galley(left - vec2(0., title.size().y / 2.), title, fg);
        if let Some(parent) = parent {
            let color = if active { fg } else { p.muted_fg };
            let path = fitted(&painter, folder_label(state, parent), 12., color, remaining);
            painter.galley(right - vec2(path.size().x, path.size().y / 2.), path, color);
        }
    }
}
