//! One geometry for drawing, resizing and dropping tabs into the two groups.
use crate::state::{split::Layout, VsrAppState};
use egui::{CursorIcon, PointerButton, Pos2, Rect, Sense, Ui};

const GAP: f32 = 5.;

fn panes(area: Rect, layout: Layout) -> Option<([Rect; 2], Rect)> {
    let stacked = layout.stacked;
    if area.width() < if stacked { 160. } else { 320. }
        || area.height() < if stacked { 200. } else { 100. }
    {
        return None;
    }
    let (start, length, min) =
        if stacked { (area.top(), area.height(), 96.) } else { (area.left(), area.width(), 157.) };
    let space = length - GAP;
    let first = (space * f32::from(layout.first) / 1000.).clamp(min, space - min);
    let edge = (start + first).floor();
    let end = edge + GAP;
    Some(if stacked {
        ([area.with_max_y(edge), area.with_min_y(end)], area.with_min_y(edge).with_max_y(end))
    } else {
        ([area.with_max_x(edge), area.with_min_x(end)], area.with_min_x(edge).with_max_x(end))
    })
}

pub(super) fn resize(state: &mut VsrAppState, ui: &Ui, area: Rect) -> Option<[Rect; 2]> {
    let layout = state.split_layout;
    let (mut pair, mut divider) = panes(area, layout)?;
    let stacked = layout.stacked;
    let enabled = state.dragged_tab_id.is_none()
        && !crate::app::modal_input_active(state, ui.ctx())
        && !ui.memory(|m| m.any_popup_open())
        && ui.input(|i| i.focused);
    let mut highlight = false;
    if enabled {
        let response = ui.interact(
            divider,
            ui.id().with(("editor-divider", stacked)),
            Sense::click_and_drag(),
        );
        let primary = PointerButton::Primary;
        // A click-and-drag widget normally waits for a separate movement
        // frame. Capture the press here so a move batched with the release
        // still reports drag_stopped. Leave ordinary clicks at the same size.
        if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
            ui.ctx().set_dragged_id(response.id);
        }
        if response.double_clicked_by(primary) {
            state.split_layout.first = 500;
        } else if (response.dragged_by(primary) || response.drag_stopped_by(primary))
            && ui.input(|i| i.pointer.is_decidedly_dragging())
        {
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                let (offset, length) = if stacked {
                    (pos.y - area.top(), area.height())
                } else {
                    (pos.x - area.left(), area.width())
                };
                let share = (offset - GAP * 0.5) / (length - GAP);
                state.split_layout.first = (share.clamp(0.1, 0.9) * 1000.).round() as u16;
            }
        }
        if state.split_layout != layout {
            (pair, divider) = panes(area, state.split_layout)?;
            ui.ctx().request_repaint();
        }
        highlight = response.hovered() || response.dragged();
        if highlight {
            ui.ctx().set_cursor_icon(if stacked {
                CursorIcon::ResizeVertical
            } else {
                CursorIcon::ResizeHorizontal
            });
        }
        response.on_hover_text("Drag to resize. Double-click to reset.");
    }
    let p = &state.palette;
    ui.painter().rect_filled(divider, 0, p.editor_bg);
    if highlight {
        ui.painter().rect_filled(divider, 0, p.focus_border);
    } else if stacked {
        ui.painter().hline(divider.x_range(), divider.center().y, (1., p.border));
    } else {
        ui.painter().vline(divider.center().x, divider.y_range(), (1., p.border));
    }
    Some(pair)
}

pub(super) fn drop_target(
    area: Rect,
    pos: Pos2,
    split: Option<Layout>,
) -> Option<(bool, Rect, Layout)> {
    if !area.contains(pos) {
        return None;
    }
    // Keep the existing left/right targets at the corners. The middle of
    // the upper/lower edge creates a stacked pair, including in narrow windows.
    let layout = if let Some(layout) = split {
        layout
    } else if area.width() >= 320. && (pos.x - area.center().x).abs() >= area.width() * 0.25 {
        Layout::default()
    } else if (pos.y - area.center().y).abs() >= area.height() * 0.3 {
        Layout { stacked: true, ..Default::default() }
    } else {
        return None;
    };
    let ([first, second], _) = panes(area, layout)?;
    if first.contains(pos) {
        Some((false, first, layout))
    } else if second.contains(pos) {
        Some((true, second, layout))
    } else {
        None
    }
}
