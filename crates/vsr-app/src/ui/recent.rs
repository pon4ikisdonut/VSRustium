//! Recent workspace rows shared by Welcome and Open Recent.
use super::{icons, review};
use crate::state::VsrAppState;
use egui::{vec2, Color32, CursorIcon, Id, Rect, Response, Sense, Ui};
use vsr_core::NotificationLevel;
use vsr_workspace::{RecentChange, RecentEntry};

pub(super) fn apply(state: &mut VsrAppState, change: RecentChange) {
    match state.recent_workspaces.apply(&state.paths, change) {
        Ok(true) => {}
        Ok(false) => state.toast(
            NotificationLevel::Info,
            "Recent workspaces changed in another window. Review the refreshed list.",
        ),
        Err(error) => state.toast(
            NotificationLevel::Error,
            format!("Could not update recent workspaces: {}", review::text(&error.to_string())),
        ),
    }
}

/// Keep both buttons out of the open target, including when a pointer enters
/// a row between frames. Bind press/release to an entry, not its sorted index.
pub(super) fn controls(
    ui: &Ui,
    row: Rect,
    id: Id,
    entry: &RecentEntry,
    selected: bool,
    fg: Color32,
) -> (Response, Option<RecentChange>) {
    let id = id.with((&entry.path, entry.last_opened_unix, entry.pinned));
    let mut link = row;
    let buttons = row.width() >= 78.;
    if buttons {
        link.max.x -= 44.;
    }
    let open = ui
        .interact(link, id.with("open"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_ui(|ui| {
            ui.label(review::text(&entry.path.to_string_lossy()).as_ref());
        });
    if !buttons {
        return (open, None);
    }
    let active = selected || open.has_focus() || ui.rect_contains_pointer(row);
    let button = |index: u8, icon: char, label: &str, visible: bool| {
        let bounds = Rect::from_center_size(
            row.right_center() - vec2(11. + 22. * f32::from(index), 0.),
            vec2(20., 20.),
        );
        let action = ui
            .interact(bounds, id.with(index), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(label);
        action.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        let focused = action.hovered() || action.has_focus();
        let painter = ui.painter_at(row);
        if focused {
            painter.rect_filled(bounds, 3, fg.gamma_multiply(0.13));
        }
        if visible || focused {
            icons::codicon(&painter, bounds.center(), icon, 16., fg);
        }
        action.clicked()
    };
    let (pin, label) = if entry.pinned { ('\u{eba0}', "Unpin") } else { ('\u{eb2b}', "Pin") };
    let toggle = button(1, pin, label, active || entry.pinned);
    let remove = button(0, '\u{ea76}', "Remove from Recently Opened", active);
    let change = if toggle {
        Some(RecentChange::TogglePin(entry.clone()))
    } else if remove {
        Some(RecentChange::Forget(entry.clone()))
    } else {
        None
    };
    (open, change)
}
