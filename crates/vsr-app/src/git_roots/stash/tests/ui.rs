use super::*;
use egui::{vec2, Event, Modifiers, PointerButton, Pos2, RawInput, Rect};

fn click(ctx: &Context, app: &mut VsrAppState, label: &str) {
    const WIDTH: f32 = 185.;
    let mut frame = |events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(760., 820.))),
                events,
                ..RawInput::default()
            },
            |ctx| {
                egui::SidePanel::left("source-control")
                    .frame(egui::Frame::NONE)
                    .exact_width(WIDTH)
                    .show(ctx, |ui| crate::ui::sidebar::show(app, ui));
            },
        )
    };
    frame(vec![]);
    let out = frame(vec![]);
    let pos = out
        .shapes
        .iter()
        .find_map(|shape| {
            let egui::Shape::Text(text) = &shape.shape else { return None };
            if text.galley.text() != label {
                return None;
            }
            let bounds = text.visual_bounding_rect();
            assert!(bounds.left() >= 0. && bounds.right() <= WIDTH, "Clipped {label} {bounds:?}");
            assert!(shape.clip_rect.contains(bounds.center()), "Offscreen {label}");
            Some(bounds.center())
        })
        .unwrap_or_else(|| panic!("Missing button {label}"));
    for pressed in [true, false] {
        frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    wait(app);
}

#[test]
fn narrow_sidebar_reviews_and_cancels_before_save_and_apply() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut app, ctx, a, _) = setup(tmp.path())?;
    app.active_view = ActivityView::SourceControl;
    app.sidebar_visible = true;
    let path = a.join("note.txt");
    fs::write(&path, "work\n")?;
    click(&ctx, &mut app, "Stashes");
    click(&ctx, &mut app, "Stash Changes…");
    assert!(!app.git.current.stash.untracked);
    click(&ctx, &mut app, "Include untracked");
    assert!(app.git.current.stash.untracked);
    click(&ctx, &mut app, "Include untracked");
    click(&ctx, &mut app, "Review Changes");
    assert!(app.git.current.stash.review.is_some());
    click(&ctx, &mut app, "Cancel");
    assert!(app.git.current.stash.review.is_none());
    assert_eq!(fs::read_to_string(&path)?, "work\n");
    assert!(git(&a, &["stash", "list"]).is_empty());
    click(&ctx, &mut app, "Review Changes");
    click(&ctx, &mut app, "Save Stash");
    notice(&app, false);
    assert_eq!(fs::read_to_string(&path)?, "base\n");
    let saved = git(&a, &["rev-parse", "stash@{0}"]);
    click(&ctx, &mut app, "View…");
    assert_eq!(app.overlay, Overlay::StashDiff);
    assert!(app.git.current.stash.review.is_none());
    super::super::inspect::dismiss(&ctx);
    app.overlay = Overlay::None;
    click(&ctx, &mut app, "Apply…");
    assert!(app.git.current.stash.review.is_some());
    assert_eq!(fs::read_to_string(&path)?, "base\n");
    click(&ctx, &mut app, "Apply Stash");
    notice(&app, false);
    assert_eq!(fs::read_to_string(&path)?, "work\n");
    assert_eq!(git(&a, &["rev-parse", "stash@{0}"]), saved);
    click(&ctx, &mut app, "Changes");
    assert!(!app.git.current.stash.open);
    Ok(())
}
