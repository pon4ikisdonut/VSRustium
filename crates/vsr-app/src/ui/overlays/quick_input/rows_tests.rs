use super::*;
use egui::{Event, FullOutput, Pos2, RawInput};

fn setup(root: &std::path::Path) -> anyhow::Result<(VsrAppState, Context)> {
    let paths = vsr_core::AppPaths::from_root_dirs(
        root.join("config"),
        root.join("data"),
        root.join("cache"),
    );
    let state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let ctx = Context::default();
    crate::fonts::install_fonts(&ctx, None);
    Ok((state, ctx))
}

fn frame(state: &mut VsrAppState, ctx: &Context, width: f32, events: Vec<Event>) -> FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 420.))),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| super::super::show(state, ctx))
}

fn bounds(output: &FullOutput, label: &str) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                let rect = t.visual_bounding_rect().intersect(s.clip_rect);
                rect.is_positive().then_some(rect)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no visible {label:?}"))
}

fn click(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn quick_input_opens_a_position_and_an_existing_tab_beside_a_dirty_editor() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx) = setup(tmp.path())?;
    let path = tmp.path().join("orbit.txt");
    std::fs::write(&path, "first\r\nзвезда\r\n")?;
    state.file_index = vec![path.clone()].into();
    let a = state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("draft");
    let paint = |state: &mut VsrAppState, events| frame(state, &ctx, 480., events);
    crate::actions::open_overlay(&mut state, Overlay::QuickOpen);
    let _ = paint(&mut state, vec![]);
    let _ = paint(&mut state, vec![Event::Text("orbit.txt:2:3".into())]);
    let _ = paint(
        &mut state,
        vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::ALT,
        }],
    );
    assert_eq!(state.overlay, Overlay::None);
    let b = state.active_tab.unwrap();
    assert_ne!(a, b);
    assert_eq!(state.split_tabs(), Some([a, b]));
    assert!(state.right_pane_active);
    assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(1, 2));
    state.split_towards(true);
    state.group_maximized = true;
    state.split_layout.first = 370;
    crate::actions::open_overlay(&mut state, Overlay::QuickOpen);
    let _ = paint(&mut state, vec![]);
    let _ = paint(&mut state, vec![Event::Text("Untitled".into())]);
    let pos = bounds(&paint(&mut state, vec![]), "\u{eb56}").center();
    let _ = paint(&mut state, vec![Event::PointerMoved(pos), click(pos, true)]);
    let _ = paint(&mut state, vec![click(pos, false)]);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.active_tab, Some(a));
    assert_eq!(state.split_tabs(), Some([a, b]));
    assert!(!state.group_maximized && !state.right_pane_active);
    assert!(state.split_layout.stacked);
    assert_eq!(state.split_layout.first, 370);
    assert!(state.active_doc().unwrap().is_dirty());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft");
    assert_eq!(std::fs::read_to_string(path)?, "first\r\nзвезда\r\n");
    Ok(())
}

#[test]
fn quick_input_beside_ignores_commands_and_a_missing_file_cannot_create_a_group(
) -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx) = setup(tmp.path())?;
    let tab = state.new_untitled_tab();
    crate::actions::open_overlay(&mut state, Overlay::CommandPalette);
    let _ = frame(&mut state, &ctx, 550., vec![]);
    let _ = frame(&mut state, &ctx, 550., vec![Event::Text("files.newUntitled".into())]);
    let _ = frame(
        &mut state,
        &ctx,
        550.,
        vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::ALT,
        }],
    );
    assert_eq!(state.overlay, Overlay::CommandPalette);
    assert_eq!(state.active_tab, Some(tab));
    state.overlay = Overlay::None;
    Item::new("gone".into(), Action::File(tmp.path().join("gone"), Some(Position::new(3, 5)))).run(
        &mut state,
        &ctx,
        OpenTarget::Beside,
    );
    assert_eq!(state.active_tab, Some(tab));
    assert_eq!(state.split_tabs(), None);
    Ok(())
}

#[test]
fn quick_input_path_hits_span_the_delimiter_and_respect_the_original_rank() {
    let mut item = Item::new("Язык.rs".into(), Action::Tab(1));
    item.detail = "Язык/команда".into();
    for source in [Source::Indexed, Source::OpenPath] {
        item.source = source;
        let found = highlights::for_row(&item, r"да\яз");
        assert_eq!(&found.directory[found.detail[0].clone()], "да/");
        assert_eq!(&item.label[found.label[0].clone()], "Яз");
    }
    item.source = Source::Indexed;
    let found = highlights::for_row(&item, "яз");
    assert_eq!(&found.directory[found.detail[0].clone()], "Яз");
    assert!(found.label.is_empty());
    let found = highlights::for_row(&item, "язык.rs");
    assert!(found.detail.is_empty());
    assert_eq!(&item.label[found.label[0].clone()], "Язык.rs");
    item.label = "1. 1A".into();
    item.source = Source::RootName(3);
    let found = highlights::for_row(&item, "1");
    assert_eq!(found.label[0], 3..4);
}

#[test]
fn quick_input_unicode_match_survives_opening_the_indexed_file() -> anyhow::Result<()> {
    let tmp = tempfile::tempdir()?;
    let (mut state, _) = setup(tmp.path())?;
    let path = PathBuf::from("src").join("İndex.rs");
    state.file_index = vec![path.clone()].into();
    state.overlay = Overlay::QuickOpen;
    let before = results(&state, "index.rs");
    assert!(matches!(&before.items[0].action, Action::File(found, None) if found == &path));
    let tab = state.new_untitled_tab();
    state.active_doc_mut().unwrap().path = Some(path);
    for query in ["index.rs", "edt index.rs", r"src\index.rs"] {
        let found = results(&state, query);
        assert_eq!(found.items.len(), 1);
        let entry = &found.items[0];
        assert!(matches!(entry.action, Action::Tab(id) if id == tab));
        let hits = highlights::for_row(entry, found.filter);
        assert_eq!(&entry.label[hits.label[0].clone()], "İndex.rs");
    }
    Ok(())
}

#[test]
fn quick_input_target_distinguishes_identical_filenames_positions_and_command_owners() {
    let id = |action| row::target(Id::new("slot"), &Item::new("main.rs".into(), action));
    let file = |path: &str, pos| id(Action::File(path.into(), pos));
    assert_ne!(file("one/main.rs", None), file("two/main.rs", None));
    assert_ne!(file("one/main.rs", None), file("one/main.rs", Some(Position::new(1, 0))));
    let ext =
        |package: &str| id(Action::Activate { package: package.into(), command: "same".into() });
    assert_ne!(ext("one"), ext("two"));
    assert_ne!(id(Action::Tab(11)), id(Action::Tab(12)));
    assert_ne!(id(Action::Line(Position::zero())), id(Action::Tab(0)));
}

#[test]
fn quick_input_stacks_command_id_and_keys_and_keeps_gear_outside_the_action() -> anyhow::Result<()>
{
    const ID: &str = "workbench.action.files.newUntitledFile";
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx) = setup(tmp.path())?;
    let name = vsr_core::find_command(ID).unwrap().label();
    let width = 300.;
    crate::actions::open_overlay(&mut state, Overlay::CommandPalette);
    let _ = frame(&mut state, &ctx, width, vec![]);
    let _ = frame(&mut state, &ctx, width, vec![Event::Text("files.newUntitled".into())]);
    let results = results(&state, &state.overlay_query);
    let first = &results.items[0];
    assert_eq!(first.detail, ID);
    let found = highlights::for_row(first, results.filter);
    assert_eq!(&first.detail[found.detail[0].clone()], "files.newUntitled");
    let view = frame(&mut state, &ctx, width, vec![]);
    let title = bounds(&view, &name);
    let id = bounds(&view, ID);
    let key = bounds(&view, "N");
    let gear = bounds(&view, "\u{eaf8}");
    assert!(title.bottom() <= id.top() && id.right() < key.left() && key.right() < gear.left());
    let pos = gear.center();
    let _ = frame(&mut state, &ctx, width, vec![Event::PointerMoved(pos), click(pos, true)]);
    let _ = frame(&mut state, &ctx, width, vec![click(pos, false)]);
    assert_eq!(state.overlay, Overlay::None);
    assert_eq!(state.active_tab_ref().unwrap().title(), "Keyboard Shortcuts");
    assert!(state.tabs.iter().all(|tab| !tab.title().starts_with("Untitled")));
    Ok(())
}

#[test]
fn quick_input_keyboard_endpoints_preserve_the_query_and_plain_home_edits_it() -> anyhow::Result<()>
{
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx) = setup(tmp.path())?;
    crate::actions::open_overlay(&mut state, Overlay::CommandPalette);
    let paint = |state: &mut VsrAppState, events| frame(state, &ctx, 570., events);
    let key = |key, modifiers| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let _ = paint(&mut state, vec![]);
    let _ = paint(&mut state, vec![Event::Text("file".into())]);
    let matches = results(&state, &state.overlay_query);
    let last = matches.items.len() - 1;
    assert!(last > 1);
    let expected = matches.items[last].label.clone();
    let _ = paint(&mut state, vec![key(Key::End, Modifiers::CTRL)]);
    assert_eq!(state.overlay_selected_idx, last);
    assert_eq!(state.overlay_query, ">file");
    let _ = bounds(&paint(&mut state, vec![]), &expected);
    let _ = paint(&mut state, vec![key(Key::Home, Modifiers::NONE)]);
    assert_eq!(state.overlay_selected_idx, last);
    let _ = paint(&mut state, vec![key(Key::Home, Modifiers::CTRL)]);
    assert_eq!(state.overlay_selected_idx, 0);
    assert_eq!(state.overlay_query, ">file");
    Ok(())
}

#[test]
fn quick_input_theme_fallback_and_hidden_characters_keep_the_original_target() -> anyhow::Result<()>
{
    for (bg, fg) in [(Color32::WHITE, Color32::BLACK), (Color32::BLACK, Color32::WHITE)] {
        assert_eq!(row::colors(bg, bg, bg, bg), [fg; 3]);
    }
    let tmp = tempfile::tempdir()?;
    let (mut state, ctx) = setup(tmp.path())?;
    let source = PathBuf::from("src").join("片\u{202e}name.rs");
    state.file_index = vec![source.clone()].into();
    crate::actions::open_overlay(&mut state, Overlay::QuickOpen);
    let _ = frame(&mut state, &ctx, 520., vec![]);
    let _ = frame(&mut state, &ctx, 520., vec![Event::Text("name.rs".into())]);
    let view = frame(&mut state, &ctx, 520., vec![]);
    let _ = bounds(&view, r"片\u{202e}name.rs");
    let items = results(&state, &state.overlay_query).items;
    assert!(matches!(&items[0].action, Action::File(path, None) if path == &source));
    Ok(())
}
