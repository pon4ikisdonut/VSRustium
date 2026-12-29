use super::*;
use crate::host::{before_disable, poll, run_folder, snapshot_tests::isolated, Next};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

fn setup(root: &Path) -> Result<VsrAppState> {
    let dir = root.join("Local extension");
    fs::create_dir(&dir)?;
    fs::write(
        dir.join("package.json"),
        r#"{"publisher":"demo","name":"review","version":"1.0.0","main":"entry.js"}"#,
    )?;
    fs::write(dir.join("entry.js"), "exports.activate = () => {};")?;
    let mut state = isolated(root)?;
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("draft");
    Ok(state)
}

fn request(root: &Path, state: &mut VsrAppState, ctx: &Context) {
    run_folder(state, &root.join("Local extension"));
    let start = Instant::now();
    while state.host.checking.is_some() {
        poll(state, ctx);
        assert!(start.elapsed() < Duration::from_secs(8));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(state.overlay, Overlay::ExtensionTrust);
    assert!(state.host.process.is_none());
    assert!(state.host.busy());
}

pub(crate) fn press(state: &mut VsrAppState, ctx: &Context, action: &str) {
    let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(306., 300.));
    let mut frame = |events| {
        ctx.run(RawInput { screen_rect: Some(screen), events, ..Default::default() }, |cx| {
            crate::ui::overlays::show(state, cx)
        })
    };
    frame(vec![]);
    let out = frame(vec![]);
    if action == "Escape" {
        frame(vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        return;
    }
    let pos = out
        .shapes
        .iter()
        .find_map(|s| {
            let egui::Shape::Text(t) = &s.shape else { return None };
            if t.galley.text() != action {
                return None;
            }
            let pos = t.visual_bounding_rect().center();
            assert!(s.clip_rect.contains(pos) && screen.contains(pos));
            Some(pos)
        })
        .expect("Action should be visible without scrolling");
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
}

#[test]
fn narrow_review_can_be_cancelled_and_returns_to_test_explorer() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = setup(temp.path())?;
    let ctx = Context::default();
    for action in ["Cancel", "Escape"] {
        state.overlay = Overlay::Testing;
        request(temp.path(), &mut state, &ctx);
        let description = &state.host.review.as_ref().unwrap().description;
        for text in ["Local extension", "Untitled", "unsaved text", "unsandboxed"] {
            assert!(description.contains(text));
        }
        press(&mut state, &ctx, action);
        assert_eq!(state.overlay, Overlay::Testing);
        assert!(!state.host.busy() && state.host.process.is_none());
    }
    Ok(())
}

#[test]
fn approvals_are_bound_to_entry_bytes_editor_workspace_and_current_dialog() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = setup(temp.path())?;
    let ctx = Context::default();
    request(temp.path(), &mut state, &ctx);
    fs::write(temp.path().join("Local extension/entry.js"), "changed before approval")?;
    press(&mut state, &ctx, "Trust and Run");
    let check = state.host.checking.take().expect("Second check missing");
    assert!(check.next == Next::StartApproved);
    assert!(check
        .result
        .recv_timeout(Duration::from_secs(8))?
        .unwrap_err()
        .to_string()
        .contains("changed"));
    request(temp.path(), &mut state, &ctx);
    state.active_doc_mut().unwrap().insert_text(" edit");
    poll(&mut state, &ctx);
    assert!(!state.host.busy() && state.overlay == Overlay::None);
    request(temp.path(), &mut state, &ctx);
    state.overlay = Overlay::ConfirmQuit;
    poll(&mut state, &ctx);
    assert!(!state.host.busy() && state.overlay == Overlay::ConfirmQuit);
    state.overlay = Overlay::None;
    request(temp.path(), &mut state, &ctx);
    before_disable(&mut state, "demo.review");
    assert!(!state.host.busy() && state.overlay == Overlay::None);
    request(temp.path(), &mut state, &ctx);
    state.paths.data_dir.push("another");
    poll(&mut state, &ctx);
    assert!(!state.host.busy() && state.host.process.is_none());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft edit");
    Ok(())
}

#[test]
fn editor_change_after_click_cancels_the_queued_request() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = setup(temp.path())?;
    let ctx = Context::default();
    request(temp.path(), &mut state, &ctx);
    press(&mut state, &ctx, "Trust and Run");
    assert!(state.host.checking.is_some());
    state.active_doc_mut().unwrap().insert_text(" unapproved");
    poll(&mut state, &ctx);
    assert!(!state.host.busy() && state.host.process.is_none());
    Ok(())
}
