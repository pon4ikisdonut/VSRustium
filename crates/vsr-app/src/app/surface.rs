//! Spacing for the built-in Modern themes. Compact windows keep all available
//! space for the editor. Geometry uses logical points so zoom applies once.
use crate::state::VsrAppState;
use egui::{Color32, Context, Painter, Rect, StrokeKind};

pub(crate) const GAP: i8 = 4;
pub(crate) const STATUS: f32 = 32.;

fn fits(bounds: Rect) -> bool {
    bounds.width() >= 760. && bounds.height() >= 500.
}

pub(crate) fn inset(state: &VsrAppState, ctx: &Context) -> bool {
    if state.zen.is_some() || !fits(ctx.screen_rect()) {
        return false;
    }
    let p = &state.palette;
    let selector = match (p.id.as_str(), p.name.as_str()) {
        ("dark-modern", "Default Dark Modern") => "[Default Dark Modern]",
        ("light-modern", "Default Light Modern") => "[Default Light Modern]",
        _ => return false,
    };
    let Some(colors) = state.settings.extra.get("workbench.colorCustomizations") else {
        return true;
    };
    // Do not conceal a user's colored status item or activity indicator.
    ![Some(colors), colors.get(selector)]
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_object)
        .any(|layer| {
            layer.keys().any(|key| {
                key.starts_with("activityBar.")
                    || key.starts_with("statusBar.")
                    || key.starts_with("statusBarItem.")
                    || key == "sideBar.border"
            })
        })
}

/// Draw in the existing panel layer. This keeps resize handles interactive
/// and leaves the content of floating windows and menus above the frame.
pub(super) fn edge(painter: &Painter, rect: Rect, outside: Color32, border: Color32) {
    if rect.width() < 24. || rect.height() < 24. {
        return;
    }
    let painter = painter.with_clip_rect(rect);
    let border = if outside == Color32::from_gray(0x18) && border == Color32::from_gray(0x2b) {
        Color32::from_rgb(0x25, 0x25, 0x26)
    } else {
        border
    };
    // The inside of this stroke describes the rounded content area.
    painter.rect_stroke(rect, 7, (4., outside), StrokeKind::Outside);
    painter.rect_stroke(rect, 7, (1., border), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    #[test]
    fn workbench_insets_follow_the_viewport_and_preserve_explicit_theme_colors() {
        let temp = tempfile::tempdir().unwrap();
        let paths = vsr_core::AppPaths::from_root_dirs(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );
        let mut state =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
        let ctx = Context::default();
        for (size, want) in [
            (vec2(1360., 840.), true),
            (vec2(500., 920.), false),
            (vec2(840., 410.), false),
            (vec2(760., 500.), true),
        ] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), size)),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| assert_eq!(inset(&state, ctx), want));
        }
        let label = format!("[{}]", state.palette.name);
        state.settings.extra.insert(
            "workbench.colorCustomizations".into(),
            serde_json::json!({label: {"activityBar.activeBorder": "#ff00ff"}}),
        );
        assert!(!inset(&state, &ctx));
        state.settings.extra.insert(
            "workbench.colorCustomizations".into(),
            serde_json::json!({"editor.foreground": "#ff00ff"}),
        );
        assert!(inset(&state, &ctx));
    }
}
