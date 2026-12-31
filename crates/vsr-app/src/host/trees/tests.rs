use super::*;
use crate::host::{
    self,
    snapshot_tests::{isolated, wait},
    Launch,
};
use crate::state::ActivityView;
use egui::{Context, Event, Pos2};
use std::{fs, thread};

fn registry(version: u64) -> Catalog {
    Catalog {
        version,
        items: vec![Provider {
            id: "fixture.view".into(),
            title: "Workspace Tree".into(),
            serial: 1,
            revision: version,
        }],
    }
}

fn snapshot() -> Page {
    serde_json::from_value(json!({
        "serial":1, "revision":1, "generation":1,
        "rows":[
            {"label":"parent","description":"","tooltip":"","depth":0,"state":2},
            {"label":"child","description":"","tooltip":"","depth":1,"state":0,
             "command":{"id":"fixture.apply","title":"Insert","count":1}}
        ]
    }))
    .unwrap()
}

#[test]
fn stale_or_replaced_views_invalidate_the_selection_and_reject_late_replies() -> Result<()> {
    let mut views = Views::default();
    views.update(registry(1))?;
    assert!(views.selected.is_none() && views.due.is_none());
    views.open_sole();
    views.page = Some(snapshot());
    views.update(registry(3))?;
    assert!(views.page.is_none() && views.due.is_some());
    views.update(registry(2))?;
    assert_eq!(views.current().unwrap().revision, 3);
    let mut renamed = registry(4);
    renamed.items[0].id = "different".into();
    assert!(views.update(renamed).is_err());
    let mut replaced = registry(4);
    replaced.items[0].serial = 4;
    views.update(replaced)?;
    assert!(views.current().is_none() && views.due.is_none());
    views.update(registry(3))?;
    assert_eq!(views.catalog.items[0].serial, 4);
    assert!(views.update(registry(5)).is_err());
    let mut invalid = registry(5);
    invalid.items[0].serial = 4;
    invalid.items.extend(registry(5).items);
    invalid.items[1].serial = 5;
    assert!(views.update(invalid).is_err());
    assert_eq!(views.catalog.version, 4);
    Ok(())
}

#[test]
fn tree_selection_must_belong_to_a_selectable_visible_page() -> Result<()> {
    let request = Request { serial: 1, revision: 1 };
    let mut page = snapshot();
    page.selection = Some(1);
    assert!(page.validate(&request).is_err());
    page.selectable = true;
    page.validate(&request)?;
    page.selection = Some(page.rows.len());
    assert!(page.validate(&request).is_err());
    Ok(())
}

#[test]
fn tree_input_rejects_overflow_invalid_nesting_and_untrusted_action_fields() -> Result<()> {
    let request = Request { serial: 1, revision: 1 };
    let validate = |page: &Page| page.validate(&request);
    let mut page = snapshot();
    validate(&page)?;
    page.rows[0].state = 1;
    assert!(validate(&page).is_err());
    page.rows[0].state = 2;
    page.rows[1].command.as_mut().unwrap().count = 17;
    assert!(validate(&page).is_err());
    page.rows[1].command.as_mut().unwrap().count = 1;
    page.rows[1].command.as_mut().unwrap().id.push('\n');
    assert!(validate(&page).is_err());
    page.rows[1].command = None;
    page.rows[1].tooltip = "x".repeat(4097);
    assert!(validate(&page).is_err());
    page.rows.clear();
    page.rows.resize_with(1025, || Row {
        label: "item".into(),
        description: String::new(),
        tooltip: String::new(),
        state: 0,
        depth: 0,
        command: None,
        unavailable: false,
    });
    assert!(validate(&page).is_err());
    Ok(())
}

fn frame(ctx: &Context, state: &mut VsrAppState, events: Vec<Event>) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(660., 540.))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::SidePanel::left("activity")
                .frame(egui::Frame::NONE)
                .exact_width(48.)
                .show(ctx, |ui| crate::ui::activity_bar::show(state, ui));
            if state.sidebar_visible && state.active_view == ActivityView::ExtensionViews {
                egui::SidePanel::left("tree-panel")
                    .frame(egui::Frame::NONE)
                    .exact_width(196.)
                    .show(ctx, |ui| crate::ui::sidebar::show(state, ui));
            }
        },
    )
}

fn press(ctx: &Context, state: &mut VsrAppState, pos: Pos2) {
    for pressed in [true, false] {
        frame(
            ctx,
            state,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
}

fn label_rect(ctx: &Context, state: &mut VsrAppState, label: &str) -> egui::Rect {
    frame(ctx, state, vec![]);
    let output = frame(ctx, state, vec![]);
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                let rect = t.visual_bounding_rect();
                assert!(
                    shape.clip_rect.contains(rect.center()) && rect.right() <= 245.,
                    "clipped tree control {label} at {rect:?}"
                );
                Some(rect)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing tree control {label}"))
}

fn click(ctx: &Context, state: &mut VsrAppState, label: &str) {
    let pos = label_rect(ctx, state, label).center();
    press(ctx, state, pos);
}

fn rows(state: &VsrAppState) -> &[Row] {
    let views = &state.host.trees;
    &views.page.as_ref().unwrap_or_else(|| panic!("tree missing: {:?}", views.error)).rows
}

fn tick_until(ctx: &Context, state: &mut VsrAppState, done: impl Fn(&Views) -> bool) {
    let start = Instant::now();
    while !done(&state.host.trees) {
        host::poll(state, ctx);
        frame(ctx, state, vec![]);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "tree did not update: {:?}",
            state.host.trees.error
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn fixture(dir: &tempfile::TempDir, ctx: &Context) -> Result<VsrAppState> {
    let root = dir.path().canonicalize()?;
    let extension = root.join("tree fixture");
    fs::create_dir(&extension)?;
    fs::write(extension.join("package.json"), include_str!("fixture/package.json"))?;
    fs::write(extension.join("index.cjs"), include_str!("fixture/index.cjs"))?;
    let mut state = isolated(&root)?;
    state.workspace_root = Some(root.clone());
    state.folders.push((root.clone(), "project".into()));
    state.new_untitled_tab();
    // Both Unicode line separators are legal in a single NDJSON string.
    state.active_doc_mut().unwrap().insert_text("🚀\u{2028}\u{2029}");
    let launch = Launch::prepare(&state.paths.data_dir, extension, None, None)?;
    assert!(state.host.process.is_none() && read(&mut state, None).is_err());
    launch.start_approved(&mut state)?;
    wait(&mut state, ctx);
    assert_eq!(state.host.trees.count(), 1);
    Ok(state)
}

#[test]
fn the_same_extension_in_a_new_process_cannot_reuse_its_previous_selection_or_command() -> Result<()>
{
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut state = fixture(&dir, &ctx)?;
    let controller = adapters::available(&state)[0].clone();
    state.active_view = ActivityView::ExtensionViews;
    state.sidebar_visible = true;
    host::execute(&mut state, "fixture.extra");
    wait(&mut state, &ctx);
    let views = &mut state.host.trees;
    assert_eq!(views.count(), 2);
    views.open_sole();
    assert!(views.selected.is_none() && views.due.is_none());
    let first = views.catalog.items[0].serial;
    let second = views.catalog.items[1].serial;
    views.select(Some(first));
    read(&mut state, None)?;
    wait(&mut state, &ctx);
    read(&mut state, Some(RowAction::Toggle(0)))?;
    wait(&mut state, &ctx);
    state.host.trees.select(Some(second));
    assert!(actions::prepare(&mut state, 1).is_err());
    read(&mut state, None)?;
    wait(&mut state, &ctx);
    assert_eq!(rows(&state)[0].label, "Secondary");
    assert_eq!(rows(&state)[1].label, "entry.js");
    state.host.trees.select(Some(first));
    read(&mut state, None)?;
    wait(&mut state, &ctx);
    actions::prepare(&mut state, 1)?;
    let folder = state.host.source.clone().unwrap();
    Launch::prepare(&state.paths.data_dir, folder, None, None)?.start_approved(&mut state)?;
    wait(&mut state, &ctx);
    assert!(actions::confirm(&mut state).is_err() && !adapters::current(&state, &controller));
    assert!(state.host.trees.selected.is_none() && state.host.trees.page.is_none());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "🚀\u{2028}\u{2029}");
    state.host.trees.open_sole();
    read(&mut state, None)?;
    wait(&mut state, &ctx);
    assert_eq!(rows(&state).len(), 1);
    read(&mut state, Some(RowAction::Toggle(0)))?;
    state.workspace_root = None;
    host::poll(&mut state, &ctx);
    assert!(state.host.process.is_none() && state.host.trees.count() == 0);
    Ok(())
}

#[test]
fn create_tree_view_selects_without_running_commands_and_reports_disclosure() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let mut state = fixture(&dir, &ctx)?;
    state.active_view = ActivityView::ExtensionViews;
    state.sidebar_visible = true;
    host::execute(&mut state, "fixture.extra");
    wait(&mut state, &ctx);
    let serial = state.host.trees.catalog.items[1].serial;
    state.host.trees.select(Some(serial));
    tick_until(&ctx, &mut state, |v| v.page.is_some());
    let selection = |s: &VsrAppState| s.host.trees.page.as_ref().unwrap().selection;
    assert_eq!(selection(&state), None);
    assert!(read(&mut state, Some(RowAction::Select(2))).is_err());
    click(&ctx, &mut state, "Secondary");
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "Selection 1: Secondary");
    assert_eq!(selection(&state), Some(0));
    assert_eq!(rows(&state).len(), 2);
    click(&ctx, &mut state, "Secondary");
    assert!(state.host.pending.is_none());
    click(&ctx, &mut state, "entry.js");
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "Selection 2: entry.js");
    for _ in 0..2 {
        click(&ctx, &mut state, "Refresh");
        wait(&mut state, &ctx);
        assert_eq!(selection(&state), Some(1));
    }
    for (count, event) in [(1, "Collapsed"), (2, "Expanded")] {
        let label = label_rect(&ctx, &mut state, "Secondary");
        press(&ctx, &mut state, label.left_center() - egui::vec2(9., 0.));
        wait(&mut state, &ctx);
        assert_eq!(state.status_toast.as_ref().unwrap().message, event);
        assert_eq!(selection(&state), None);
        assert_eq!(rows(&state).len(), count);
    }
    click(&ctx, &mut state, "entry.js");
    wait(&mut state, &ctx);
    assert_eq!(state.status_toast.as_ref().unwrap().message, "Selection 4: entry.js");
    assert!(state.host.trees.review.is_none() && state.host.output.entries()[0].lines.is_empty());
    click(&ctx, &mut state, "Run…");
    assert!(state.host.trees.review.is_some() && state.host.pending.is_none());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "🚀\u{2028}\u{2029}");
    click(&ctx, &mut state, "Run Command");
    wait(&mut state, &ctx);
    tick_until(&ctx, &mut state, |v| v.page.is_some());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "ok 🚀\u{2028}\u{2029}");
    assert_eq!(selection(&state), Some(1));
    host::execute(&mut state, "fixture.disposeExtra");
    wait(&mut state, &ctx);
    assert!(state.host.trees.page.is_none() && state.host.trees.current().is_none());
    assert_eq!(state.host.trees.count(), 1);
    Ok(())
}

#[test]
fn approved_node_view_in_a_narrow_sidebar_requires_review_and_handles_idle_events() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    let mut state = fixture(&dir, &ctx)?;
    let controller = adapters::available(&state)[0].clone();
    assert!(state.host.trees.selected.is_none());
    frame(&ctx, &mut state, vec![]);
    frame(&ctx, &mut state, vec![]);
    press(&ctx, &mut state, egui::pos2(24., 6.5 * 48.));
    assert_eq!(state.active_view, ActivityView::ExtensionViews);
    wait(&mut state, &ctx);
    assert_eq!(rows(&state).len(), 1);
    assert_eq!(rows(&state)[0].description, "Version 0 / 1");
    assert!(read(&mut state, Some(RowAction::Select(0))).is_err());
    click(&ctx, &mut state, "Group");
    wait(&mut state, &ctx);
    assert_eq!(rows(&state)[1].description, "Node 👋");
    assert_eq!(rows(&state)[1].tooltip, "Plain <b>text</b>");
    assert!(rows(&state)[2].unavailable && actions::prepare(&mut state, 2).is_err());
    click(&ctx, &mut state, "Group");
    wait(&mut state, &ctx);
    assert_eq!(rows(&state).len(), 1);
    click(&ctx, &mut state, "Group");
    wait(&mut state, &ctx);
    assert_eq!(rows(&state)[0].description, "Version 0 / 1");
    click(&ctx, &mut state, "Run…");
    assert!(state.host.trees.review.is_some() && state.host.pending.is_none());
    click(&ctx, &mut state, "Cancel");
    assert!(state.host.output.entries()[0].lines.is_empty());
    assert!(state.host.trees.review.is_none() && state.host.pending.is_none());
    actions::prepare(&mut state, 1)?;
    state.sidebar_visible = false;
    host::poll(&mut state, &ctx);
    assert!(actions::confirm(&mut state).is_err() && read(&mut state, None).is_err());
    state.sidebar_visible = true;
    actions::prepare(&mut state, 1)?;
    state.active_doc_mut().unwrap().insert_text("!");
    assert!(actions::confirm(&mut state).is_err());
    assert!(state.host.pending.is_none());
    click(&ctx, &mut state, "Run…");
    click(&ctx, &mut state, "Run Command");
    wait(&mut state, &ctx);
    assert_eq!(state.host.output.entries()[0].lines, ["apply"]);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "ok 🚀\u{2028}\u{2029}!");
    tick_until(&ctx, &mut state, |v| v.page.is_some());
    assert_eq!(rows(&state).len(), 3);
    assert_eq!(rows(&state)[0].description, "Version 1 / 2");
    state.sidebar_visible = false;
    host::execute(&mut state, "fixture.later");
    wait(&mut state, &ctx);
    tick_until(&ctx, &mut state, |v| v.page.is_none());
    assert!(state.host.pending.is_none());
    state.sidebar_visible = true;
    tick_until(&ctx, &mut state, |v| v.page.is_some());
    assert_eq!(rows(&state)[0].description, "Version 2 / 3");
    host::execute(&mut state, "fixture.replace");
    wait(&mut state, &ctx);
    actions::prepare(&mut state, 1)?;
    actions::confirm(&mut state)?;
    wait(&mut state, &ctx);
    assert!(state.status_toast.as_ref().unwrap().message.contains("command changed"));
    assert_eq!(state.active_doc().unwrap().buffer.text(), "ok 🚀\u{2028}\u{2029}!");
    for (mode, error) in [
        ("cycle", "Cyclic"),
        ("duplicate", "Duplicate"),
        ("limit", "512"),
        ("changing", "keeps changing"),
    ] {
        host::execute(&mut state, &format!("fixture.{mode}"));
        wait(&mut state, &ctx);
        tick_until(&ctx, &mut state, |v| v.error.is_some());
        assert!(state.host.trees.error.as_deref().unwrap().contains(error));
    }
    host::execute(&mut state, "fixture.reset");
    wait(&mut state, &ctx);
    click(&ctx, &mut state, "Refresh");
    wait(&mut state, &ctx);
    assert!(adapters::current(&state, &controller));
    actions::prepare(&mut state, 1)?;
    host::execute(&mut state, "fixture.dispose");
    wait(&mut state, &ctx);
    assert!(actions::confirm(&mut state).is_err() && state.host.trees.page.is_none());
    assert_eq!(state.host.trees.count(), 0);
    assert!(adapters::current(&state, &controller));
    state.workspace_file = Some(dir.path().join("other.code-workspace"));
    host::poll(&mut state, &ctx);
    assert!(state.host.process.is_none() && !adapters::current(&state, &controller));
    Ok(())
}
