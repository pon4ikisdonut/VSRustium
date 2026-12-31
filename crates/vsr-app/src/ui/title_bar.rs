//! Window controls, menus, and the centered command picker.

use egui::{
    pos2, vec2, Align2, Button, Color32, CornerRadius, FontId, Key, PointerButton, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui, ViewportCommand,
};

use vsr_core::command::{editor_groups as group, navigation_keys, selection_keys, terminal};

use crate::actions::execute_command;
use crate::app::zen;
use crate::state::navigation::{BACK, FORWARD};
use crate::state::VsrAppState;
use crate::theme::ThemePalette;
use crate::ui::icons;

const HEIGHT: f32 = 35.0;
const MENU_FONT: f32 = 13.0;
const NAV_WIDTH: f32 = 58.0;
const MIN_CENTER_WIDTH: f32 = 112.0;
const CONTROLS_WIDTH: f32 = 3.0 * 46.0;
const SIDEBAR: &str = "workbench.action.toggleSidebarVisibility";
const PANEL: &str = "workbench.action.togglePanel";
const SPLIT: &str = "workbench.action.splitEditor";
const RIGHT: &str = "workbench.action.splitEditorRight";
const DOWN: &str = "workbench.action.splitEditorDown";
const TOGGLE_LAYOUT: &str = "workbench.action.toggleEditorGroupLayout";
const LAYOUT_KEY: &str = if cfg!(target_os = "macos") { "Cmd+Alt+0" } else { "Shift+Alt+0" };

type Pending = Option<&'static str>;

enum Item {
    Command(&'static str, &'static str, &'static str),
    Submenu(&'static str, &'static [Item]),
    Separator,
}
use Item::{Command, Separator, Submenu};

const APPEARANCE: &[Item] = &[
    Command("Full Screen", "workbench.action.toggleFullScreen", "F11"),
    Command("Zen Mode", zen::TOGGLE, "Ctrl+K Z"),
    Separator,
    Command("Primary Side Bar", SIDEBAR, "Ctrl+B"),
    Command("Panel", PANEL, "Ctrl+J"),
    Command("Minimap", "editor.action.toggleMinimap", ""),
    Separator,
    Command("Zoom In", "workbench.action.zoomIn", "Ctrl+="),
    Command("Zoom Out", "workbench.action.zoomOut", "Ctrl+-"),
    Command("Reset Zoom", "workbench.action.zoomReset", "Ctrl+0"),
];

const MENUS: &[(&str, Key, &[Item])] = &[
    (
        "File",
        Key::F,
        &[
            Command("New Text File", "workbench.action.files.newUntitledFile", "Ctrl+N"),
            Separator,
            Command("Open File...", "workbench.action.files.openFile", "Ctrl+O"),
            Command("Open Notebook Editor", "jupyter.openNotebook", ""),
            Command("Open Folder...", "workbench.action.files.openFolder", "Ctrl+K Ctrl+O"),
            Command("Open Workspace from File...", "workbench.action.openWorkspace", ""),
            Command("Add Folder to Workspace...", "workbench.action.addRootFolder", ""),
            Command("Save Workspace", "workbench.action.saveWorkspace", ""),
            Command("Save Workspace As...", "workbench.action.saveWorkspaceAs", ""),
            Command("Open Recent...", "workbench.action.openRecent", "Ctrl+R"),
            Command("Reopen Closed Editor", "workbench.action.reopenClosedEditor", "Ctrl+Shift+T"),
            #[cfg(target_os = "linux")]
            Command("Open Remote Folder...", "remote.ssh.folder", ""),
            Separator,
            Command("Save", "workbench.action.files.save", "Ctrl+S"),
            Command("Save As...", "workbench.action.files.saveAs", "Ctrl+Shift+S"),
            Command("Save All", "workbench.action.files.saveAll", "Ctrl+K S"),
            Command(
                "Compare Active File with Saved",
                "workbench.files.action.compareWithSaved",
                "",
            ),
            Separator,
            Submenu(
                "Preferences",
                &[
                    Command("Settings", "workbench.action.openSettings", "Ctrl+,"),
                    Command("Profiles...", "workbench.profiles.actions.manageProfiles", ""),
                    Command(
                        "Keyboard Shortcuts",
                        "workbench.action.openGlobalKeybindings",
                        "Ctrl+K Ctrl+S",
                    ),
                    Command("Color Theme", "workbench.action.selectTheme", "Ctrl+K Ctrl+T"),
                    Command("Import Color Theme...", "workbench.action.importColorTheme", ""),
                ],
            ),
            Separator,
            Command("Close Editor", "workbench.action.closeActiveEditor", "Ctrl+W"),
            Command("Close All Editors", "workbench.action.closeAllEditors", "Ctrl+K Ctrl+W"),
            Separator,
            Command("Exit", "workbench.action.quit", "Ctrl+Q"),
        ],
    ),
    (
        "Edit",
        Key::E,
        &[
            Command("Undo", "undo", "Ctrl+Z"),
            Command("Redo", "redo", "Ctrl+Y"),
            Separator,
            Command("Find", "actions.find", "Ctrl+F"),
            Command("Replace", "editor.action.startFindReplaceAction", "Ctrl+H"),
            Separator,
            Command("Find in Files", "workbench.action.findInFiles", "Ctrl+Shift+F"),
            Command("Replace in Files", "workbench.action.replaceInFiles", "Ctrl+Shift+H"),
            Separator,
            Command("Toggle Line Comment", "editor.action.commentLine", "Ctrl+/"),
            Command("Add Line Comment", "editor.action.addCommentLine", "Ctrl+K Ctrl+C"),
            Command("Remove Line Comment", "editor.action.removeCommentLine", "Ctrl+K Ctrl+U"),
            Command("Toggle Block Comment", "editor.action.blockComment", "Ctrl+Shift+A"),
            Command("Format Document", "editor.action.formatDocument", "Shift+Alt+F"),
        ],
    ),
    (
        "Selection",
        Key::S,
        &[
            Command("Select All", "editor.action.selectAll", "Ctrl+A"),
            Command("Select Line", "editor.action.selectLine", "Ctrl+L"),
            Command("Select to Bracket", "editor.action.selectToBracket", ""),
            Command("Expand Selection", "editor.action.smartSelect.expand", selection_keys::EXPAND),
            Command("Shrink Selection", "editor.action.smartSelect.shrink", selection_keys::SHRINK),
            Separator,
            Command("Copy Line Up", "editor.action.copyLinesUpAction", selection_keys::COPY_UP),
            Command(
                "Copy Line Down",
                "editor.action.copyLinesDownAction",
                selection_keys::COPY_DOWN,
            ),
            Command("Move Line Up", "editor.action.moveLinesUpAction", "Alt+Up"),
            Command("Move Line Down", "editor.action.moveLinesDownAction", "Alt+Down"),
            Separator,
            Command("Add Cursor Above", "editor.action.insertCursorAbove", selection_keys::ABOVE),
            Command("Add Cursor Below", "editor.action.insertCursorBelow", selection_keys::BELOW),
            Command(
                "Add Cursors to Line Ends",
                "editor.action.insertCursorAtEndOfEachLineSelected",
                selection_keys::ENDS,
            ),
            Command("Add Next Occurrence", "editor.action.addSelectionToNextFindMatch", "Ctrl+D"),
            Command(
                "Select All Occurrences",
                "editor.action.selectHighlights",
                selection_keys::ALL,
            ),
        ],
    ),
    (
        "View",
        Key::V,
        &[
            Command("Command Palette...", "workbench.action.showCommands", "Ctrl+Shift+P"),
            Separator,
            Submenu("Appearance", APPEARANCE),
            Submenu(
                "Folding",
                &[
                    Command("Fold", "editor.fold", "Ctrl+Shift+["),
                    Command("Unfold", "editor.unfold", "Ctrl+Shift+]"),
                    Command("Fold Recursively", "editor.foldRecursively", "Ctrl+K Ctrl+["),
                    Command("Unfold Recursively", "editor.unfoldRecursively", "Ctrl+K Ctrl+]"),
                    Separator,
                    Submenu(
                        "Fold Level",
                        &[
                            Command("Fold Level 1", "editor.foldLevel1", "Ctrl+K Ctrl+1"),
                            Command("Fold Level 2", "editor.foldLevel2", "Ctrl+K Ctrl+2"),
                            Command("Fold Level 3", "editor.foldLevel3", "Ctrl+K Ctrl+3"),
                            Command("Fold Level 4", "editor.foldLevel4", "Ctrl+K Ctrl+4"),
                            Command("Fold Level 5", "editor.foldLevel5", "Ctrl+K Ctrl+5"),
                            Command("Fold Level 6", "editor.foldLevel6", "Ctrl+K Ctrl+6"),
                            Command("Fold Level 7", "editor.foldLevel7", "Ctrl+K Ctrl+7"),
                        ],
                    ),
                    Command("Fold All", "editor.foldAll", "Ctrl+K Ctrl+0"),
                    Command("Unfold All", "editor.unfoldAll", "Ctrl+K Ctrl+J"),
                ],
            ),
            Submenu(
                "Editor Layout",
                &[
                    Command("Split Right", RIGHT, ""),
                    Command("Split Down", DOWN, ""),
                    Command("Toggle Editor Group Layout", TOGGLE_LAYOUT, LAYOUT_KEY),
                    Separator,
                    Command("Reset Editor Group Sizes", group::RESET, "Ctrl+K ="),
                    Command("Expand Editor Group", group::EXPAND, ""),
                    Command("Toggle Maximize Editor Group", group::MAXIMIZE, "Ctrl+K Ctrl+M"),
                    Command("Move Editor Group Left", group::LEFT, "Ctrl+K Left"),
                    Command("Move Editor Group Right", group::RIGHT, "Ctrl+K Right"),
                    Command("Move Editor Group Up", group::UP, "Ctrl+K Up"),
                    Command("Move Editor Group Down", group::DOWN, "Ctrl+K Down"),
                    Separator,
                    Command(
                        "Focus First Editor Group",
                        "workbench.action.focusFirstEditorGroup",
                        "Ctrl+1",
                    ),
                    Command(
                        "Focus Second Editor Group",
                        "workbench.action.focusSecondEditorGroup",
                        "Ctrl+2",
                    ),
                    Command("Join All Editor Groups", "workbench.action.joinAllGroups", ""),
                ],
            ),
            Separator,
            Command("Explorer", "workbench.view.explorer", "Ctrl+Shift+E"),
            Command("Search", "workbench.view.search", "Ctrl+Shift+F"),
            Command("Source Control", "workbench.view.scm", "Ctrl+Shift+G"),
            Command("Run and Debug", "workbench.view.debug", "Ctrl+Shift+D"),
            Command("Extensions", "workbench.view.extensions", "Ctrl+Shift+X"),
            Separator,
            Command("Problems", "workbench.actions.view.problems", "Ctrl+Shift+M"),
            Command("Terminal", "workbench.action.terminal.toggleTerminal", "Ctrl+`"),
            Separator,
            Command("Word Wrap", "editor.action.toggleWordWrap", "Alt+Z"),
        ],
    ),
    (
        "Go",
        Key::G,
        &[
            Command("Back", BACK, "Alt+Left"),
            Command("Forward", FORWARD, "Alt+Right"),
            Separator,
            Command("Go to File...", "workbench.action.quickOpen", "Ctrl+P"),
            Command(
                "Quick Open in Workspace Folder...",
                "workbench.action.quickOpenInWorkspaceFolder",
                "",
            ),
            Command("Focus and Select Breadcrumbs", "breadcrumbs.focusAndSelect", "Ctrl+Shift+."),
            Command("Go to Symbol in Editor...", "workbench.action.gotoSymbol", "Ctrl+Shift+O"),
            Command("Go to Symbol in Workspace...", "workbench.action.showAllSymbols", "Ctrl+T"),
            Command("Go to Line/Column...", "workbench.action.gotoLine", "Ctrl+G"),
            Command("Go to Bracket", "editor.action.jumpToBracket", "Ctrl+Shift+\\"),
            Separator,
            Command("Go to Definition", "editor.action.revealDefinition", "F12"),
            Command("Go to Type Definition", "editor.action.goToTypeDefinition", ""),
            Command(
                "Go to Implementations",
                "editor.action.goToImplementation",
                navigation_keys::IMPLEMENTATION,
            ),
            Command("Go to References", "editor.action.findReferences", "Shift+F12"),
            Submenu(
                "Peek",
                &[
                    Command("Peek Definition", "editor.action.peekDefinition", "Alt+F12"),
                    Command("Peek Type Definition", "editor.action.peekTypeDefinition", ""),
                    Command(
                        "Peek Implementations",
                        "editor.action.peekImplementation",
                        navigation_keys::PEEK_IMPLEMENTATION,
                    ),
                ],
            ),
            Command("Show Code Lenses", "editor.action.showCodeLenses", ""),
            Separator,
            Command("Next Problem", "editor.action.marker.nextInFiles", "F8"),
            Command("Previous Problem", "editor.action.marker.prevInFiles", "Shift+F8"),
        ],
    ),
    (
        "Run",
        Key::R,
        &[
            Command("Start Debugging", "workbench.action.debug.start", "F5"),
            Command("Continue", "workbench.action.debug.continue", "F5"),
            Command("Stop Debugging", "workbench.action.debug.stop", "Shift+F5"),
            Separator,
            Command("Step Over", "workbench.action.debug.stepOver", "F10"),
            Command("Step Into", "workbench.action.debug.stepInto", "F11"),
            Command("Step Out", "workbench.action.debug.stepOut", "Shift+F11"),
            Separator,
            Command("Toggle Breakpoint", "editor.debug.action.toggleBreakpoint", "F9"),
            Separator,
            Command("Open Run and Debug", "workbench.view.debug", "Ctrl+Shift+D"),
        ],
    ),
    (
        "Terminal",
        Key::T,
        &[
            Command("New Terminal", "workbench.action.terminal.new", "Ctrl+Shift+`"),
            Command("New SSH Terminal...", "remote.ssh.terminal", ""),
            Command("Split Terminal", terminal::SPLIT, terminal::SPLIT_KEY),
            Command("Switch Terminal...", terminal::SWITCH, ""),
            Submenu(
                "Manage Terminal",
                &[
                    Command("Focus Next Pane", terminal::NEXT_PANE, terminal::NEXT_KEY),
                    Command("Focus Previous Pane", terminal::PREVIOUS_PANE, terminal::PREVIOUS_KEY),
                    Command("Unsplit Terminal", terminal::UNSPLIT, ""),
                    Command("Rename Terminal...", "workbench.action.terminal.rename", ""),
                    Command("Kill Active Terminal...", terminal::KILL, ""),
                ],
            ),
            Command("Test Explorer", "workbench.view.testing", ""),
            Command("Dev Containers...", "remote.containers", ""),
            Command("Run Task...", "workbench.action.tasks.runTask", ""),
            Command("Run Build Task", "workbench.action.tasks.build", "Ctrl+Shift+B"),
            Command("Run Test Task", "workbench.action.tasks.test", ""),
            Command("Rerun Last Task...", "workbench.action.tasks.reRunTask", ""),
            Command("Terminate Task", "workbench.action.tasks.terminate", ""),
            Command("Toggle Terminal", "workbench.action.terminal.toggleTerminal", "Ctrl+`"),
        ],
    ),
    (
        "Help",
        Key::H,
        &[
            Command("Welcome", "workbench.action.showWelcomePage", ""),
            Command("Show All Commands", "workbench.action.showCommands", "F1"),
            Separator,
            Command("Check for Updates...", "update.checkForUpdate", ""),
            Command("About", "workbench.action.showAboutDialog", ""),
        ],
    ),
];

/// Reserve the whole strip once. Controls use absolute positions so their
/// widths, hover states and popups never alter the panel's height.
pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let p = &state.palette;
    let (bar, background) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::click_and_drag());
    let painter = ui.painter_at(bar);
    painter.rect_filled(bar, 0, p.title_bar_bg);
    painter.rect_filled(
        Rect::from_min_max(bar.left_bottom() - vec2(0.0, 1.0), bar.right_bottom()),
        0,
        p.title_bar_border,
    );

    let mut pending = None;
    // Keep the native window controls reachable even while a desktop is
    // switching to full screen or if a window manager declines that request.
    let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(state.full_screen));
    let custom_controls = cfg!(any(target_os = "linux", target_os = "windows")) && !full;
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    let mut right = bar.right();
    if custom_controls {
        right -= CONTROLS_WIDTH;
        window_controls(ui, bar, p, maximized, &mut pending);
        if background.double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if background.drag_started_by(PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
    }

    if state.zen.is_some() {
        let room = (right - bar.left() - 12.).max(1.);
        let width = room.min(185.);
        let label = if room >= 180. { "Exit Zen Mode  ·  Esc Esc" } else { "Exit Zen Mode" };
        let exit = Rect::from_min_size(bar.min + vec2(6., 5.), vec2(width, HEIGHT - 10.));
        // Claim both click and drag ahead of the title strip, just like
        // the adjacent window controls. A drag here must not move the window.
        let button = ui
            .interact(exit, ui.id().with(zen::TOGGLE), Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        let style = ui.style().interact(&button);
        let painter = ui.painter_at(exit);
        painter.rect(
            exit,
            style.corner_radius,
            style.weak_bg_fill,
            style.bg_stroke,
            StrokeKind::Inside,
        );
        painter.text(
            exit.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(MENU_FONT),
            style.text_color(),
        );
        if button.clicked() && !crate::app::modal_input_active(state, &ctx) {
            pending = Some(zen::TOGGLE);
        }
        if let Some(toast) = &state.status_toast {
            if room - width > 40. {
                let area = Rect::from_min_max(
                    pos2(exit.right() + 8., exit.top()),
                    pos2(right - 6., exit.bottom()),
                );
                let text = crate::ui::review::text(&toast.message);
                let fg = match toast.level {
                    vsr_core::NotificationLevel::Error => p.error_fg,
                    vsr_core::NotificationLevel::Warning => p.warning_fg,
                    vsr_core::NotificationLevel::Info => p.title_bar_fg,
                };
                ui.put(area, egui::Label::new(RichText::new(text.as_ref()).color(fg)).truncate())
                    .on_hover_text(text.as_ref());
            }
            ctx.request_repaint_after(
                toast.expires_at.saturating_duration_since(std::time::Instant::now()),
            );
        }
        if let Some(command) = pending {
            execute_command(state, &ctx, command);
        }
        return;
    }

    let mut left = bar.left();
    if !state.full_screen {
        logo(&painter, pos2(left + 17.5, bar.center().y));
        left += 35.0;
    }
    let mut menus = egui::menu::BarState::load(&ctx, ui.id());
    let layout_width = if bar.width() >= 525.0 { 108.0 } else { 30.0 };
    right -= layout_width;
    // Reserve the command center and navigation as a unit. Less frequently
    // used menus stay available under More and through their Alt shortcuts.
    let target = (bar.width() * 0.38 + 2.0).clamp(MIN_CENTER_WIDTH, 602.0);
    let center_x = bar.center().x + 26.0;
    let menu_room = (center_x - 0.5 * target - left - NAV_WIDTH - 8.0)
        .min(right - left - NAV_WIDTH - MIN_CENTER_WIDTH - 16.0)
        .max(38.0);
    left += menu_bar(ui, state, &mut menus, pos2(left, bar.center().y), menu_room, &mut pending);

    let start = left + NAV_WIDTH + 8.0;
    let end = right - 8.0;
    let width = target.min(end - start);
    if width >= 32.0 {
        let x = (center_x - width / 2.0).clamp(start, (end - width).max(start)).round();
        let center = Rect::from_min_size(pos2(x, bar.center().y - 12.0), vec2(width.round(), 24.0));
        if command_center(ui, state, center) {
            pending = Some("workbench.action.quickOpen");
        }
        for (offset, glyph, command, hint) in
            [(47.0, '\u{ea9b}', BACK, "Back"), (21.0, '\u{ea9c}', FORWARD, "Forward")]
        {
            let at = pos2(x - offset, bar.center().y);
            if icon_button(ui, state, at, glyph, command, hint, state.can_navigate(command)) {
                pending = Some(command);
            }
        }
    }

    if layout_width > 30.0 {
        for (offset, glyph, command, hint) in [
            (
                37.0,
                if state.sidebar_visible { '\u{ebf3}' } else { '\u{ec02}' },
                SIDEBAR,
                "Toggle Primary Side Bar (Ctrl+B)",
            ),
            (
                63.0,
                if state.panel_visible { '\u{ebf2}' } else { '\u{ec01}' },
                PANEL,
                "Toggle Panel (Ctrl+J)",
            ),
            if state.group_maximized {
                (89.0, '\u{eabb}', group::MAXIMIZE, "Restore Editor Group Sizes")
            } else {
                (
                    89.0,
                    '\u{eb56}',
                    SPLIT,
                    if state.split_editor {
                        "Join Editors (Ctrl+\\)"
                    } else {
                        "Split Editor Right (Ctrl+\\)"
                    },
                )
            },
        ] {
            let enabled = command != SPLIT || !state.tabs.is_empty();
            if icon_button(
                ui,
                state,
                pos2(right + offset, bar.center().y),
                glyph,
                command,
                hint,
                enabled,
            ) {
                pending = Some(command);
            }
        }
    }
    let at = pos2(right + 11.0, bar.center().y);
    let layout = ui.interact(
        Rect::from_center_size(at, vec2(22.0, 22.0)),
        ui.id().with("layout"),
        Sense::click_and_drag(),
    );
    let open = menus
        .bar_menu(&layout, |ui| {
            show_items(ui, state, APPEARANCE, &mut pending);
            show_items(
                ui,
                state,
                &[
                    Separator,
                    Command("Split Editor Right", RIGHT, ""),
                    Command("Split Editor Down", DOWN, ""),
                    Command("Toggle Editor Group Layout", TOGGLE_LAYOUT, LAYOUT_KEY),
                    Command("Join All Editor Groups", "workbench.action.joinAllGroups", ""),
                ],
                &mut pending,
            );
        })
        .is_some();
    if layout.hovered() || open {
        painter.rect_filled(layout.rect, 5, p.list_hover_bg);
    }
    icons::codicon(&painter, at, '\u{ebeb}', 16.0, p.title_bar_fg);
    if !open {
        layout.on_hover_text("Customize Layout");
    }
    // egui 0.31 menu bars do not participate in Memory::any_popup_open.
    if menus.is_some() {
        crate::ui::sidebar::pause_explorer(state, &ctx);
    }
    menus.store(&ctx, ui.id());

    if let Some(command) = pending {
        execute_command(state, &ctx, command);
    }
}

fn logo(painter: &egui::Painter, center: Pos2) {
    // The two paths in packaging/linux/vsrustium.svg use a 128 × 128 view box.
    let point = |x: f32, y: f32| center + vec2(x - 64.0, y - 64.0) / 8.0;
    painter.rect_filled(
        Rect::from_min_max(point(4.0, 4.0), point(124.0, 124.0)),
        3,
        Color32::from_rgb(25, 33, 50),
    );
    let teal = Color32::from_rgb(98, 217, 198);
    // Split the concave V into two convex polygons.
    for (outer, inner, tip) in [(22.0, 41.0, 56.0), (106.0, 87.0, 72.0)] {
        painter.add(egui::Shape::convex_polygon(
            vec![
                point(outer, 33.0),
                point(inner, 33.0),
                point(64.0, 84.0),
                point(64.0, 106.0),
                point(tip, 106.0),
            ],
            teal,
            Stroke::NONE,
        ));
    }
    painter.add(egui::Shape::convex_polygon(
        vec![point(51.0, 33.0), point(77.0, 33.0), point(64.0, 62.0)],
        Color32::from_rgb(255, 176, 83),
        Stroke::NONE,
    ));
}

fn window_controls(ui: &Ui, bar: Rect, p: &ThemePalette, maximized: bool, pending: &mut Pending) {
    let (maximize, label) =
        if maximized { ('\u{eabb}', "Restore") } else { ('\u{eab9}', "Maximize") };
    for (index, (glyph, hint)) in
        [('\u{eaba}', "Minimize"), (maximize, label), ('\u{eab8}', "Close")].into_iter().enumerate()
    {
        let rect = Rect::from_min_size(
            pos2(bar.right() - CONTROLS_WIDTH + index as f32 * 46.0, bar.top()),
            vec2(46.0, HEIGHT),
        );
        let button = ui.interact(rect, ui.id().with(("window", index)), Sense::click_and_drag());
        let close_hover = index == 2 && button.hovered();
        if button.hovered() {
            let color = if close_hover { Color32::from_rgb(211, 18, 34) } else { p.list_hover_bg };
            ui.painter().rect_filled(rect, 0, color);
        }
        let color = if close_hover { Color32::WHITE } else { p.title_bar_fg };
        icons::codicon(ui.painter(), rect.center(), glyph, 16.0, color);
        if button.on_hover_text(hint).clicked() {
            match index {
                0 => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
                1 => ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                _ => *pending = Some("workbench.action.quit"),
            }
        }
    }
}

fn icon_button(
    ui: &Ui,
    state: &VsrAppState,
    at: Pos2,
    glyph: char,
    command: &str,
    hint: &str,
    enabled: bool,
) -> bool {
    let p = &state.palette;
    let rect = Rect::from_center_size(at, vec2(22.0, 22.0));
    let button = ui.interact(rect, ui.id().with(hint), Sense::click_and_drag());
    if enabled && button.hovered() {
        ui.painter().rect_filled(rect, 5, p.list_hover_bg);
    }
    let color = if enabled { p.title_bar_fg } else { p.title_bar_fg.gamma_multiply(0.4) };
    icons::codicon(ui.painter(), at, glyph, 16.0, color);
    if enabled && button.hovered() && matches!(command, BACK | FORWARD) {
        if let Some(keys) = crate::keybindings::hint(&state.keybindings, command, "") {
            return button.on_hover_text(format!("{hint} ({keys})")).clicked();
        }
    }
    enabled && button.on_hover_text(hint).clicked()
}

fn workspace_title(state: &VsrAppState) -> String {
    if let Some(name) = state.workspace_file.as_deref().and_then(|path| path.file_stem()) {
        return format!("{} (Workspace)", name.to_string_lossy());
    }
    if state.folders.len() > 1 {
        return "Untitled (Workspace)".into();
    }
    state
        .workspace_root
        .as_deref()
        .and_then(|path| path.file_name())
        .map_or_else(|| "VSRustium".into(), |name| name.to_string_lossy().into_owned())
}

fn command_center(ui: &Ui, state: &VsrAppState, rect: Rect) -> bool {
    let p = &state.palette;
    let button = ui.interact(rect, ui.id().with("quick_open"), Sense::click_and_drag());
    let (bg, border) = if button.hovered() {
        (p.list_hover_bg, p.title_bar_fg.gamma_multiply(0.4))
    } else {
        (p.command_center_bg, p.command_center_border)
    };
    let painter = ui.painter_at(rect);
    painter.rect(rect, 6, bg, Stroke::new(1.0_f32, border), StrokeKind::Inside);

    let mut job = egui::text::LayoutJob::simple_singleline(
        workspace_title(state),
        FontId::proportional(MENU_FONT),
        p.title_bar_fg,
    );
    job.wrap.max_width = (rect.width() - 16.0).max(0.0);
    job.wrap.max_rows = 1;
    let label = painter.layout_job(job);
    if rect.width() >= 56.0 {
        painter.galley(
            rect.left_center() + vec2(8.0, -label.size().y / 2.0),
            label,
            p.title_bar_fg,
        );
    } else {
        icons::codicon(
            &painter,
            rect.center(),
            '\u{ea6d}',
            14.0,
            p.title_bar_fg.gamma_multiply(0.8),
        );
    }
    button.on_hover_text("Search files by name (Ctrl+P)").clicked()
}

#[test]
fn workspace_title_survives_reordering_and_preserves_a_dotted_stem() {
    let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
    state.workspace_root = Some("client".into());
    assert_eq!(workspace_title(&state), "client");
    state.folders = vec![("client".into(), "Client".into()), ("server".into(), "Service".into())];
    assert_eq!(workspace_title(&state), "Untitled (Workspace)");
    state.workspace_file = Some("Orbit.Δ.code-workspace".into());
    for primary in ["client", "server"] {
        state.workspace_root = Some(primary.into());
        assert_eq!(workspace_title(&state), "Orbit.Δ (Workspace)");
        state.folders.reverse();
    }
}

fn shortcuts_enabled(state: &VsrAppState, ctx: &egui::Context) -> bool {
    // Find can claim focus later this frame, before its TextEdit exists.
    !(crate::app::modal_input_active(state, ctx)
        || (state.find_bar.open && state.find_bar.request_focus)
        || crate::app::editing_text_field(ctx))
}

/// Title bar shortcuts run after keybinding dispatch and cannot advertise
/// themselves through the matcher. Keep the menu keys in one place.
pub(crate) fn alt_shortcut(key: &str) -> Option<String> {
    MENUS.iter().find_map(|&(name, menu_key, _)| {
        (crate::app::keybinding_key(menu_key) == key).then(|| format!("{name} menu"))
    })
}

fn menu_bar(
    ui: &Ui,
    state: &VsrAppState,
    menus: &mut egui::menu::BarState,
    start: Pos2,
    room: f32,
    pending: &mut Pending,
) -> f32 {
    let p = &state.palette;
    let font = FontId::proportional(MENU_FONT);
    let widths: Vec<_> = MENUS
        .iter()
        .map(|(name, _, _)| {
            ui.painter()
                .layout_no_wrap((*name).into(), font.clone(), p.title_bar_fg)
                .size()
                .x
                .ceil()
                + 16.0
        })
        .collect();
    let mut count = MENUS.len();
    let mut total = widths.iter().sum::<f32>();
    if total > room {
        total += 38.0;
        while count > 0 && total > room {
            count -= 1;
            total -= widths[count];
        }
    }
    let mut x = start.x;
    let shortcuts = shortcuts_enabled(state, ui.ctx());
    for (index, &(name, key, items)) in MENUS.iter().enumerate() {
        let visible = index < count;
        let shortcut = shortcuts && ui.ctx().input_mut(|i| super::consume_alt_letter(i, key));
        let id = ui.id().with(name);
        if !visible && !shortcut && !menus.as_ref().is_some_and(|root| root.id == id) {
            continue;
        }
        let width = if visible { widths[index] } else { 38.0 };
        let rect = Rect::from_min_size(pos2(x, start.y - 11.0), vec2(width, 22.0));
        let button = ui.interact(rect, id, Sense::click_and_drag());
        if shortcut {
            // Alt+letter and Escape can arrive together. In that case egui
            // closes the menu before the bar state can report it as open.
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                crate::ui::sidebar::pause_explorer(state, ui.ctx());
            }
            menus.replace(egui::menu::MenuRoot::new(rect.left_bottom(), button.id));
        }
        let open = menus.bar_menu(&button, |ui| show_items(ui, state, items, pending)).is_some();
        if open || button.hovered() {
            ui.painter().rect_filled(rect, 5, p.list_hover_bg);
        }
        if !visible {
            icons::codicon(ui.painter(), rect.center(), '\u{ea7c}', 16.0, p.title_bar_fg);
            return total;
        }
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, name, font.clone(), p.title_bar_fg);
        x += widths[index];
    }
    if count < MENUS.len() {
        let rect = Rect::from_min_size(pos2(x, start.y - 11.0), vec2(38.0, 22.0));
        let button = ui.interact(rect, ui.id().with("more"), Sense::click_and_drag());
        let open = menus
            .bar_menu(&button, |ui| {
                style_menu(ui, p);
                for (name, _, items) in &MENUS[count..] {
                    ui.menu_button(RichText::new(*name).size(MENU_FONT), |ui| {
                        show_items(ui, state, items, pending)
                    });
                }
            })
            .is_some();
        if open || button.hovered() {
            ui.painter().rect_filled(rect, 5, p.list_hover_bg);
        }
        icons::codicon(
            ui.painter(),
            rect.center(),
            if count == 0 { '\u{eb94}' } else { '\u{ea7c}' },
            16.0,
            p.title_bar_fg,
        );
    }
    total
}

fn style_menu(ui: &mut Ui, p: &ThemePalette) {
    ui.set_width(268.0);
    let style = ui.style_mut();
    style.spacing.interact_size.y = 26.0;
    style.spacing.button_padding = vec2(22.0, 0.0);
    style.spacing.item_spacing = vec2(26.0, 0.0);
    style.visuals.override_text_color = None;
    let widgets = &mut style.visuals.widgets;
    widgets.inactive.fg_stroke.color = p.foreground;
    widgets.noninteractive.bg_stroke.color = p.border;
    for visual in [&mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
        visual.weak_bg_fill = p.accent;
        visual.bg_stroke = Stroke::NONE;
        visual.fg_stroke.color = p.accent_foreground;
        visual.corner_radius = CornerRadius::same(4);
        visual.expansion = 0.0;
    }
}

fn show_items(ui: &mut Ui, state: &VsrAppState, items: &[Item], pending: &mut Pending) {
    style_menu(ui, &state.palette);
    let debugging = state.dap_host.has_session();
    let paused = debugging && state.debug.dap_state == Some(vsr_lsp::DapState::Stopped);
    for item in items {
        let (name, action, shortcut, enabled, checked) = match *item {
            Separator => {
                ui.add(egui::Separator::default().spacing(11.0));
                continue;
            }
            Submenu(name, items) => {
                ui.menu_button(RichText::new(name).size(MENU_FONT), |ui| {
                    show_items(ui, state, items, pending)
                });
                continue;
            }
            Command(name, id, shortcut) => {
                let enabled = match id {
                    BACK | FORWARD => state.can_navigate(id),
                    "workbench.action.debug.start" => !debugging && !state.task_runner.prelaunch(),
                    "workbench.action.debug.stop" => {
                        debugging
                            || state.task_runner.prelaunch()
                            || state.debug.launch.reviewing()
                            || state.debug.container.reviewing()
                    }
                    "workbench.action.debug.continue"
                    | "workbench.action.debug.stepOver"
                    | "workbench.action.debug.stepInto"
                    | "workbench.action.debug.stepOut" => paused,
                    id if super::code_editor::commands::is_fold_chord(id) => state
                        .active_doc()
                        .is_some_and(|doc| id == "editor.unfoldAll" || doc.cursors.len() == 1),
                    "workbench.action.files.save"
                    | "workbench.action.files.saveAs"
                    | "editor.fold"
                    | "editor.unfold"
                    | "editor.action.showCodeLenses"
                    | "editor.action.marker.nextInFiles"
                    | "editor.action.marker.prevInFiles"
                    | "workbench.action.showAllSymbols"
                    | "editor.debug.action.toggleBreakpoint"
                    | "undo"
                    | "redo"
                    | "actions.find" => state.active_doc().is_some(),
                    "workbench.action.closeActiveEditor"
                    | "workbench.action.closeAllEditors"
                    | "workbench.action.focusFirstEditorGroup"
                    | "workbench.action.focusSecondEditorGroup"
                    | RIGHT
                    | DOWN => !state.tabs.is_empty(),
                    id if group::is_move(id) => {
                        if !state.split_editor || id != state.group_move_command() {
                            continue;
                        }
                        true
                    }
                    group::RESET
                    | group::EXPAND
                    | group::MAXIMIZE
                    | TOGGLE_LAYOUT
                    | "workbench.action.joinAllGroups" => state.split_editor,
                    "workbench.action.files.saveAll" => state.has_dirty_tabs(),
                    "workbench.files.action.compareWithSaved" => {
                        crate::compare_saved::eligible(state).is_ok()
                    }
                    _ => true,
                };
                let checked = match id {
                    SIDEBAR => state.sidebar_visible,
                    PANEL => state.panel_visible,
                    RIGHT => state.split_editor && !state.split_layout.stacked,
                    DOWN => state.split_editor && state.split_layout.stacked,
                    group::MAXIMIZE => state.group_maximized,
                    "workbench.action.toggleFullScreen" => state.full_screen,
                    "editor.action.toggleMinimap" => state.settings.editor_minimap_enabled,
                    "editor.action.toggleWordWrap" => {
                        state.settings.editor_word_wrap != vsr_config::WordWrap::Off
                    }
                    _ => false,
                };
                (name, id, shortcut, enabled, checked)
            }
        };
        let binding = crate::keybindings::hint(&state.keybindings, action, shortcut);
        let shortcut = binding.as_deref().unwrap_or_default();
        let row = Button::new(RichText::new(name).size(MENU_FONT))
            .wrap_mode(egui::TextWrapMode::Extend)
            .shortcut_text(RichText::new(shortcut).size(MENU_FONT));
        let response = ui.add_enabled(enabled, row);
        if checked {
            let color = ui.style().interact(&response).text_color();
            icons::codicon(
                ui.painter(),
                response.rect.left_center() + vec2(11.0, 0.0),
                '\u{eab2}',
                14.0,
                color,
            );
        }
        if response.clicked() {
            *pending = Some(action);
            ui.close_menu();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Overlay;
    use egui::{Context, Event, Modifiers, RawInput};

    fn setup() -> (Context, VsrAppState) {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        state.new_untitled_tab();
        (ctx, state)
    }

    fn alt(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::ALT,
        }
    }

    fn frame(
        ctx: &Context,
        state: &mut VsrAppState,
        width: f32,
        events: Vec<Event>,
    ) -> Option<&'static str> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 550.))),
            events,
            ..Default::default()
        };
        let mut menu = None;
        let _ = ctx.run(input, |ctx| {
            egui::TopBottomPanel::top("title").exact_height(HEIGHT).show(ctx, |ui| {
                show(state, ui);
                let menus = egui::menu::BarState::load(ctx, ui.id());
                menu = menus.as_ref().and_then(|root| {
                    MENUS
                        .iter()
                        .find_map(|&(name, _, _)| (ui.id().with(name) == root.id).then_some(name))
                });
            });
            if state.find_bar.open {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::ui::code_editor::show(state, ui, 0, true);
                });
            }
        });
        menu
    }

    #[test]
    fn alt_letters_drop_only_the_immediate_platform_echo_in_both_find_fields_and_editor() {
        for replace in [false, true] {
            let (ctx, mut state) = setup();
            state.find_bar.open = true;
            state.find_bar.show_replace = replace;
            state.find_bar.query = "delta".into();
            state.find_bar.replace_text = "other".into();
            state.find_bar.request_focus = true;
            for _ in 0..2 {
                frame(&ctx, &mut state, 900., vec![]);
            }
            assert!(crate::app::editing_text_field(&ctx));
            for (key, text) in [(Key::R, "r"), (Key::C, "C"), (Key::W, "w")] {
                let events = vec![alt(key), Event::Text(text.into())];
                assert_eq!(frame(&ctx, &mut state, 900., events), None);
                assert_eq!(state.find_bar.query, "delta");
                assert_eq!(state.find_bar.replace_text, "other");
            }
            assert!(
                state.find_bar.use_regex
                    && state.find_bar.whole_word
                    && state.find_bar.case_sensitive
            );
        }
        for width in [400., 1200.] {
            let (ctx, mut state) = setup();
            frame(&ctx, &mut state, width, vec![]);
            assert_eq!(
                frame(&ctx, &mut state, width, vec![alt(Key::R), Event::Text("r".into())]),
                Some("Run")
            );
            assert!(!state.active_doc().unwrap().is_dirty());
        }
    }

    #[test]
    fn alt_letters_leave_unrelated_text_pastes_and_altgr_intact() {
        let ctx = Context::default();
        let mut release = alt(Key::R);
        if let Event::Key { pressed, .. } = &mut release {
            *pressed = false;
        }
        let mut altgr = alt(Key::R);
        if let Event::Key { modifiers, .. } = &mut altgr {
            modifiers.ctrl = true;
        }
        let keep = vec![
            Event::Text("λ".into()),
            Event::Text("r".into()),
            Event::Paste("r".into()),
            release,
            altgr,
            Event::Text("r".into()),
        ];
        let events = [vec![alt(Key::R)], keep.clone()].concat();
        let _ = ctx.run(RawInput { events, ..Default::default() }, |ctx| {
            ctx.input_mut(|input| {
                assert!(crate::ui::consume_alt_letter(input, Key::R));
                assert_eq!(input.events, keep);
            });
        });
    }

    #[test]
    fn alt_r_reaches_find_and_replace_before_the_run_menu() {
        for replace in [false, true] {
            let (ctx, mut state) = setup();
            state.find_bar.open = true;
            state.find_bar.show_replace = replace;
            state.find_bar.query = "abc".into();
            state.find_bar.request_focus = true;
            assert!(!shortcuts_enabled(&state, &ctx));
            for _ in 0..2 {
                frame(&ctx, &mut state, 900., vec![]);
            }
            assert!(crate::app::editing_text_field(&ctx));
            assert_eq!(frame(&ctx, &mut state, 900., vec![alt(Key::R)]), None);
            assert!(state.find_bar.use_regex);
            state.overlay = Overlay::CommandPalette;
            assert_eq!(frame(&ctx, &mut state, 900., vec![alt(Key::R)]), None);
            assert!(state.find_bar.use_regex);
        }
    }

    #[test]
    fn title_shortcuts_leave_text_fields_overlays_and_modals_in_control() {
        let (ctx, mut state) = setup();
        let check = |ui: &mut Ui, state: &mut VsrAppState| {
            ui.input_mut(|i| i.events.extend([alt(Key::F), alt(Key::ArrowLeft)]));
            show(state, ui);
            assert!(egui::menu::BarState::load(ui.ctx(), ui.id()).is_none());
            assert!(ui.input(|i| i.key_pressed(Key::F) && i.key_pressed(Key::ArrowLeft)));
        };
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let field = ui.text_edit_singleline(&mut String::new());
                field.request_focus();
                check(ui, &mut state);
                field.surrender_focus();
            });
            egui::Modal::new("dialog".into()).show(ctx, |ui| {
                ui.label("Confirm");
            });
        });
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(ctx.memory(|m| m.top_modal_layer().is_some()));
            egui::CentralPanel::default().show(ctx, |ui| check(ui, &mut state));
        });
        state.overlay = Overlay::QuickOpen;
        assert_eq!(frame(&ctx, &mut state, 900., vec![alt(Key::F)]), None);
    }

    #[test]
    fn title_shortcuts_open_visible_and_overflow_menus_without_a_second_alt_handler() {
        for width in [400., 1200.] {
            let (ctx, mut state) = setup();
            frame(&ctx, &mut state, width, vec![]);
            let second = state.new_untitled_tab();
            // A disabled or rebound shortcut must not run a second time here.
            frame(&ctx, &mut state, width, vec![alt(Key::ArrowLeft)]);
            assert_eq!(state.active_tab, Some(second));
            assert_eq!(frame(&ctx, &mut state, width, vec![alt(Key::R)]), Some("Run"));
        }
    }

    #[test]
    fn command_center_reserves_navigation_and_opens_quick_input_from_its_far_edge() {
        let (ctx, mut state) = setup();
        let paint = |state: &mut VsrAppState, events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1360., 690.))),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::TopBottomPanel::top("title")
                    .exact_height(HEIGHT)
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| show(state, ui));
            })
        };
        let frame = paint(&mut state, vec![]);
        let field = frame
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(r)
                    if r.fill == state.palette.command_center_bg && r.rect.height() == 24. =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("visible command center");
        assert!(field.width() >= 510. && field.right() < 1000.);
        let at = field.right_center() - vec2(10., 0.);
        for pressed in [true, false] {
            let _ = paint(
                &mut state,
                vec![
                    Event::PointerMoved(at),
                    Event::PointerButton {
                        pos: at,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(matches!(state.overlay, Overlay::QuickOpen));
    }

    #[test]
    fn navigation_buttons_replay_the_same_history_in_compact_and_wide_windows() {
        for width in [400., 1200.] {
            let (ctx, mut state) = setup();
            let first = state.active_tab;
            let second = state.new_untitled_tab();
            let paint = |state: &mut VsrAppState, events| {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 550.))),
                    events,
                    ..Default::default()
                };
                ctx.run(input, |ctx| {
                    egui::TopBottomPanel::top("title")
                        .exact_height(HEIGHT)
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| show(state, ui));
                })
            };
            for (glyph, expected) in [("\u{ea9b}", first), ("\u{ea9c}", Some(second))] {
                let pos = paint(&mut state, vec![])
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == glyph => {
                            Some(t.visual_bounding_rect().center())
                        }
                        _ => None,
                    })
                    .expect("navigation button");
                let _ = paint(&mut state, vec![Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    let _ = paint(
                        &mut state,
                        vec![Event::PointerButton {
                            pos,
                            pressed,
                            button: PointerButton::Primary,
                            modifiers: Modifiers::NONE,
                        }],
                    );
                }
                assert_eq!(state.active_tab, expected);
            }
        }
    }
}
