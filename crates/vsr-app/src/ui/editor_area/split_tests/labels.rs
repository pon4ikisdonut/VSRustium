use super::*;
use crate::tasks::variables::command_path;

const KEY: &str = "workbench.editor.labelFormat";

fn open(state: &mut VsrAppState, root: &Path, path: &str) -> anyhow::Result<u64> {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&path, "original")?;
    Ok(state.open_file(&path).unwrap())
}

fn captions(ctx: &Context, state: &VsrAppState) -> Vec<String> {
    let mut result = Vec::new();
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            result = tab_labels::layout(state, ui.painter())
                .iter()
                .map(|label| label.caption(false))
                .collect();
        });
    });
    result
}

#[test]
fn tab_labels_use_the_shortest_unique_directory_suffix_and_refresh_on_close() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let root = dir.path().canonicalize()?;
    open(&mut state, &root, "alpha/lib/src/mod.rs")?;
    let other = open(&mut state, &root, "beta/lib/src/mod.rs")?;
    open(&mut state, &root, "alpha/tools/src/mod.rs")?;
    open(&mut state, &root, "alpha/mysrc/mod.rs")?;
    open(&mut state, &root, "alpha/lib/src/only.rs")?;
    let suffix = |s: &str| format!("mod.rs  {}", s.replace('/', std::path::MAIN_SEPARATOR_STR));
    let expected = [
        suffix("alpha/lib/src"),
        suffix("beta/lib/src"),
        suffix("tools/src"),
        suffix("mysrc"),
        "only.rs".to_owned(),
    ];
    assert_eq!(captions(&ctx, &state), expected);
    state.settings.extra.insert(KEY.into(), "invalid".into());
    assert_eq!(captions(&ctx, &state), expected);
    state.close_tab(other);
    assert_eq!(captions(&ctx, &state)[0], suffix("lib/src"));
    assert_eq!(state.tabs[0].title(), "mod.rs");
    Ok(())
}

#[test]
fn tab_labels_follow_the_containing_folder_and_preserve_untitled_names() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let root = dir.path().canonicalize()?;
    let nested = root.join("nested");
    open(&mut state, &root, "nested/src/api.rs")?;
    state.new_untitled_tab();
    let draft = state.active_tab_ref().unwrap().title();
    state.workspace_root = Some(root.clone());
    let path = nested.join("src");
    let parent = format!("api.rs  {}", command_path(&path).unwrap());
    for (mode, expected) in [
        ("default", "api.rs".to_owned()),
        ("short", "api.rs  src".to_owned()),
        ("medium", format!("api.rs  {}", Path::new("nested").join("src").display())),
        ("long", parent),
    ] {
        state.settings.extra.insert(KEY.into(), mode.into());
        assert_eq!(captions(&ctx, &state), [expected, draft.clone()]);
    }
    state.folders = vec![(root, "Root".into()), (nested, "Сервер".into())];
    state.settings.extra.insert(KEY.into(), "medium".into());
    assert_eq!(captions(&ctx, &state)[0], "api.rs  Сервер • src");
    state.folders[1].1 = "Root".into();
    assert_eq!(captions(&ctx, &state)[0], "api.rs  2 · Root • src");
    Ok(())
}

#[test]
fn tab_labels_identify_same_name_workspace_folders_after_reordering() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let root = dir.path().canonicalize()?.join("workspaces-with-a-long-shared-prefix");
    let left = root.join("first/service");
    let right = root.join("second/service");
    let a = open(&mut state, &left, "src/main.rs")?;
    let b = open(&mut state, &right, "src/main.rs")?;
    state.folders = vec![(left, "API".into()), (right, "API".into())];
    state.settings.extra.insert(KEY.into(), "medium".into());
    let first = "main.rs  1 · API • src";
    let second = "main.rs  2 · API • src";
    assert_eq!(captions(&ctx, &state), [first, second]);
    state.folders.swap(0, 1);
    assert_eq!(captions(&ctx, &state), [second, first]);
    assert_eq!(state.active_tab, Some(b));
    let output = bar(&ctx, &mut state, 380., Event::PointerGone);
    let at = visible(&output, "2 · API • src").unwrap();
    hit(&ctx, &mut state, 380., at, PointerButton::Primary);
    assert_eq!(state.active_tab, Some(a));
    assert!(state.tabs[0].file_path().unwrap().ends_with("first/service/src/main.rs"));
    Ok(())
}

fn bar(ctx: &Context, state: &mut VsrAppState, width: f32, event: Event) -> egui::FullOutput {
    sized_bar(ctx, state, vec2(width, 535.), event)
}

fn sized_bar(
    ctx: &Context,
    state: &mut VsrAppState,
    size: egui::Vec2,
    event: Event,
) -> egui::FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        events: vec![event],
        ..Default::default()
    };
    ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| show_tab_bar(state, ui, false));
    })
}

#[test]
fn tab_strip_modern_geometry_keeps_the_editor_origin_and_custom_colors() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let root = dir.path().canonicalize()?;
    open(&mut state, &root, "src/main.rs")?;
    state.workspace_root = Some(root);
    state.set_theme("Default Dark Modern");
    let mut origin = Pos2::ZERO;
    let output = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            origin = ui.cursor().min;
            show_tab_bar(&mut state, ui, false);
            super::super::breadcrumbs(&mut state, ui, 0);
            assert_eq!(ui.cursor().min.y, origin.y + 54.);
        });
    });
    for fill in [Color32::from_gray(0x2b), state.palette.editor_bg] {
        assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r)
            if r.fill == fill && r.rect.height() == 32. && r.corner_radius == TAB_TOP)));
    }
    let label = |name| {
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == name => Some(t),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(label("main.rs").pos.x, origin.x + 28.);
    assert_eq!(label("main.rs").override_text_color, Some(state.palette.foreground));
    assert_eq!(label("src").pos.x, origin.x + 16.);
    assert_eq!(label("src").override_text_color, Some(Color32::from_gray(0xa9)));
    state.settings.extra.insert("workbench.colorCustomizations".into(), serde_json::json!({
        "[Default Dark Modern]": {"tab.activeBorderTop":"#45AA67", "tab.activeForeground":"#F9D301"},
        "breadcrumb.foreground":"#AD74E6"
    }));
    state.set_theme("Default Dark Modern");
    assert!(!modern_tabs(&state));
    assert_eq!(breadcrumb_fg(&state), Color32::from_rgb(0xad, 0x74, 0xe6));
    let output = bar(&ctx, &mut state, 480., Event::PointerGone);
    assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r)
        if r.fill == Color32::from_rgb(0x45, 0xaa, 0x67) && r.rect.height() == 1.)));
    assert!(output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
        if t.galley.text() == "main.rs" && t.override_text_color == Some(Color32::from_rgb(0xf9, 0xd3, 0x01)))));
    state.set_theme("Default Light Modern");
    assert!(modern_tabs(&state));
    state.set_theme("Default Dark+");
    assert!(!modern_tabs(&state));
    Ok(())
}

#[test]
fn tab_strip_hover_follows_each_identical_filename_and_its_breadcrumb() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    ctx.style_mut(|s| {
        s.animation_time = 0.;
        s.interaction.tooltip_delay = 0.;
        s.interaction.show_tooltips_only_when_still = false;
    });
    let root = dir.path().canonicalize()?;
    let first = open(&mut state, &root, "один/main.rs")?;
    let second = open(&mut state, &root, "два/main.rs")?;
    state.workspace_root = Some(root);
    let paths = state
        .tabs
        .iter()
        .map(|tab| command_path(tab.file_path().unwrap()).unwrap().into_owned())
        .collect::<Vec<_>>();
    let output = render(&ctx, &mut state, 700., vec![]);
    let leaf = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "main.rs" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .max_by(|a, b| a.y.total_cmp(&b.y))
        .unwrap();
    let one = visible(&output, "один").unwrap();
    for (pos, index) in [(one, 0), (visible(&output, "два").unwrap(), 1), (leaf, 1)] {
        for _ in 0..3 {
            frame(&ctx, &mut state, 700., vec![Event::PointerMoved(pos)]);
        }
        let out = render(&ctx, &mut state, 700., vec![]);
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
            if t.galley.text() == paths[index] && !t.galley.elided && s.clip_rect.contains(t.visual_bounding_rect().center()))));
        assert!(visible(&out, &paths[1 - index]).is_none());
        assert_ne!(ctx.layer_id_at(pos).map(|id| id.order), Some(egui::Order::Tooltip));
    }
    assert_eq!(state.active_tab, Some(second));
    frame(&ctx, &mut state, 700., vec![Event::PointerMoved(one)]);
    for down in [true, false] {
        frame(&ctx, &mut state, 700., vec![press(one, down)]);
    }
    assert_eq!(state.active_tab, Some(first));
    Ok(())
}

#[test]
fn tab_strip_overflow_stays_clickable_in_a_short_narrow_window() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let first = open(&mut state, dir.path(), "service-component-branch-α/main.rs")?;
    open(&mut state, dir.path(), "service-component-branch-β/main.rs")?;
    let size = vec2(176., 136.);
    let draw = |state: &mut VsrAppState, event| sized_bar(&ctx, state, size, event);
    let click = |state: &mut VsrAppState, pos| {
        for event in [Event::PointerMoved(pos), press(pos, true), press(pos, false)] {
            draw(state, event);
        }
    };
    let more = visible(&draw(&mut state, Event::PointerGone), "\u{ea7c}").unwrap();
    click(&mut state, more);
    draw(&mut state, Event::PointerMoved(more));
    let out = draw(&mut state, Event::PointerMoved(more));
    let entry = visible(&out, "main.rs  …α").unwrap();
    assert!(visible(&out, "main.rs  …β").is_some());
    assert!(entry.y > more.y && entry.y < size.y);
    click(&mut state, entry);
    assert_eq!(state.active_tab, Some(first));
    Ok(())
}

#[test]
fn tab_labels_keep_each_branch_when_separate_pairs_have_the_same_short_suffix() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let root = dir.path().canonicalize()?;
    let names = ["α-1", "α-2", "β-1", "β-2"];
    let mut ids = Vec::new();
    for name in names {
        ids.push(open(&mut state, &root, &format!("service-component-branch-{name}/main.rs"))?);
    }
    let output = bar(&ctx, &mut state, 760., Event::PointerGone);
    for (name, id) in names.into_iter().zip(ids) {
        let pos = visible(&output, &format!("…{name}")).unwrap();
        hit(&ctx, &mut state, 760., pos, PointerButton::Primary);
        assert_eq!(state.active_tab, Some(id));
    }
    Ok(())
}

#[test]
fn tab_labels_identify_a_difference_beyond_the_galley_limit() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    state.settings.extra.insert(KEY.into(), "long".into());
    let parent = dir.path().join("Ω".repeat(165)).join("a".repeat(165));
    for name in ["left", "right"] {
        state.new_untitled_tab();
        state.active_doc_mut().unwrap().path = Some(parent.join(name).join("main.rs"));
    }
    assert_eq!(captions(&ctx, &state), ["main.rs  …left", "main.rs  …right"]);
    assert!(tab_labels::tooltip(&state.tabs[0]).contains(&"Ω".repeat(165)));
    Ok(())
}

#[test]
fn tab_labels_elide_a_shared_prefix_only_when_clipped_at_a_utf8_boundary() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let root = dir.path().canonicalize()?;
    let a = open(&mut state, &root, "service-branch-α/main.rs")?;
    open(&mut state, &root, "service-branch-β/main.rs")?;
    let narrow = bar(&ctx, &mut state, 380., Event::PointerGone);
    let left = visible(&narrow, "…α").unwrap();
    assert!(visible(&narrow, "…β").is_some());
    hit(&ctx, &mut state, 380., left, PointerButton::Primary);
    assert_eq!(state.active_tab, Some(a));
    let wide = bar(&ctx, &mut state, 820., Event::PointerGone);
    assert!(visible(&wide, "service-branch-α").is_some());
    assert!(visible(&wide, "service-branch-β").is_some());
    assert_eq!(captions(&ctx, &state), ["main.rs  service-branch-α", "main.rs  service-branch-β"]);
    Ok(())
}

fn hit(ctx: &Context, state: &mut VsrAppState, width: f32, at: Pos2, button: PointerButton) {
    bar(ctx, state, width, Event::PointerMoved(at));
    for pressed in [true, false] {
        let event = Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE };
        bar(ctx, state, width, event);
    }
}

#[test]
fn tab_labels_select_by_id_and_preserve_pinned_drafts_on_middle_click() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let root = dir.path().canonicalize()?;
    let a = open(&mut state, &root, "one/index.ts")?;
    state.active_doc_mut().unwrap().insert_text("draft ");
    state.set_tab_pinned(a, true);
    let b = open(&mut state, &root, "two/index.ts")?;
    assert_eq!(state.active_tab, Some(b));
    let output = bar(&ctx, &mut state, 640., Event::PointerGone);
    let first = visible(&output, "one").unwrap();
    let second = visible(&output, "two").unwrap();
    hit(&ctx, &mut state, 640., first, PointerButton::Primary);
    assert_eq!(state.active_tab, Some(a));
    hit(&ctx, &mut state, 640., first, PointerButton::Middle);
    assert_eq!(state.tabs.len(), 2);
    hit(&ctx, &mut state, 640., second, PointerButton::Middle);
    assert_eq!(state.tabs.len(), 1);
    assert!(state.tab_pinned(a) && state.tabs[0].is_dirty());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft original");
    assert_eq!(captions(&ctx, &state), ["index.ts"]);
    assert_eq!(fs::read_to_string(root.join("one/index.ts"))?, "original");
    Ok(())
}

#[test]
fn tab_labels_reveal_the_active_tab_after_format_changes_and_select_from_overflow(
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    let root = dir.path().canonicalize()?;
    let first = open(&mut state, &root, "alpha/a.rs")?;
    open(&mut state, &root, "beta/b.rs")?;
    open(&mut state, &root, "gamma/c.rs")?;
    open(&mut state, &root, "delta/d.rs")?;
    let width = 300.;
    bar(&ctx, &mut state, width, Event::PointerGone);
    state.settings.extra.insert(KEY.into(), "short".into());
    let view = bar(&ctx, &mut state, width, Event::PointerGone);
    assert!(visible(&view, "delta").is_some());
    assert!(visible(&view, "alpha").is_none());
    let more = visible(&view, "\u{ea7c}").unwrap();
    hit(&ctx, &mut state, width, more, PointerButton::Primary);
    bar(&ctx, &mut state, width, Event::PointerMoved(more));
    let menu = bar(&ctx, &mut state, width, Event::PointerMoved(more));
    let entry = visible(&menu, "a.rs  alpha").unwrap();
    hit(&ctx, &mut state, width, entry, PointerButton::Primary);
    assert_eq!(state.active_tab, Some(first));
    let view = bar(&ctx, &mut state, width, Event::PointerGone);
    assert!(visible(&view, "alpha").is_some());
    Ok(())
}

#[test]
fn tab_labels_escape_controls_in_names_folders_and_tooltips_without_changing_paths(
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (ctx, mut state) = window(dir.path())?;
    state.new_untitled_tab();
    let path = dir.path().join("雪\u{202e}").join(format!("hello\n{}.txt", "Ω".repeat(900)));
    state.active_doc_mut().unwrap().path = Some(path.clone());
    state.settings.extra.insert(KEY.into(), "short".into());
    let label = captions(&ctx, &state).pop().unwrap();
    assert!(label.starts_with(r"hello\u{a}") && label.ends_with(r"…  雪\u{202e}"));
    let hint = tab_labels::tooltip(&state.tabs[0]);
    assert!(hint.contains(r"雪\u{202e}") && hint.ends_with(".txt"));
    assert!(!hint.contains(['\n', '\u{202e}']));
    let view = bar(&ctx, &mut state, 260., Event::PointerGone);
    assert!(visible(&view, r"雪\u{202e}").is_some());
    assert_eq!(state.tabs[0].file_path(), Some(path.as_path()));
    Ok(())
}
