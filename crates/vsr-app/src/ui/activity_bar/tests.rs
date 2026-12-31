use super::*;
use crate::state::ActivityView::{
    Debug, Explorer, ExtensionViews, Extensions, Search, SourceControl, Testing,
};
use egui::{Context, Event, FullOutput, Modifiers, PointerButton, Pos2};
use PointerButton::{Primary, Secondary};

struct Rail {
    ctx: Context,
    state: VsrAppState,
    height: f32,
}

fn button(pos: Pos2, button: PointerButton, pressed: bool) -> Event {
    Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }
}

fn text(out: &FullOutput, label: &str) -> Option<Pos2> {
    out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t)
            if t.galley.text() == label
                && s.clip_rect.contains(t.visual_bounding_rect().center()) =>
        {
            Some(t.visual_bounding_rect().center())
        }
        _ => None,
    })
}

impl Rail {
    fn new(dir: &tempfile::TempDir) -> anyhow::Result<Self> {
        let paths = vsr_core::AppPaths::from_root_dirs(
            dir.path().join("config"),
            dir.path().join("data"),
            dir.path().join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("draft");
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut rail = Self { ctx, state, height: 540. };
        rail.frame(vec![]);
        Ok(rail)
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(440., self.height))),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| {
            egui::SidePanel::left("activities")
                .exact_width(ACTIVITY_BAR_WIDTH)
                .resizable(false)
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| show(&mut self.state, ui));
        })
    }

    fn click(&mut self, at: Pos2, mouse: PointerButton) {
        self.frame(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.frame(vec![button(at, mouse, pressed)]);
        }
        self.frame(vec![]);
    }

    fn menu(&mut self, pos: Pos2, label: &str) {
        self.click(pos, Secondary);
        let out = self.frame(vec![]);
        let item = text(&out, label).unwrap_or_else(|| panic!("Missing menu item {label}"));
        self.click(item, Primary);
    }

    fn drag(&mut self, from: Pos2, to: Pos2, batched: bool) {
        self.frame(vec![Event::PointerMoved(from)]);
        self.frame(vec![button(from, Primary, true)]);
        let mut events = vec![Event::PointerMoved(to)];
        if !batched {
            self.frame(std::mem::take(&mut events));
        }
        events.push(button(to, Primary, false));
        self.frame(events);
        self.frame(vec![]);
    }
}

#[test]
fn activity_bar_menu_hides_active_icon_and_commands_reveal_it_temporarily() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut rail = Rail::new(&dir)?;
    let glyph = icon(Explorer).0.to_string();
    assert!(text(&rail.frame(vec![]), &glyph).is_some());
    rail.menu(pos2(24., 24.), "Explorer");
    assert!(rail.state.sidebar_visible && rail.state.active_view == Search);
    let pins = rail.state.activity_bar;
    assert_eq!(pins.pinned().next(), Some(Search));
    assert!(text(&rail.frame(vec![]), &glyph).is_none());
    execute_command(&mut rail.state, &rail.ctx, "workbench.view.explorer");
    let out = rail.frame(vec![]);
    assert!(rail.state.sidebar_visible && rail.state.active_view == Explorer);
    assert!(text(&out, &glyph).is_some() && text(&out, "1").is_some());
    assert_eq!(rail.state.activity_bar, pins);
    rail.click(pos2(24., 72.), Primary);
    assert_eq!(rail.state.active_view, Search);
    assert!(text(&rail.frame(vec![]), &glyph).is_none());
    rail.drag(pos2(24., 24.), pos2(24., 164.), true);
    assert_ne!(rail.state.activity_bar, pins);
    rail.menu(pos2(24., 304.), "Reset Activity Bar");
    assert!(rail.state.activity_bar.is_default());
    assert_eq!(rail.state.active_view, Search);
    assert!(rail.state.sidebar_visible);
    assert!(text(&rail.frame(vec![]), &glyph).is_some());
    Ok(())
}

#[test]
fn activity_bar_pins_open_views_and_reopening_the_sidebar_skips_temporary_icons(
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut rail = Rail::new(&dir)?;
    let blank = pos2(24., 304.);
    let sidebar = "workbench.action.toggleSidebarVisibility";
    rail.state.activity_bar.move_to(Testing, Explorer);
    rail.state.active_view = Debug;
    rail.state.search.query = "keep me".into();
    rail.menu(blank, "Run and Debug");
    // Explorer wins even though Testing was moved above it.
    assert!(rail.state.sidebar_visible && rail.state.active_view == Explorer);
    let pins = rail.state.activity_bar;
    execute_command(&mut rail.state, &rail.ctx, "workbench.view.debug");
    assert!(rail.state.sidebar_visible && rail.state.active_view == Debug);
    assert_eq!(rail.state.activity_bar, pins);
    rail.state.editor_focused = false;
    execute_command(&mut rail.state, &rail.ctx, sidebar);
    assert!(!rail.state.sidebar_visible && rail.state.editor_focused);
    execute_command(&mut rail.state, &rail.ctx, sidebar);
    assert!(rail.state.sidebar_visible && rail.state.active_view == Explorer);
    assert_eq!(rail.state.activity_bar, pins);
    execute_command(&mut rail.state, &rail.ctx, sidebar);
    rail.menu(blank, "Explorer");
    assert!(!rail.state.sidebar_visible);
    assert_eq!(rail.state.active_view, Testing);
    rail.menu(blank, "Run and Debug");
    assert!(rail.state.sidebar_visible && rail.state.active_view == Debug);
    assert!(rail.state.activity_bar.pinned().any(|v| v == Debug));
    rail.menu(blank, "Run and Debug");
    assert!(rail.state.sidebar_visible && rail.state.active_view == Testing);
    assert_eq!(rail.state.search.query, "keep me");
    assert_eq!(rail.state.active_doc().unwrap().buffer.text(), "draft");
    Ok(())
}

#[test]
fn activity_bar_last_pin_stays_available_when_the_sidebar_is_closed() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut rail = Rail::new(&dir)?;
    for view in [Search, SourceControl, Debug, Extensions, Testing] {
        rail.state.activity_bar.toggle(view);
    }
    rail.state.editor_focused = false;
    rail.click(pos2(24., 24.), Primary);
    assert!(!rail.state.sidebar_visible && rail.state.editor_focused);
    rail.menu(pos2(24., 72.), "Explorer");
    assert_eq!(rail.state.activity_bar.pinned().collect::<Vec<_>>(), [Explorer]);
    assert!(!rail.state.sidebar_visible);
    assert!(rail.state.editor_focused);
    Ok(())
}

#[test]
fn activity_bar_drag_moves_badge_and_indicator_without_opening_a_different_view(
) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut rail = Rail::new(&dir)?;
    let from = pos2(24., 24.);
    let to = pos2(24., 168.);
    rail.drag(from, to, false);
    assert_eq!(rail.state.activity_bar.pinned().nth(3), Some(Explorer));
    assert!(rail.state.sidebar_visible && rail.state.active_view == Explorer);
    let out = rail.frame(vec![]);
    assert!((144.0..192.).contains(&text(&out, "1").unwrap().y));
    assert!(out.shapes.iter().any(|s| matches!(&s.shape,
        egui::Shape::Rect(r) if r.fill == rail.state.palette.activity_bar_active_border
            && r.rect.contains(pos2(1., to.y)) && r.rect.width() == 2.
    )));
    rail.drag(to, from, true);
    assert!(rail.state.activity_bar.is_default());
    rail.drag(from, pos2(24., 515.), false);
    rail.drag(from, pos2(100., 128.), false);
    assert!(rail.state.activity_bar.is_default());
    rail.frame(vec![Event::PointerMoved(from), button(from, Primary, true)]);
    rail.frame(vec![
        Event::PointerMoved(to),
        Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        },
    ]);
    rail.frame(vec![button(to, Primary, false)]);
    assert!(rail.state.activity_bar.is_default());
    assert_eq!(rail.state.active_doc().unwrap().buffer.text(), "draft");
    Ok(())
}

#[test]
fn activity_bar_ignores_modal_input_and_interrupted_drags() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut rail = Rail::new(&dir)?;
    let from = pos2(24., 24.);
    let to = pos2(24., 168.);
    let begin = |rail: &mut Rail| {
        rail.frame(vec![Event::PointerMoved(from)]);
        rail.frame(vec![button(from, Primary, true)]);
    };
    for interruption in [Event::WindowFocused(false), Event::PointerGone] {
        begin(&mut rail);
        rail.frame(vec![interruption, Event::PointerMoved(to), button(to, Primary, false)]);
        assert!(rail.state.activity_bar.is_default());
    }
    begin(&mut rail);
    rail.state.overlay = crate::state::Overlay::CommandPalette;
    rail.frame(vec![Event::PointerMoved(to), button(to, Primary, false)]);
    rail.click(to, Primary);
    rail.click(to, Secondary);
    assert!(text(&rail.frame(vec![]), "Reset Activity Bar").is_none());
    rail.click(pos2(24., 516.), Primary);
    assert!(!rail.ctx.memory(|m| m.any_popup_open()));
    assert!(rail.state.activity_bar.is_default());
    assert!(rail.state.sidebar_visible && rail.state.active_view == Explorer);
    rail.state.overlay = crate::state::Overlay::None;
    rail.drag(from, to, true);
    assert_eq!(rail.state.activity_bar.pinned().nth(3), Some(Explorer));
    Ok(())
}

#[test]
fn activity_bar_narrow_layout_keeps_badges_and_dynamic_view_above_footer() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut rail = Rail::new(&dir)?;
    rail.state.active_view = ExtensionViews;
    rail.state.activity_bar.move_to(Explorer, Testing);
    rail.height = 180.;
    rail.frame(vec![]);
    let out = rail.frame(vec![]);
    for (glyph, row) in
        [(icon(Explorer).0, 5), (icon(ExtensionViews).0, 6), ('\u{eb99}', 7), ('\u{eb51}', 8)]
    {
        let y = text(&out, &glyph.to_string()).unwrap().y;
        assert_eq!((y / 20.) as usize, row);
    }
    let badge_y = text(&out, "1").unwrap().y;
    assert!((100.0..120.).contains(&badge_y));
    rail.click(pos2(24., 130.), Primary);
    assert!(!rail.state.sidebar_visible);
    Ok(())
}

#[test]
fn activity_bar_cannot_hide_its_last_builtin_or_store_extension_items() {
    let mut pins = Layout::default();
    for (view, _) in pins.items() {
        pins.toggle(view);
    }
    assert_eq!(pins.pinned().collect::<Vec<_>>(), [Testing]);
    pins.move_to(ExtensionViews, Testing);
    pins.toggle(ExtensionViews);
    assert!(!pins.items().any(|(v, _)| v == ExtensionViews));
    pins.toggle(Extensions);
    pins.move_to(Debug, Testing);
    assert_eq!(pins.pinned().collect::<Vec<_>>(), [Extensions, Testing, Debug]);
}
