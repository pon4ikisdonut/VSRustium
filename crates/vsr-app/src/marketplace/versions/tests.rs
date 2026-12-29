use super::*;
use crate::{
    marketplace::{registry::versions::tests::release, show, Review},
    state::Overlay,
};
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect};
use std::{
    path::Path,
    sync::{mpsc, Mutex},
};

fn app(root: &Path) -> Result<VsrAppState> {
    let paths =
        AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"));
    VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)
}

fn checked() -> Checked {
    Checked { release: release(), digest: "a".repeat(64) }
}

fn browser(state: &VsrAppState, ctx: &Context) -> Result<Browser> {
    let mut picker = Picker::new(state, ctx, release().id)?;
    picker.selected = Some(release());
    picker.page = Some(Arc::new(Page { offset: 0, total: 1, releases: vec![release()] }));
    Ok(Browser { versions: Some(picker), ..Browser::default() })
}

#[test]
fn version_picker_keeps_the_same_row_under_the_pointer_after_loading() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut state = app(tmp.path())?;
    let ctx = Context::default();
    ctx.style_mut(|s| s.animation_time = 0.);
    state.overlay = Overlay::Marketplace;
    let mut dialog = browser(&state, &ctx)?;
    dialog.versions.as_mut().unwrap().page = None;
    dialog.store(&ctx);
    let frame = |state: &mut VsrAppState, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1360., 840.))),
                events,
                ..Default::default()
            },
            |ctx| show(state, ctx),
        )
    };
    for _ in 0..4 {
        frame(&mut state, vec![]);
    }
    let mut dialog = Browser::take(&state, &ctx);
    let releases = (0..25)
        .map(|patch| {
            let mut item = release();
            item.version.patch = patch;
            item
        })
        .collect();
    dialog.versions.as_mut().unwrap().page =
        Some(Arc::new(Page { offset: 0, total: 25, releases }));
    dialog.store(&ctx);
    let row = |output: &egui::FullOutput| {
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "6.7.1" => {
                    let center = t.visual_bounding_rect().center();
                    assert!(s.clip_rect.contains(center));
                    Some(center)
                }
                _ => None,
            })
            .expect("second version row")
    };
    frame(&mut state, vec![]);
    let at = row(&frame(&mut state, vec![]));
    for _ in 0..10 {
        let now = row(&frame(&mut state, vec![Event::PointerMoved(at)]));
        assert!((now.y - at.y).abs() <= 1., "version moved from {at:?} to {now:?}");
    }
    Ok(())
}

#[test]
fn versions_require_newer_managed_packages_and_reject_swapped_selection() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut state = app(tmp.path())?;
    let ctx = Context::default();
    let mut first = browser(&state, &ctx)?;
    let mut different = checked();
    different.release.version.patch += 1;
    first.version_review(&state, different);
    assert!(first.review.is_none());
    let src = tmp.path().join("package");
    std::fs::create_dir(&src)?;
    std::fs::write(
        src.join("package.json"),
        r#"{"publisher":"GitHub","name":"github-vscode-theme","version":"6.6.1","contributes":{"languages":[{"id":"test"}]}}"#,
    )?;
    let mut ext =
        install::install_folder(&src, &state.paths.data_dir, None, None)?.package.unwrap();
    let id = ext.id.clone();
    state.extensions.update_local(&id, Some(ext.clone()));
    assert!(first.discard_versions(&state, &ctx));
    let mut upgrade = browser(&state, &ctx)?;
    upgrade.version_review(&state, checked());
    assert!(matches!(upgrade.review, Some(Review::Install(_, Some(_)))));
    for version in ["6.7.0", "6.8.0", "invalid"] {
        ext.manifest.version = version.into();
        state.extensions.update_local(&id, Some(ext.clone()));
        let mut blocked = browser(&state, &ctx)?;
        blocked.version_review(&state, checked());
        assert!(blocked.review.is_none());
    }
    ext.path = src;
    state.extensions.update_local(&id, Some(ext));
    assert!(browser(&state, &ctx).is_err());
    Ok(())
}

#[test]
fn versions_ignore_late_checks_after_cancel_or_workspace_change() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut state = app(tmp.path())?;
    let ctx = Context::default();
    for cancel in [true, false] {
        let mut browser = browser(&state, &ctx)?;
        let (tx, rx) = mpsc::channel();
        browser.task = Some(Arc::new(Mutex::new(rx)));
        if cancel {
            browser.cancel_versions();
        } else {
            state.git = Default::default();
        }
        assert!(tx.send(Ok(Outcome::Checked(checked()))).is_ok());
        browser.poll(&mut state, &ctx);
        assert!(browser.versions.is_none() && browser.review.is_none() && browser.task.is_none());
        assert!(state.extensions.local(&release().id).is_none());
    }
    Ok(())
}

#[test]
fn versions_narrow_review_cancels_to_the_version_list_without_fetching() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut state = app(tmp.path())?;
    let ctx = Context::default();
    ctx.style_mut(|s| s.animation_time = 0.);
    state.overlay = Overlay::Marketplace;
    let mut page = browser(&state, &ctx)?;
    page.version_review(&state, checked());
    page.store(&ctx);
    let frame = |state: &mut VsrAppState, events| {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(320., 410.))),
                events,
                ..Default::default()
            },
            |ctx| show(state, ctx),
        )
    };
    let find = |state: &mut VsrAppState, label: &str| {
        frame(state, vec![]);
        let output = frame(state, vec![]);
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let center = t.visual_bounding_rect().center();
                    assert!(s.clip_rect.contains(center) && center.x < 320. && center.y < 410.);
                    Some(center)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("Missing {label}"))
    };
    find(&mut state, "Install");
    let pos = find(&mut state, "Cancel");
    for pressed in [true, false] {
        frame(
            &mut state,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    find(&mut state, "6.7.0");
    find(&mut state, "Install…");
    find(&mut state, "Refresh");
    let page = Browser::take(&state, &ctx);
    assert!(page.review.is_none() && page.versions.is_some() && page.task.is_none());
    assert!(state.extensions.local(&release().id).is_none());
    Ok(())
}
