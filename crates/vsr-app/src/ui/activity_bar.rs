//! Workbench view switcher with a fixed 48-point icon rail.

use crate::actions::{execute_command, toggle_activity_view};
use crate::state::{ActivityView, VsrAppState};
use crate::ui::icons;
use egui::{pos2, vec2, Align2, FontId, Rect, Sense, Ui};

pub const ACTIVITY_BAR_WIDTH: f32 = 48.0;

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
        .then_some((ActivityView::ExtensionViews, '\u{eb86}', "Extension Views", 0));
    let slot = (bar.height() / if extension.is_some() { 9. } else { 8. }).min(48.);
    let mut pending = None;
    let views = [
        (
            ActivityView::Explorer,
            '\u{eaf0}',
            "Explorer (Ctrl+Shift+E)",
            state.tabs.iter().filter(|t| t.is_dirty()).count(),
        ),
        (ActivityView::Search, '\u{ea6d}', "Search (Ctrl+Shift+F)", 0),
        (
            ActivityView::SourceControl,
            '\u{ea68}',
            "Source Control (Ctrl+Shift+G)",
            state.git.changes(),
        ),
        (ActivityView::Debug, '\u{eb91}', "Run and Debug (Ctrl+Shift+D)", 0),
        (ActivityView::Extensions, '\u{eae6}', "Extensions (Ctrl+Shift+X)", 0),
        (ActivityView::Testing, '\u{ea79}', "Test Explorer", 0),
    ];
    for (i, (view, glyph, tip, count)) in views.into_iter().chain(extension).enumerate() {
        let rect =
            Rect::from_min_size(bar.min + vec2(0., slot * i as f32), vec2(bar.width(), slot));
        let resp = ui
            .interact(rect, ui.id().with(i), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let active = state.sidebar_visible && view == state.active_view;
        if active {
            painter.rect_filled(
                Rect::from_min_size(rect.min, vec2(2., slot)),
                0,
                p.activity_bar_active_border,
            );
        }
        let color =
            if active || resp.hovered() { p.activity_bar_fg } else { p.activity_bar_inactive_fg };
        icons::codicon(&painter, rect.center(), glyph, 24., color);
        if count > 0 {
            let text = if count > 99 { "99+".to_owned() } else { count.to_string() };
            let size = vec2((text.len() as f32 * 6. + 7.).max(16.), 16.);
            let badge =
                Rect::from_min_size(pos2(rect.right() - 5. - size.x, rect.center().y + 1.), size);
            painter.rect_filled(badge, 8, p.badge_bg);
            painter.text(
                badge.center(),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(11.),
                p.badge_fg,
            );
        }
        if resp.on_hover_text(tip).clicked() {
            pending = Some(view);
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
        if resp.clicked() || resp.secondary_clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup));
        }
        let active = resp.hovered() || ui.memory(|m| m.is_popup_open(popup));
        icons::codicon(
            &painter,
            rect.center(),
            glyph,
            24.,
            if active { p.activity_bar_fg } else { p.activity_bar_inactive_fg },
        );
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
    if let Some(view) = pending {
        toggle_activity_view(state, view);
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
