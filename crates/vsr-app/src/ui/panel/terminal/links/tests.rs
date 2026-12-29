use super::*;
use crate::state::{navigation, VsrAppState};
use egui::{Context, RawInput};
use std::fs;
use std::time::{Duration, Instant};
use vsr_core::{AppPaths, Position};
use vsr_terminal::TerminalSpawnOptions;

fn frame(state: &mut VsrAppState, ctx: &Context, events: Vec<Event>) -> egui::FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(820., 430.))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| crate::ui::panel::show(state, ui));
        },
    )
}

fn button(pos: Pos2, pressed: bool, modifiers: Modifiers) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }
}

fn primary() -> Modifiers {
    Modifiers {
        ctrl: !cfg!(target_os = "macos"),
        mac_cmd: cfg!(target_os = "macos"),
        command: true,
        ..Default::default()
    }
}

fn click(state: &mut VsrAppState, ctx: &Context, pos: Pos2, modified: bool) {
    let modifiers = if modified { primary() } else { Modifiers::NONE };
    frame(state, ctx, vec![Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        frame(state, ctx, vec![button(pos, pressed, modifiers)]);
    }
}

fn finish(state: &mut VsrAppState, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(8);
    assert!(state.terminal_link.is_some(), "click should have queued a link");
    while state.terminal_link.is_some() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        frame(state, ctx, vec![]);
    }
}

#[test]
fn terminal_link_click_uses_scrolled_pty_cells_preserves_drafts_and_navigates_back(
) -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let root = base.join("project");
    fs::create_dir_all(root.join("src"))?;
    let target = root.join("src/文.txt");
    fs::write(&target, "first\r\n🦀文there\r\n")?;
    let paths =
        AppPaths::from_root_dirs(base.join("config"), base.join("data"), base.join("cache"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    state.workspace_root = Some(root.clone());
    let previous = state.new_untitled_tab();
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    ctx.style_mut(|s| s.animation_time = 0.);
    // Test-only output producer. Real task/command PTYs do not opt in.
    let mut options = TerminalSpawnOptions::default().with_cwd(&root)
        .with_shell("/bin/sh").with_args(["-c",
            "printf 'https://x/src/文.txt:2:3\\n\"other folder/src/文.txt:2:3\"\\n--> src/文.txt:2:3\\n'; i=0; while [ $i -lt 64 ]; do echo line; i=$((i+1)); done"]);
    assert!(!options.local_file_links);
    options.local_file_links = true;
    // The child can exit before the reader has drained its last output.
    let (done, drained) = std::sync::mpsc::channel();
    options.output_tap = Some(std::sync::Arc::new(move |bytes| {
        if bytes.is_none() {
            let _ = done.send(());
        }
    }));
    state.try_start_terminal(options, None, true).unwrap();
    drained.recv_timeout(Duration::from_secs(8))?;
    frame(&mut state, &ctx, vec![]);
    let session = &state.terminal_manager.active().unwrap().session;
    session.set_scrollback(session.scrollback_limit());
    let snap = session.snapshot();
    assert!(snap.scrollback_offset > 0);
    assert_eq!(snap.row_text(2), "--> src/文.txt:2:3");
    assert!(hit(&snap, &root, 0, 14).is_none());
    assert!(hit(&snap, &root, 1, 18).is_none());
    assert!(hit(&snap, &root, 2, 1).is_none());
    assert_eq!(hit(&snap, &root, 2, 9).unwrap().target.path, target);
    assert!(hit(&snap, &root, 2, 18).is_none());
    frame(&mut state, &ctx, vec![]);
    let out = frame(&mut state, &ctx, vec![]);
    let pos = out
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "/" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .max_by(|a, b| a.y.total_cmp(&b.y))
        .expect("painted path");
    click(&mut state, &ctx, pos, false);
    assert!(state.terminal_link.is_none() && state.terminal_focused);
    assert_eq!(state.active_tab, Some(previous));
    let shifted = Modifiers { shift: true, ..primary() };
    for (down, up) in
        [(primary(), Modifiers::NONE), (Modifiers::NONE, primary()), (shifted, shifted)]
    {
        frame(&mut state, &ctx, vec![button(pos, true, down)]);
        frame(&mut state, &ctx, vec![button(pos, false, up)]);
        assert!(state.terminal_link.is_none());
    }
    frame(&mut state, &ctx, vec![button(pos, true, primary())]);
    state.terminal_manager.active().unwrap().session.set_scrollback(snap.scrollback_offset - 1);
    frame(&mut state, &ctx, vec![button(pos, false, primary())]);
    assert!(state.terminal_link.is_none());
    state.terminal_manager.active().unwrap().session.set_scrollback(snap.scrollback_offset);
    frame(&mut state, &ctx, vec![]);
    click(&mut state, &ctx, pos, true);
    finish(&mut state, &ctx);
    assert_eq!(
        state.terminal_manager.active().unwrap().session.scrollback(),
        snap.scrollback_offset
    );
    assert!(state.editor_focused && !state.terminal_focused);
    let doc = state.active_doc_mut().unwrap();
    assert_eq!(doc.path.as_ref(), Some(&target));
    assert_eq!(doc.cursor_position(), Position::new(1, 2));
    doc.insert_text("draft");
    let text = doc.buffer.text();
    let after = doc.cursor_position();
    let tab = state.active_tab;
    click(&mut state, &ctx, pos, true);
    finish(&mut state, &ctx);
    assert_eq!(state.active_tab, tab);
    assert_eq!(state.active_doc().unwrap().buffer.text(), text);
    assert!(state.active_doc().unwrap().is_dirty());
    state.navigate_history(navigation::BACK, &ctx);
    assert_eq!(state.active_doc().unwrap().cursor_position(), after);
    state.navigate_history(navigation::BACK, &ctx);
    assert_eq!(state.active_tab, Some(previous));
    click(&mut state, &ctx, pos, true);
    state.workspace_root = Some(base.join("different"));
    finish(&mut state, &ctx);
    assert_eq!(state.active_tab, Some(previous));
    assert_eq!(fs::read_to_string(target)?, "first\r\n🦀文there\r\n");
    Ok(())
}
