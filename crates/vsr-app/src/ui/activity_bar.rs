//! Workbench view switcher with a fixed 48-point icon rail.

use crate::actions::{execute_command, toggle_activity_from_ui};
use crate::state::activity_bar::Layout;
use crate::state::{ActivityView, VsrAppState};
use crate::ui::icons;
use egui::{pos2, vec2, Align2, FontId, Rect, Sense, Ui};

#[cfg(test)]
mod tests;

pub const ACTIVITY_BAR_WIDTH: f32 = 48.0;

fn icon(view: ActivityView) -> (char, &'static str, &'static str) {
    match view {
        ActivityView::Explorer => ('\u{eaf0}', "Explorer", "Explorer (Ctrl+Shift+E)"),
        ActivityView::Search => ('\u{ea6d}', "Search", "Search (Ctrl+Shift+F)"),
        ActivityView::SourceControl => {
            ('\u{ea68}', "Source Control", "Source Control (Ctrl+Shift+G)")
        }
        ActivityView::Debug => ('\u{eb91}', "Run and Debug", "Run and Debug (Ctrl+Shift+D)"),
        ActivityView::Extensions => ('\u{eae6}', "Extensions", "Extensions (Ctrl+Shift+X)"),
        ActivityView::Testing => ('\u{ea79}', "Test Explorer", "Test Explorer"),
        ActivityView::ExtensionViews => ('\u{eb86}', "Extension Views", "Extension Views"),
    }
}

fn customize(response: &egui::Response, layout: &mut Layout, reveal: &mut Option<ActivityView>) {
    response.context_menu(|ui| {
        ui.set_min_width(180.);
        egui::ScrollArea::vertical()
            .max_height((ui.ctx().screen_rect().height() - 36.).max(60.))
            .show(ui, |ui| {
                ui.strong("Activity Bar");
                let last = layout.pinned().count() == 1;
                for (view, mut pinned) in layout.items() {
                    if ui
                        .add_enabled(
                            !last || !pinned,
                            egui::Checkbox::new(&mut pinned, icon(view).1),
                        )
                        .on_disabled_hover_text("Keep at least one view pinned.")
                        .changed()
                    {
                        layout.toggle(view);
                        if pinned {
                            *reveal = Some(view);
                        }
                        ui.close_menu();
                    }
                }
                ui.separator();
                if ui.button("Reset Activity Bar").clicked() {
                    *layout = Layout::default();
                    ui.close_menu();
                }
                ui.weak("Drag icons to reorder");
            });
    });
}

pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let p = &state.palette;
    let (_, bar) = ui.allocate_space(ui.available_size());
    let painter = ui.painter_at(bar);
    painter.rect_filled(bar, 0, p.activity_bar_bg);
    painter.vline(
        bar.right() - 0.5,
        bar.y_range(),
        egui::Stroke::new(1.0_f32, p.activity_bar_border),
    );
    let extension = (state.host.trees.count() > 0
        || state.active_view == ActivityView::ExtensionViews)
        .then_some(ActivityView::ExtensionViews);
    let active = state.sidebar_visible.then_some(state.active_view);
    let mut layout = state.activity_bar;
    // Commands can reveal a hidden view temporarily without changing its pin.
    let views = layout.items().filter_map(|(v, pin)| (pin || active == Some(v)).then_some(v));
    let len = views.clone().count();
    let inset = crate::app::surface::inset(state, ui.ctx());
    let slot = (bar.height() / (len + usize::from(extension.is_some()) + 2) as f32).min(if inset {
        44.
    } else {
        48.
    });
    if slot <= 0. {
        return;
    }
    let size = (slot * 0.8).min(24.);
    let id = ui.id().with(("activities", state.workspace_id()));
    let drag = id.with("drag");
    let interactive = !crate::app::modal_input_active(state, ui.ctx()) && ui.input(|i| i.focused);
    let (pressed, released, pointer, enabled) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.pointer.interact_pos(),
            !i.key_pressed(egui::Key::Escape)
                && !i.events.iter().any(|e| {
                    matches!(e, egui::Event::PointerGone | egui::Event::WindowFocused(false))
                })
                && (i.pointer.primary_down() || i.pointer.primary_released()),
        )
    });
    let enabled = interactive && enabled && !ui.memory(|m| m.any_popup_open());
    // Capture only a press owned by our icon. A motion and release may arrive
    // together, without a separate frame reporting drag_started.
    let mut source = ui.data_mut(|d| d.remove_temp::<ActivityView>(drag));
    if !enabled || pressed {
        source = None;
    }
    let mut pending = None;
    let mut reveal = None;
    for (i, view) in views.clone().chain(extension).enumerate() {
        let (glyph, _, tip) = icon(view);
        let count = match view {
            ActivityView::Explorer => state.tabs.iter().filter(|t| t.is_dirty()).count(),
            ActivityView::SourceControl => state.git.changes(),
            _ => 0,
        };
        let rect =
            Rect::from_min_size(bar.min + vec2(0., slot * i as f32), vec2(bar.width(), slot));
        let painter = painter.with_clip_rect(rect);
        let draggable = view != ActivityView::ExtensionViews;
        let resp = ui
            .interact(
                rect,
                id.with(view),
                if draggable { Sense::click_and_drag() } else { Sense::click() },
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if enabled && draggable && pressed && resp.is_pointer_button_down_on() {
            source = Some(view);
        }
        if interactive {
            customize(&resp, &mut layout, &mut reveal);
        }
        let active = active == Some(view);
        if active || resp.hovered() {
            let side = 32_f32.min((slot - 2.).max(0.)).min(rect.width());
            let background = if inset && active {
                if p.is_dark {
                    egui::Color32::from_gray(0x35)
                } else {
                    egui::Color32::from_gray(0xe4)
                }
            } else if active {
                state
                    .theme
                    .raw_colors
                    .get("activityBar.activeBackground")
                    .map_or(p.list_hover_bg, |color| {
                        crate::theme::hex_to_color32(color, p.list_hover_bg)
                    })
            } else {
                p.list_hover_bg
            };
            painter.rect_filled(
                Rect::from_center_size(rect.center(), vec2(side, side)),
                6,
                background,
            );
        }
        if active && !inset {
            painter.rect_filled(
                Rect::from_min_size(rect.min, vec2(2., slot)),
                0,
                p.activity_bar_active_border,
            );
        }
        let color =
            if active || resp.hovered() { p.activity_bar_fg } else { p.activity_bar_inactive_fg };
        icons::codicon(&painter, rect.center(), glyph, size, color);
        if count > 0 && slot < 18. {
            painter.circle_filled(rect.right_center() - vec2(8., 0.), 3., p.badge_bg);
        } else if count > 0 {
            let text = if count > 99 { "99+".to_owned() } else { count.to_string() };
            let size = vec2((text.len() as f32 * 6. + 7.).max(16.), 16.);
            let top = (rect.center().y + 1.).min(rect.bottom() - size.y - 1.);
            let badge = Rect::from_min_size(pos2(rect.right() - 5. - size.x, top), size);
            painter.rect_filled(badge, 8, p.badge_bg);
            painter.text(
                badge.center(),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(11.),
                p.badge_fg,
            );
        }
        if interactive {
            if resp.clicked() {
                pending = Some(view);
            }
            if source.is_none() {
                resp.on_hover_text(tip);
            }
        }
    }
    let end = bar.bottom() - 2. * slot;
    let blank = bar
        .with_min_y(bar.top() + slot * (len + usize::from(extension.is_some())) as f32)
        .with_max_y(end);
    if interactive && blank.height() > 1. {
        customize(&ui.interact(blank, id.with("blank"), Sense::click()), &mut layout, &mut reveal);
    }
    if let Some(from) = source {
        if !released {
            ui.data_mut(|d| d.insert_temp(drag, from));
        }
        // The last frame's tooltip can still cover the destination on release.
        // Only a captured press can reach this branch. Other overlays still win.
        if let Some(pos) = pointer.filter(|pos| {
            pos.y < end
                && bar.intersect(ui.clip_rect()).contains(*pos)
                && (ui.rect_contains_pointer(bar)
                    || ui
                        .ctx()
                        .layer_id_at(*pos)
                        .is_some_and(|layer| layer.order == egui::Order::Tooltip))
        }) {
            let row = ((pos.y - bar.top()) / slot) as usize;
            let row = if blank.contains(pos) { len - 1 } else { row };
            if let (Some(origin), Some(to)) =
                (views.clone().position(|v| v == from), views.clone().nth(row))
            {
                if from != to && pending.is_none() {
                    let edge = row + usize::from(origin < row);
                    let y = (bar.top() + slot * edge as f32)
                        .clamp(bar.top() + 1., end.max(bar.top() + 2.) - 1.);
                    painter.hline(bar.x_range(), y, (2., p.focus_border));
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    if released {
                        layout.move_to(from, to);
                    }
                }
            }
        }
    }
    let mut command = None;
    for (index, glyph, tip, items) in [
        (
            2.,
            '\u{eb99}',
            "Profiles",
            &[
                ("Manage Profiles…", "workbench.profiles.actions.manageProfiles"),
                ("Open User Settings (JSON)", "workbench.action.openSettingsJson"),
                ("Keyboard Shortcuts", "workbench.action.openGlobalKeybindings"),
            ][..],
        ),
        (
            1.,
            '\u{eb51}',
            "Manage",
            &[
                ("Command Palette…    Ctrl+Shift+P", "workbench.action.showCommands"),
                ("Settings    Ctrl+,", "workbench.action.openSettings"),
                ("Profiles…", "workbench.profiles.actions.manageProfiles"),
                ("Keyboard Shortcuts    Ctrl+K Ctrl+S", "workbench.action.openGlobalKeybindings"),
                ("Color Theme    Ctrl+K Ctrl+T", "workbench.action.selectTheme"),
                ("About VSRustium", "workbench.action.showAboutDialog"),
            ][..],
        ),
    ] {
        let rect = Rect::from_min_size(
            pos2(bar.left(), bar.bottom() - index * slot),
            vec2(bar.width(), slot),
        );
        let id = ui.id().with(tip);
        let resp =
            ui.interact(rect, id, Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let popup = id.with("menu");
        if interactive && (resp.clicked() || resp.secondary_clicked()) {
            ui.memory_mut(|m| m.toggle_popup(popup));
        }
        let active = resp.hovered() || ui.memory(|m| m.is_popup_open(popup));
        icons::codicon(
            &painter.with_clip_rect(rect),
            rect.center(),
            glyph,
            size,
            if active { p.activity_bar_fg } else { p.activity_bar_inactive_fg },
        );
        if !interactive {
            ui.memory_mut(|m| {
                if m.is_popup_open(popup) {
                    m.close_popup();
                }
            });
            continue;
        }
        egui::popup_above_or_below_widget(
            ui,
            popup,
            &resp.on_hover_text(tip),
            egui::AboveOrBelow::Above,
            egui::PopupCloseBehavior::CloseOnClick,
            |ui| {
                ui.set_min_width(215.);
                if tip == "Profiles" {
                    ui.add(
                        egui::Label::new(format!("Current: {}", state.paths.profile_name()))
                            .truncate(),
                    );
                    ui.separator();
                }
                for &(text, cmd) in items {
                    if ui.selectable_label(false, text).clicked() {
                        command = Some(cmd);
                    }
                }
            },
        );
    }
    if layout != state.activity_bar {
        // Only removing the active pin changes the current view. An explicitly
        // checked box opens its view, but Reset and reordering do not.
        if state.activity_bar.pinned().any(|v| v == state.active_view) {
            let next = layout.visible_view(state.active_view);
            if next != state.active_view {
                if state.sidebar_visible {
                    reveal = Some(next);
                } else {
                    state.active_view = next;
                }
            }
        }
        state.activity_bar = layout;
        if let Some(view) = reveal.filter(|view| active != Some(*view)) {
            state.sidebar_visible = true;
            state.active_view = view;
            if !state.terminal_focused && !state.debug_console_focused {
                ui.memory_mut(|m| m.stop_text_input());
                state.editor_focused = state.active_doc().is_some();
                if view == ActivityView::Explorer {
                    crate::ui::sidebar::focus_explorer(state, ui.ctx());
                }
            }
            if view == ActivityView::SourceControl {
                state.spawn_git_status();
            }
        }
        ui.ctx().request_repaint();
    } else if let Some(view) = pending {
        toggle_activity_from_ui(state, ui.ctx(), view);
        if view == ActivityView::ExtensionViews && state.sidebar_visible {
            state.host.trees.open_sole();
        }
        if view == ActivityView::SourceControl {
            state.spawn_git_status();
        }
    }
    if let Some(command) = command {
        execute_command(state, ui.ctx(), command);
    }
}
