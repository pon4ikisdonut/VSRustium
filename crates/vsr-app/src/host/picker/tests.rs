use super::*;
use crate::host::{
    self,
    snapshot_tests::{isolated, wait},
    Launch,
};
use egui::Event;
use std::{fs, thread};

mod input_box;
mod many;
mod message;

fn tap(key: Key) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
            physical_key: None,
        })
        .into()
}

fn frame(ctx: &Context, events: Vec<Event>, draw: impl FnMut(&Context)) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300., 400.))),
            events,
            ..Default::default()
        },
        draw,
    )
}

#[test]
fn quick_pick_escapes_text_and_filters_by_original_index_in_narrow_dialog() {
    let ctx = Context::default();
    let request = Request::Pick(Pick {
        id: 1,
        title: "Title\u{202e}".into(),
        placeholder: "one\ntwo".into(),
        details: true,
        descriptions: false,
        many: false,
        composing: false,
        items: ["first", "second"]
            .map(|detail| Item {
                label: "A\u{200f}".into(),
                description: "B\r".into(),
                detail: detail.into(),
                picked: false,
            })
            .into(),
    });
    let mut dialog = Dialog {
        seq: 1,
        id: Id::new("pick-filter-test"),
        opened: None,
        request,
        source: "fixture.pick".into(),
        path: "Trusted folder".into(),
        query: String::new(),
        selected: 0,
        first: true,
        restore_filter: false,
        input_rejected: false,
    };
    let mut draw = |events| {
        let mut action = None;
        let output = frame(&ctx, events, |ctx| {
            if action.is_none() {
                action = dialog.draw(ctx);
            }
        });
        (output, action)
    };
    assert!(draw(tap(Key::Enter)).1.is_none());
    let (rendered, _) = draw(vec![]);
    let mut labels = String::new();
    for shape in rendered.shapes {
        if let egui::Shape::Text(t) = shape.shape {
            if shape.clip_rect.contains(t.visual_bounding_rect().center()) {
                labels.push_str(t.galley.text());
            }
        }
    }
    for expected in
        ["fixture.pick", r"Title\u{202e}", r"one\u{a}two", r"A\u{200f}", r"B\u{d}", "Cancel"]
    {
        assert!(labels.contains(expected), "{expected} in {labels:?}");
    }
    assert!(draw(vec![Event::Text("second".into())]).1.is_none());
    assert!(matches!(draw(tap(Key::Enter)).1, Some(Action::Choose(1))));
}

#[test]
fn quick_pick_disambiguates_unavailable_glyphs_without_changing_the_filter() {
    let ctx = Context::default();
    let mut dialog = Dialog {
        seq: 1,
        id: Id::new("pick-glyph-test"),
        opened: None,
        request: Request::Pick(Pick {
            id: 1,
            title: "Test".into(),
            placeholder: String::new(),
            descriptions: false,
            details: false,
            many: false,
            composing: false,
            items: ["Name \u{10fffe}", "Longer name \u{10ffff}"]
                .map(|label| Item {
                    label: label.into(),
                    description: String::new(),
                    detail: String::new(),
                    picked: false,
                })
                .into(),
        }),
        source: "fixture.pick".into(),
        path: "Trusted folder".into(),
        query: String::new(),
        selected: 0,
        first: true,
        restore_filter: false,
        input_rejected: false,
    };
    let mut draw = |events| {
        let mut action = None;
        let output = frame(&ctx, events, |ctx| {
            if action.is_none() {
                action = dialog.draw(ctx);
            }
        });
        (output, action)
    };
    draw(vec![]);
    let (rendered, _) = draw(vec![]);
    let rows = rendered
        .shapes
        .iter()
        .filter_map(|s| {
            let egui::Shape::Text(t) = &s.shape else { return None };
            let label = t.galley.text();
            label.contains(r"\u{10fff").then_some((t.pos.x, label))
        })
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0].0, rows[1].0);
    assert!(rows[0].1.ends_with(r"\u{10fffe}"));
    assert!(rows[1].1.ends_with(r"\u{10ffff}"));
    draw(vec![Event::Text("\u{10ffff}".into())]);
    assert!(matches!(draw(tap(Key::Enter)).1, Some(Action::Choose(1))));
}

#[test]
fn quick_pick_restores_rows_and_keeps_cancel_visible_in_a_narrow_modal() {
    let ctx = Context::default();
    let mut dialog = Dialog {
        seq: 1,
        id: Id::new("pick-resize-test"),
        opened: None,
        first: true,
        restore_filter: false,
        input_rejected: false,
        source: "Picker fixture".into(),
        path: "Trusted folder".into(),
        query: String::new(),
        selected: 0,
        request: Request::Pick(Pick {
            id: 1,
            title: "Choose".into(),
            placeholder: "Pick a row".into(),
            details: false,
            descriptions: false,
            many: false,
            composing: false,
            items: (0..20)
                .map(|i| Item {
                    label: if i == 19 { "Zebra".into() } else { format!("Row {i}") },
                    description: String::new(),
                    detail: String::new(),
                    picked: false,
                })
                .collect(),
        }),
    };
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(176., 364.));
    let mut draw = |events| {
        let mut action = None;
        let out = ctx.run(
            egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
            |ctx| {
                if action.is_none() {
                    action = dialog.draw(ctx);
                }
            },
        );
        let mut visible = String::new();
        for item in out.shapes {
            if let egui::Shape::Text(t) = item.shape {
                if screen.intersect(item.clip_rect).contains(t.visual_bounding_rect().center()) {
                    visible.push_str(t.galley.text());
                }
            }
        }
        (visible, action)
    };
    draw(vec![]);
    draw(vec![]);
    assert!(draw(vec![]).0.contains("Row 3"));
    draw(vec![Event::Text("z".into())]);
    let filtered = draw(vec![]).0;
    assert!(filtered.contains("Zebra") && !filtered.contains("Row 3"), "{filtered}");
    draw(tap(Key::Backspace));
    let restored = draw(vec![]).0;
    assert!(restored.contains("Row 3") && restored.contains("Cancel"), "{restored}");
    assert!(matches!(draw(tap(Key::Escape)).1, Some(Action::Cancel)));
}

fn start(dir: &tempfile::TempDir, ctx: &Context) -> Result<VsrAppState> {
    let root = dir.path().canonicalize()?;
    let folder = root.join("Picker fixture");
    fs::create_dir(&folder)?;
    fs::write(folder.join("package.json"), include_str!("fixture/package.json"))?;
    fs::write(folder.join("index.cjs"), include_str!("fixture/index.cjs"))?;
    let mut state = isolated(&root)?;
    state.workspace_root = Some(root);
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("draft");
    Launch::prepare(&state.paths.data_dir, folder, None, None)?.start_approved(&mut state)?;
    wait(&mut state, ctx);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.host.commands.len(), 6, "{:?}", state.status_toast);
    Ok(state)
}

fn wait_request(state: &mut VsrAppState, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !waiting(state) {
        host::poll(state, ctx);
        assert!(
            state.host.pending.is_some() && Instant::now() < deadline,
            "{:?}",
            state.status_toast
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(state.overlay, Overlay::ExtensionQuickPick);
    assert!(state.host.picker.as_ref().unwrap().dialog.as_ref().unwrap().opened.is_none());
}

fn wait_dialog(state: &mut VsrAppState, ctx: &Context) {
    wait_request(state, ctx);
    for _ in 0..2 {
        let _ = frame(ctx, vec![], |ctx| crate::ui::overlays::show(state, ctx));
    }
}

#[test]
fn quick_pick_live_node_preserves_identity_pauses_deadline_and_cancels_without_edits() -> Result<()>
{
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut state = start(&dir, &ctx)?;
    host::execute(&mut state, "fixture.pick");
    wait_dialog(&mut state, &ctx);
    let dialog = state.host.picker.as_mut().unwrap().dialog.as_mut().unwrap();
    assert!(dialog.source.contains("Picker fixture"));
    let first = dialog.id;
    // Simulate human deliberation without sleeping through a command timeout.
    let pause = Duration::from_secs(25);
    *dialog.opened.as_mut().expect("visible Quick Pick") -= pause;
    let work = Duration::from_secs(2);
    state.host.pending.as_mut().unwrap().started -= pause + work;
    host::poll(&mut state, &ctx);
    assert!(waiting(&state));
    assert!(host::registered(&mut state, "fixture.limits").is_err());
    for number in 1..=2 {
        let dialog = state.host.picker.as_ref().unwrap().dialog.as_ref().unwrap();
        assert_eq!(dialog.id == first, number == 1);
        assert_eq!(dialog.selected, 0);
        assert!(ctx.memory(|m| m.has_focus(dialog.id.with("filter"))));
        let _ = frame(&ctx, tap(Key::ArrowDown), |ctx| crate::ui::overlays::show(&mut state, ctx));
        assert_eq!(state.host.picker.as_ref().unwrap().dialog.as_ref().unwrap().selected, 1);
        let _ = frame(&ctx, tap(Key::Enter), |ctx| crate::ui::overlays::show(&mut state, ctx));
        assert_eq!(state.overlay, Overlay::None);
        let elapsed = state.host.pending.as_ref().unwrap().started.elapsed();
        assert!(elapsed >= work && elapsed.as_secs() < 20, "{elapsed:?}");
        if number == 1 {
            wait_dialog(&mut state, &ctx);
        }
    }
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "second:beta draft");
    assert!(state.active_doc_mut().unwrap().undo());
    host::execute(&mut state, "fixture.pick");
    wait_dialog(&mut state, &ctx);
    let _ = frame(&ctx, tap(Key::Escape), |ctx| crate::ui::overlays::show(&mut state, ctx));
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "cancelled");
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    host::execute(&mut state, "fixture.limits");
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "limits ok");
    Ok(())
}

#[test]
fn quick_pick_live_node_loses_authority_on_editor_workspace_or_host_change() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    for case in ["editor", "workspace", "stop", "never painted"] {
        let dir = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut state = start(&dir, &ctx)?;
        host::execute(&mut state, "fixture.pick");
        if case == "never painted" {
            wait_request(&mut state, &ctx);
        } else {
            wait_dialog(&mut state, &ctx);
        }
        match case {
            "editor" => state.active_doc_mut().unwrap().select_all(),
            "workspace" => state.workspace_root = None,
            "never painted" => {
                state.host.pending.as_mut().unwrap().started -= Duration::from_secs(25)
            }
            _ => crate::actions::execute_command(&mut state, &ctx, "extensions.stopLocal"),
        }
        host::poll(&mut state, &ctx);
        assert_eq!(state.overlay, Overlay::None);
        assert!(state.host.process.is_none() && !waiting(&state));
        assert!(answer(&mut state, Action::Choose(1)).is_err());
        assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    }
    Ok(())
}
