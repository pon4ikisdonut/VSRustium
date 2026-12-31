//! Integrated bottom panel: live PTY Terminal, Problems, Output, and Debug Console.

mod profiles;
mod terminal;
pub(crate) use terminal::find as terminal_find;
pub(crate) use terminal::navigation as terminal_actions;
mod views;

use egui::{pos2, vec2, FontId, Key, Rect, Response, Sense, Stroke, Ui, UiBuilder};
use vsr_terminal::TerminalId;

use crate::state::{PanelTab, VsrAppState};
use crate::theme::ThemePalette;
use crate::ui::icons;

const TABS: [(PanelTab, &str); 4] = [
    (PanelTab::Problems, "PROBLEMS"),
    (PanelTab::Output, "OUTPUT"),
    (PanelTab::DebugConsole, "DEBUG CONSOLE"),
    (PanelTab::Terminal, "TERMINAL"),
];
const HEADER: f32 = 35.0;
const ACTION: f32 = 24.0;

#[derive(Clone, Default)]
struct PanelOptions {
    restore_height: Option<f32>,
    problems: views::Problems,
    output_filter: String,
    console_filter: String,
    output_locked: bool,
    selected_terminal: Option<TerminalId>,
}

pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let id = ui.make_persistent_id("panel_options");
    let mut options = ui.data_mut(|d| d.get_temp::<PanelOptions>(id).unwrap_or_default());
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    ui.painter().rect_filled(rect, 0, state.palette.panel_bg);
    ui.painter().hline(
        rect.x_range(),
        rect.top() + 0.5,
        Stroke::new(1.0_f32, state.palette.panel_border),
    );

    if state.active_panel_tab != PanelTab::Terminal {
        state.terminal_focused = false;
    }
    if state.active_panel_tab != PanelTab::DebugConsole {
        state.debug_console_repl_id = None;
    }
    if rect.height() > HEADER && rect.width() > 0.0 {
        let header = Rect::from_min_size(rect.min, vec2(rect.width(), HEADER));
        // Keep the grid size unchanged. Even the pass dismissing Find belongs
        // to the field, so its Escape or paste cannot reach any PTY.
        let finding = state.terminal_find.is_some();
        if finding {
            terminal_find::show(state, ui, header);
        } else {
            toolbar(state, ui, header, &mut options);
        }
        let body = Rect::from_min_max(header.left_bottom(), rect.max);
        let mut content = ui.new_child(UiBuilder::new().max_rect(body).id_salt("panel_body"));
        content.set_clip_rect(body.intersect(ui.clip_rect()));
        content.spacing_mut().item_spacing = egui::Vec2::ZERO;
        if state.panel_visible {
            match state.active_panel_tab {
                PanelTab::Terminal => terminal::show(state, &mut content, &mut options, finding),
                PanelTab::Problems => views::problems(state, &mut content, &mut options.problems),
                PanelTab::Output => views::output(state, &mut content, &options),
                PanelTab::DebugConsole => views::debug_console(state, &mut content, &options),
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(id, options));
}

fn icon(ui: &Ui, p: &ThemePalette, rect: Rect, glyph: char, hint: &str) -> Response {
    let button = ui.interact(rect, ui.id().with(hint), Sense::click());
    if button.hovered() {
        ui.painter().rect_filled(rect, 5, p.list_hover_bg);
    }
    icons::codicon(ui.painter(), rect.center(), glyph, 16.0, p.foreground);
    button.on_hover_text(hint)
}

fn action(ui: &Ui, p: &ThemePalette, right: &mut f32, y: f32, glyph: char, hint: &str) -> Response {
    *right -= ACTION;
    icon(
        ui,
        p,
        Rect::from_center_size(pos2(*right + ACTION / 2.0, y), vec2(22.0, 22.0)),
        glyph,
        hint,
    )
}

fn menu(ui: &Ui, button: &Response, contents: impl FnOnce(&mut Ui)) {
    let id = button.id.with("popup");
    if button.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    egui::popup_below_widget(ui, id, button, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        ui.set_min_width(170.0);
        ui.spacing_mut().item_spacing.y = 3.0;
        contents(ui);
    });
}

fn toolbar(state: &mut VsrAppState, ui: &mut Ui, rect: Rect, options: &mut PanelOptions) {
    let p = &state.palette.clone();
    let y = rect.center().y;
    let mut right = rect.right() - 6.0;
    let mut selected = state.active_panel_tab;
    let compact = rect.width() < 510.0;
    let narrow = rect.width() < 310.0;
    if action(ui, p, &mut right, y, '\u{ea76}', "Close Panel (Ctrl+J)").clicked() {
        state.hide_panel();
        return;
    }
    if !narrow {
        let (glyph, hint) = if options.restore_height.is_some() {
            ('\u{eab4}', "Restore Panel Size")
        } else {
            ('\u{eab7}', "Maximize Panel Size")
        };
        if action(ui, p, &mut right, y, glyph, hint).clicked() {
            toggle_size(ui, rect, options);
        }
    }

    let mut command = None;
    let more = action(ui, p, &mut right, y, '\u{ea7c}', "More Actions");
    menu(ui, &more, |ui| {
        if compact {
            for (tab, label) in TABS {
                if ui.selectable_label(tab == selected, label).clicked() {
                    selected = tab;
                }
            }
            ui.separator();
        }
        match state.active_panel_tab {
            PanelTab::Terminal => command = terminal::menu(state, ui),
            PanelTab::Problems => options.problems.menu(ui),
            PanelTab::Output => {
                if ui.button("Clear Output").clicked() {
                    crate::host::output::clear(state);
                }
                ui.checkbox(&mut options.output_locked, "Lock Scrolling");
            }
            PanelTab::DebugConsole => {
                if ui.button("Clear Console").clicked() {
                    state.debug.console_lines.clear();
                }
            }
        }
    });

    let mut filter = None;
    match state.active_panel_tab {
        PanelTab::Terminal => {
            if state.terminal_manager.active().is_some() && !narrow {
                if action(ui, p, &mut right, y, '\u{ea81}', "Kill Terminal").clicked() {
                    command = state.terminal_manager.active_id().map(terminal::Command::Kill);
                }
                if action(ui, p, &mut right, y, '\u{eb56}', "Split Terminal").clicked() {
                    command = state.terminal_manager.active_id().map(terminal::Command::Split);
                }
            }
            if rect.width() >= 190.0 {
                let list = action(ui, p, &mut right, y, '\u{eab4}', "New Terminal With Profile…");
                profiles::menu(state, ui, &list, &mut command);
            }
            if action(ui, p, &mut right, y, '\u{ea60}', "New Terminal (Ctrl+Shift+`)").clicked() {
                command = Some(terminal::Command::New);
            }
            if state.terminal_manager.len() == 1 && rect.width() >= 570.0 {
                if let Some(action) = terminal::title(state, ui, &mut right, y) {
                    command = Some(action);
                }
            }
        }
        PanelTab::Problems => {
            if !narrow {
                let (glyph, hint) = if options.problems.collapsed {
                    ('\u{eb95}', "Expand All")
                } else {
                    ('\u{eac5}', "Collapse All")
                };
                if action(ui, p, &mut right, y, glyph, hint).clicked() {
                    options.problems.toggle_all();
                }
            }
            filter = Some((&mut options.problems.filter, "Filter (e.g. text, file)", "problems"));
        }
        PanelTab::Output => {
            if !narrow {
                let (glyph, hint) = if options.output_locked {
                    ('\u{ea75}', "Unlock Scrolling")
                } else {
                    ('\u{eb74}', "Lock Scrolling")
                };
                if action(ui, p, &mut right, y, glyph, hint).clicked() {
                    options.output_locked = !options.output_locked;
                }
            }
            if action(ui, p, &mut right, y, '\u{eabf}', "Clear Output").clicked() {
                crate::host::output::clear(state);
            }
            filter = Some((&mut options.output_filter, "Filter Output", "output"));
        }
        PanelTab::DebugConsole => {
            if action(ui, p, &mut right, y, '\u{eabf}', "Clear Console").clicked() {
                state.debug.console_lines.clear();
            }
            filter = Some((&mut options.console_filter, "Filter Console", "console"));
        }
    }

    let left = rect.left() + 16.0;
    let font = FontId::proportional(11.0);
    let mut x = left;
    let count = views::problem_count(state);
    for (tab, label) in TABS {
        let active = tab == state.active_panel_tab;
        if compact && !active {
            continue;
        }
        let fg = if active { p.panel_title_active_fg } else { p.panel_title_inactive_fg };
        let text = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), fg);
        let badge = (tab == PanelTab::Problems && count > 0).then(|| {
            ui.painter().layout_no_wrap(count.to_string(), FontId::proportional(11.0), p.badge_fg)
        });
        let width = text.size().x + badge.as_ref().map_or(0.0, |b| b.size().x.max(8.0) + 18.0);
        let tab_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(width, HEADER));
        let clipped = tab_rect.intersect(rect.with_max_x(right));
        if !clipped.is_positive() {
            break;
        }
        let button = ui.interact(clipped, ui.id().with(label), Sense::click());
        let painter = ui.painter_at(button.rect);
        let color = if button.hovered() { p.panel_title_active_fg } else { fg };
        painter.galley_with_override_text_color(
            pos2(x, y - text.size().y / 2.0),
            text.clone(),
            color,
        );
        if let Some(badge) = badge {
            let badge_rect = Rect::from_center_size(
                pos2(x + text.size().x + 6.0 + (badge.size().x.max(8.0) + 12.0) / 2.0, y),
                vec2(badge.size().x.max(8.0) + 12.0, 18.0),
            );
            painter.rect_filled(badge_rect, 9, p.badge_bg);
            painter.galley(badge_rect.center() - badge.size() / 2.0, badge, p.badge_fg);
        }
        if active {
            painter.rect_filled(
                Rect::from_min_size(pos2(x, y + 11.0), vec2(width, 1.0)),
                0,
                p.panel_title_active_border,
            );
        }
        if button.clicked() {
            selected = tab;
        }
        x += width + 20.0;
    }
    if let Some((text, hint, name)) = filter {
        let width = (right - x - 6.0).min(270.0);
        if width >= 92.0 {
            let rect = Rect::from_min_size(pos2(right - width - 6.0, y - 11.0), vec2(width, 22.0));
            filter_field(state, ui, rect, text, hint, name);
        }
    }
    if selected != state.active_panel_tab {
        state.active_panel_tab = selected;
        state.terminal_focused =
            selected == PanelTab::Terminal && !state.terminal_manager.is_empty();
        state.debug_console_focused = false;
        state.debug_console_repl_id = None;
        state.editor_focused = !state.terminal_focused && state.active_doc().is_some();
        if selected == PanelTab::DebugConsole {
            ui.memory_mut(|mem| mem.request_focus(views::repl_id()));
        }
    } else if let Some(command) = command {
        terminal::execute(state, ui.ctx(), command);
    }
}

fn toggle_size(ui: &Ui, header: Rect, options: &mut PanelOptions) {
    // The parent TopBottomPanel stores its rectangle after the child returns.
    // Apply the requested height once that has happened, before the next layout.
    let id = egui::Id::new("vsr_bottom_panel");
    let pending = id.with("pending_height");
    let ctx = ui.ctx();
    let height = options.restore_height.take().unwrap_or_else(|| {
        options.restore_height = Some(ui.max_rect().height());
        (header.top() + ui.max_rect().height() - 36.0).clamp(120.0, 560.0)
    });
    let register = ctx.data_mut(|d| {
        d.insert_temp(pending, height);
        let installed = d.get_temp::<bool>(id).unwrap_or_default();
        d.insert_temp(id, true);
        !installed
    });
    if register {
        ctx.on_end_pass(
            "panel resize",
            std::sync::Arc::new(move |ctx| {
                let Some(height) = ctx.data_mut(|d| d.remove_temp::<f32>(pending)) else { return };
                if let Some(mut panel) = egui::panel::PanelState::load(ctx, id) {
                    panel.rect.min.y = panel.rect.bottom() - height;
                    ctx.data_mut(|d| d.insert_persisted(id, panel));
                }
            }),
        );
    }
    ctx.request_repaint();
}

fn filter_field(
    state: &mut VsrAppState,
    ui: &mut Ui,
    rect: Rect,
    text: &mut String,
    hint: &str,
    name: &str,
) {
    let p = &state.palette;
    let id = ui.id().with(name);
    let focused = ui.memory(|m| m.has_focus(id));
    let border = if focused { p.accent } else { p.input_border };
    ui.painter().rect(rect, 4, p.input_bg, Stroke::new(1.0_f32, border), egui::StrokeKind::Inside);
    let edit = egui::TextEdit::singleline(text)
        .id(id)
        .frame(false)
        .margin(egui::Margin::symmetric(5, 3))
        .desired_width(rect.width() - 22.0)
        .font(FontId::proportional(12.0))
        .text_color(p.input_fg)
        .hint_text(hint);
    let response = ui.put(rect.with_max_x(rect.right() - 22.0), edit);
    let center = rect.right_center() - vec2(11.0, 0.0);
    if text.is_empty() {
        icons::codicon(ui.painter(), center, '\u{eaf1}', 14.0, p.muted_fg);
    } else if icon(
        ui,
        p,
        Rect::from_center_size(center, vec2(20.0, 20.0)),
        '\u{ea76}',
        "Clear Filter",
    )
    .clicked()
    {
        text.clear();
        response.request_focus();
    }
    if response.has_focus() {
        state.editor_focused = false;
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            text.clear();
            response.surrender_focus();
            state.editor_focused = state.active_doc().is_some();
        }
    } else if response.lost_focus() && !state.debug_console_focused {
        state.editor_focused = state.active_doc().is_some();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, RawInput};
    use vsr_core::{Diagnostic, DiagnosticSeverity, Range};

    fn frame(
        ctx: &egui::Context,
        state: &mut VsrAppState,
        width: f32,
        events: Vec<Event>,
    ) -> egui::FullOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 700.0))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            let response = egui::TopBottomPanel::bottom("vsr_bottom_panel")
                .default_height(220.0)
                .height_range(120.0..=560.0)
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| show(state, ui));
            assert_eq!(response.response.rect.width(), width);
            assert!(response.response.rect.height() <= 560.0);
        })
    }

    fn label(output: &egui::FullOutput, text: &str) -> egui::Pos2 {
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing panel label {text}"))
    }

    fn click(ctx: &egui::Context, state: &mut VsrAppState, pos: egui::Pos2) {
        for pressed in [true, false] {
            frame(
                ctx,
                state,
                900.0,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
    }

    #[test]
    fn panel_tabs_fit_and_switch_without_starting_shell() {
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).expect("state");
        state.panel_visible = true;
        state.active_panel_tab = PanelTab::Terminal;
        for width in [180.0, 360.0, 520.0, 900.0] {
            for (tab, text) in TABS {
                state.active_panel_tab = tab;
                let output = frame(&ctx, &mut state, width, Vec::new());
                assert!(label(&output, text).x < width);
                if tab == PanelTab::Terminal {
                    assert!(label(&output, "New Terminal").y > 520.0);
                    assert!(state.terminal_manager.is_empty());
                }
            }
        }
        let output = frame(&ctx, &mut state, 900.0, Vec::new());
        click(&ctx, &mut state, label(&output, "DEBUG CONSOLE"));
        assert_eq!(state.active_panel_tab, PanelTab::DebugConsole);
        assert!(ctx.memory(|m| m.has_focus(views::repl_id())));
        click(&ctx, &mut state, label(&output, "TERMINAL"));
        assert_eq!(state.active_panel_tab, PanelTab::Terminal);
        assert!(state.terminal_manager.is_empty());
    }

    #[test]
    fn output_filter_clear_and_panel_height_controls() {
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).expect("state");
        state.panel_visible = true;
        state.active_panel_tab = PanelTab::Output;
        state.log_buffer.push_info("test", "first");
        state.log_buffer.push_info("test", "second");
        let output = frame(&ctx, &mut state, 900.0, Vec::new());
        click(&ctx, &mut state, label(&output, "Filter Output"));
        let output = frame(&ctx, &mut state, 900.0, vec![Event::Text("SECOND".to_owned())]);
        let messages: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text().contains("[test]") => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].ends_with("second"));
        click(&ctx, &mut state, label(&output, "\u{eabf}"));
        assert!(state.log_buffer.is_empty());

        let output = frame(&ctx, &mut state, 900.0, Vec::new());
        click(&ctx, &mut state, label(&output, "\u{eab7}"));
        let expanded = frame(&ctx, &mut state, 900.0, Vec::new());
        assert!(label(&expanded, "OUTPUT").y < 200.0);
        click(&ctx, &mut state, label(&expanded, "\u{eab4}"));
        let restored = frame(&ctx, &mut state, 900.0, Vec::new());
        assert!(label(&restored, "OUTPUT").y > 480.0);
    }

    #[test]
    fn terminal_profile_menu_sets_and_resets_the_default_without_spawning() {
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        ctx.style_mut(|style| style.animation_time = 0.);
        let dir = tempfile::tempdir().unwrap();
        let paths = vsr_core::AppPaths::from_root_dirs(
            dir.path().join("c"),
            dir.path().join("d"),
            dir.path().join("u"),
        );
        let user = paths.settings_path();
        let mut state =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
        state.panel_visible = true;
        state.active_panel_tab = PanelTab::Terminal;
        let open = |state: &mut VsrAppState| {
            let output = frame(&ctx, state, 900., vec![]);
            click(&ctx, state, label(&output, "\u{eab4}"));
            frame(&ctx, state, 900., vec![]);
            frame(&ctx, state, 900., vec![])
        };
        let output = open(&mut state);
        let set = label(&output, "Set default");
        frame(&ctx, &mut state, 900., vec![Event::PointerMoved(set)]);
        click(&ctx, &mut state, set);
        assert!(state.terminal_manager.is_empty());
        let raw = std::fs::read_to_string(&user).unwrap();
        let values = vsr_config::parse_jsonc_value(&raw).unwrap();
        let (key, name) = values.as_object().unwrap().iter().next().unwrap();
        assert!(key.starts_with("terminal.integrated.defaultProfile."));
        assert_eq!(state.settings.extra.get(key), Some(name));
        let output = open(&mut state);
        label(&output, &format!("Default · {}", name.as_str().unwrap()));
        let reset = label(&output, "Reset");
        frame(&ctx, &mut state, 900., vec![Event::PointerMoved(reset)]);
        click(&ctx, &mut state, reset);
        assert!(state.terminal_manager.is_empty());
        assert_eq!(state.settings.extra.get(key), Some(&serde_json::Value::Null));
    }

    #[test]
    fn terminal_profile_menu_waits_for_a_choice_and_keeps_the_default() {
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        ctx.style_mut(|style| style.animation_time = 0.);
        let dir = tempfile::tempdir().unwrap();
        let paths = vsr_core::AppPaths::from_root_dirs(
            dir.path().join("c"),
            dir.path().join("d"),
            dir.path().join("u"),
        );
        let mut state =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
        state.panel_visible = true;
        state.active_panel_tab = PanelTab::Terminal;
        state.settings.terminal_integrated_shell = Some("user-default".to_owned());
        #[cfg(unix)]
        let (name, path) = ("sh", std::path::PathBuf::from("/bin/sh"));
        #[cfg(windows)]
        let (name, path) = (
            "Command Prompt",
            std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
                .join(r"System32\cmd.exe"),
        );
        let output = frame(&ctx, &mut state, 900., vec![]);
        let arrow = label(&output, "\u{eab4}");
        click(&ctx, &mut state, arrow);
        frame(&ctx, &mut state, 900., vec![]);
        let output = frame(&ctx, &mut state, 900., vec![]);
        assert!(state.terminal_manager.is_empty());
        let choice = label(&output, name);
        frame(&ctx, &mut state, 900., vec![Event::PointerMoved(choice)]);
        click(&ctx, &mut state, choice);
        assert_eq!(state.terminal_manager.len(), 1);
        assert_eq!(
            state.terminal_manager.active().unwrap().session.shell(),
            path.to_str().unwrap()
        );
        assert_eq!(state.settings.terminal_integrated_shell.as_deref(), Some("user-default"));
        state.terminal_manager.close_all();
    }

    #[cfg(unix)]
    #[test]
    fn terminal_actions_split_switch_and_request_close_for_selected_session() {
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).expect("state");
        state.panel_visible = true;
        state.active_panel_tab = PanelTab::Terminal;
        state.settings.terminal_integrated_shell = Some("/bin/cat".to_owned());
        let output = frame(&ctx, &mut state, 900.0, Vec::new());
        click(&ctx, &mut state, label(&output, "New Terminal"));
        let first = state.terminal_manager.active_id().expect("first terminal");
        let output = frame(&ctx, &mut state, 900.0, Vec::new());
        let full = state.terminal_last_size.1;
        click(&ctx, &mut state, label(&output, "\u{eb56}"));
        let output = frame(&ctx, &mut state, 900.0, Vec::new());
        assert_eq!(state.terminal_manager.len(), 2);
        assert!(state.terminal_last_size.1 < full / 2);
        assert!(state.terminal_focused);
        assert_ne!(state.terminal_manager.active_id(), Some(first));
        let second = state.terminal_manager.active_id();
        crate::actions::execute_command(&mut state, &ctx, "workbench.action.terminal.focusNext");
        frame(&ctx, &mut state, 900.0, Vec::new());
        assert_eq!(state.terminal_manager.active_id(), Some(first));
        assert!(state.terminal_last_size.1 < full / 2);
        crate::actions::execute_command(
            &mut state,
            &ctx,
            "workbench.action.terminal.focusPrevious",
        );
        frame(&ctx, &mut state, 900.0, Vec::new());
        assert_eq!(state.terminal_manager.active_id(), second);
        assert_eq!(state.terminal_manager.len(), 2);
        click(&ctx, &mut state, pos2(60.0, 620.0));
        assert_eq!(state.terminal_manager.active_id(), Some(first));
        click(&ctx, &mut state, label(&output, "\u{ea81}"));
        assert_eq!(state.terminal_manager.len(), 2);
        assert!(
            matches!(state.overlay, crate::state::Overlay::ConfirmKillTerminal { id, .. } if id == first)
        );
        state.terminal_manager.close_all();
    }

    #[test]
    fn problem_badge_deduplicates_open_files_and_includes_closed_files() {
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).expect("state");
        state.new_untitled_tab();
        let path = std::path::PathBuf::from("src/lib.rs");
        let problem = Diagnostic::new(Range::default(), DiagnosticSeverity::Error, "missing");
        state.workspace_diagnostics.insert(path.clone(), vec![problem.clone()]);
        state.workspace_diagnostics.insert("src/main.rs".into(), vec![problem.clone()]);
        let doc = state.active_doc_mut().expect("document");
        doc.path = Some(path);
        doc.set_diagnostics(vec![problem]);
        assert_eq!(views::problem_count(&state), 2);
    }
}
