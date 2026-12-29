use super::{link_color, strip, welcome_link};
use crate::actions::execute_command;
use crate::state::VsrAppState;
use crate::ui::{recent, review};
use egui::{
    text::{LayoutJob, TextWrapping},
    vec2, Align2, Color32, FontId, Painter, Rect, Stroke, Ui,
};
use std::path::Path;

/// Keep the parent folder visible when two projects have the same title.
/// Trim the start of the path at a glyph boundary and mark omitted text.
fn parent_label(painter: &Painter, area: Rect, label: &str, color: Color32) {
    if area.width() < 24. {
        return;
    }
    let font = FontId::proportional(13.);
    let full = painter.layout_no_wrap(label.to_owned(), font.clone(), color);
    if full.size().x <= area.width() {
        painter.galley(area.left_center() - vec2(0., full.size().y / 2.), full, color);
        return;
    }
    let dots = painter.text(area.left_center(), Align2::LEFT_CENTER, "…", font, color);
    if let Some(row) = full.rows.first() {
        let start = full.size().x - (area.right() - dots.right() - 1.);
        let suffix = &row.glyphs[row.glyphs.partition_point(|g| g.pos.x < start)..];
        // Prefer complete directory names. A very long single name can
        // still use the remaining space for its distinguishing suffix.
        if let Some(glyph) =
            suffix.iter().find(|g| std::path::is_separator(g.chr)).or(suffix.first())
        {
            let at = dots.right_center() - vec2(glyph.pos.x - 1., full.size().y / 2.);
            let mut visible = area;
            visible.min.x = at.x + glyph.pos.x;
            painter.with_clip_rect(visible).galley(at, full, color);
        }
    }
}

fn paint_entry(
    ui: &Ui,
    state: &VsrAppState,
    open: &egui::Response,
    name: &str,
    parent: Option<&Path>,
) {
    let area = open.rect;
    if area.width() <= 1. {
        return;
    }
    let painter = ui.painter_at(area);
    let color = link_color(&state.palette);
    let mut job = LayoutJob::simple_singleline(
        review::text(name).into_owned(),
        FontId::proportional(14.),
        color,
    );
    let reserve =
        if parent.is_some() && area.width() >= 120. { (area.width() * 0.4).min(134.) } else { 0. };
    job.wrap = TextWrapping::truncate_at_width(area.width() - reserve);
    let title = painter.layout_job(job);
    let origin = area.left_center() - vec2(0., title.size().y / 2.);
    let bounds = Rect::from_min_size(origin, title.size());
    painter.galley(origin, title, color);
    if open.hovered() || open.has_focus() {
        painter.line_segment(
            [bounds.left_bottom(), bounds.right_bottom()],
            Stroke::new(1.0_f32, color),
        );
    }
    if let Some(parent) = parent {
        let mut detail = area;
        detail.min.x = bounds.right() + 6.;
        let label = review::text(&parent.to_string_lossy()).into_owned();
        parent_label(&painter, detail, &label, state.palette.muted_fg);
    }
}

pub(super) fn recent(ui: &mut Ui, state: &mut VsrAppState) {
    let current = state.workspace_id();
    let mut recent =
        state.recent_workspaces.entries().iter().filter(|e| Some(&e.path) != current).peekable();
    if recent.peek().is_none() {
        let row = strip(ui, 24.);
        let text = ui.painter_at(row).text(
            row.left_center(),
            Align2::LEFT_CENTER,
            if current.is_some() { "No other recent folders." } else { "No recent folders." },
            FontId::proportional(14.),
            state.palette.foreground,
        );
        let mut link = row;
        link.min.x = text.right() + 5.;
        if link.width() < 112. {
            link = strip(ui, 24.);
        }
        if welcome_link(ui, &state.palette, link, None, "Open a folder...").clicked() {
            execute_command(state, ui.ctx(), "workbench.action.files.openFolder");
        }
        return;
    }
    let home = dirs::home_dir();
    let mut open = None;
    let mut action = None;
    for entry in recent.by_ref().take(5) {
        let row = strip(ui, 24.);
        let (response, change) =
            recent::controls(ui, row, ui.next_auto_id(), entry, false, state.palette.foreground);
        let parent = entry.path.parent().map(|p| {
            home.as_deref()
                .and_then(|h| p.strip_prefix(h).ok())
                .map(|rel| Path::new("~").join(rel))
                .unwrap_or_else(|| p.to_owned())
        });
        paint_entry(ui, state, &response, &entry.name, parent.as_deref());
        if response.clicked() {
            open = Some(entry.path.clone());
        }
        if change.is_some() {
            action = change;
        }
    }
    let mut more = false;
    if recent.next().is_some() {
        let row = strip(ui, 24.);
        more = welcome_link(ui, &state.palette, row, None, "More...").clicked();
    }
    if let Some(action) = action {
        recent::apply(state, action);
    } else if let Some(path) = open {
        crate::multi::guard::open(state, ui.ctx(), path);
    } else if more {
        execute_command(state, ui.ctx(), "workbench.action.openRecent");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Overlay;
    use egui::{Context, Event, FullOutput, Pos2, RawInput, Shape};
    use vsr_workspace::{RecentChange, RecentWorkspaces};

    fn find(output: &FullOutput, label: &str) -> Option<Pos2> {
        output.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => {
                // Compare layout positions, not the ink extents of two
                // different fonts (system text and the bundled Codicons).
                let center = t.pos + t.galley.size() * 0.5;
                s.clip_rect.contains(center).then_some(center)
            }
            _ => None,
        })
    }

    #[test]
    fn recent_parent_that_fits_does_not_get_an_ellipsis() {
        let ctx = Context::default();
        let output = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let area = Rect::from_min_size(ui.cursor().min, vec2(150., 24.));
                parent_label(ui.painter(), area, "~/A", Color32::WHITE);
            });
        });
        assert!(find(&output, "~/A").is_some());
        assert!(find(&output, "…").is_none());
    }

    #[test]
    fn welcome_recent_actions_survive_filtering_and_leave_the_current_folder_alone(
    ) -> anyhow::Result<()> {
        // The system temp path and glyph widths vary by machine. Give
        // both "bridge" entries a parent that always needs elision here.
        let tmp = tempfile::Builder::new().prefix("long-parent-for-recent-folders-").tempdir()?;
        let p = tmp.path();
        let paths =
            vsr_core::AppPaths::from_root_dirs(p.join("cfg"), p.join("data"), p.join("cache"));
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let dirs = ["Current", "A/bridge", "B/bridge", "C", "D", "E", "F", "G"];
        for (index, dir) in dirs.into_iter().enumerate() {
            let path = p.join(dir);
            std::fs::create_dir_all(&path)?;
            state.recent_workspaces.record_open_at(path, 50 - index as i64, 10);
        }
        state.recent_workspaces.save_to_app_paths(&state.paths)?;
        state.workspace_root = Some(p.join("Current"));
        let bridge = p.join("B/bridge");
        let target =
            state.recent_workspaces.entries().iter().find(|e| e.path == bridge).unwrap().clone();
        state.recent_workspaces.apply(&state.paths, RecentChange::TogglePin(target))?;
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let frame = |state: &mut VsrAppState, events| {
            let screen = Rect::from_min_size(Pos2::ZERO, vec2(254., 510.));
            ctx.run(RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
                if state.overlay == Overlay::None {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| super::super::show_welcome(state, ui));
                } else {
                    crate::ui::overlays::show(state, ctx);
                }
            })
        };
        let click = |state: &mut VsrAppState, pos| {
            for pressed in [true, false] {
                frame(
                    state,
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
        };
        let _ = frame(&mut state, vec![]);
        let output = frame(&mut state, vec![]);
        assert!(find(&output, "Current").is_none());
        let pin = find(&output, "\u{eba0}").unwrap();
        let entry = find(&output, "bridge").unwrap();
        assert!((entry.y - pin.y).abs() < 3., "title {entry:?}, pin {pin:?}");
        assert!(find(&output, "…").is_some());
        click(&mut state, pin);
        assert!(state.recent_workspaces.entries().iter().all(|e| !e.pinned));
        let more = find(&frame(&mut state, vec![]), "More...").unwrap();
        click(&mut state, more);
        assert_eq!(state.overlay, Overlay::RecentFolders);
        frame(&mut state, vec![]);
        frame(&mut state, vec![Event::Text("bridge".into())]);
        let output = frame(&mut state, vec![]);
        let remove = find(&output, "\u{ea76}").unwrap();
        click(&mut state, remove);
        assert_eq!(state.overlay, Overlay::RecentFolders);
        assert_eq!(state.overlay_query, "bridge");
        let disk = RecentWorkspaces::load_from_app_paths(&state.paths)?;
        assert_eq!(disk.entries().iter().filter(|e| e.name == "bridge").count(), 1);
        assert_eq!(disk.entries(), state.recent_workspaces.entries());
        assert!(bridge.is_dir() && p.join("A/bridge").is_dir());
        assert_eq!(state.workspace_root, Some(p.join("Current")));
        Ok(())
    }
}
