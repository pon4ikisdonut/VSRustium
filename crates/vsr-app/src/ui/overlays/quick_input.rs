//! Shared Quick Input field. The editable prefix selects the provider.
use std::path::{Path, PathBuf};

use egui::{
    pos2, vec2, Align, Color32, Context, FontId, Id, Key, Modifiers, Rect, ScrollArea, Sense,
    Stroke, StrokeKind, Ui,
};
use vsr_core::{builtin_commands, NotificationLevel, Position};

use crate::{
    actions::execute_command,
    state::{Overlay, VsrAppState},
    theme::{hex_to_color32, ThemePalette},
    ui::icons,
};

const ROW: f32 = 22.;
const FIELD: f32 = 26.;

struct ExtensionTheme {
    root: PathBuf,
    entry: PathBuf,
}

fn resolve_theme(
    label: &str,
    path: Option<&ExtensionTheme>,
) -> anyhow::Result<vsr_config::ColorTheme> {
    let mut theme = match path {
        Some(file) => vsr_config::load_extension_theme(&file.root, &file.entry)?,
        None => vsr_config::find_theme(label),
    };
    theme.name = label.to_owned();
    Ok(theme)
}

enum Action {
    Command(String),
    Activate { package: String, command: String },
    Folder(PathBuf),
    Checkout,
    Theme(Option<ExtensionTheme>),
    File(PathBuf, Option<Position>),
    Tab(u64),
    Line(Position),
}

struct Item {
    label: String,
    detail: String,
    keys: Option<String>,
    icon: Option<char>,
    action: Action,
}

impl Item {
    fn new(label: String, action: Action) -> Self {
        Self { label, detail: String::new(), keys: None, icon: None, action }
    }

    fn run(self, state: &mut VsrAppState, ctx: &Context) {
        match self.action {
            Action::Folder(path) => crate::multi::guard::open(state, ctx, path),
            Action::Command(id) => execute_command(state, ctx, &id),
            Action::Activate { package, command } => {
                crate::host::activate_command(state, &package, &command)
            }
            Action::Checkout => {
                if state.git.current.snapshot.status.branch.as_deref() != Some(&self.label) {
                    crate::actions::spawn_git_op(
                        state,
                        crate::actions::GitOp::Checkout(self.label),
                    );
                }
            }
            Action::Tab(id) => state.select_tab(id),
            Action::File(path, Some(pos)) => {
                state.open_file_at(&path, pos.line + 1, pos.character + 1)
            }
            Action::File(path, None) => {
                state.open_file(&path);
            }
            Action::Theme(path) => {
                match resolve_theme(&self.label, path.as_ref()).and_then(|theme| {
                    crate::ui::settings_view::save_theme(state, ctx, &self.label)?;
                    Ok(theme)
                }) {
                    Ok(mut theme) => {
                        theme.customize(&state.settings.extra);
                        state.settings.workbench_color_theme = self.label;
                        state.palette = ThemePalette::from_theme(&theme);
                        state.theme = theme;
                    }
                    Err(err) => state.toast(NotificationLevel::Error, format!("Theme: {err}")),
                }
            }
            Action::Line(pos) => {
                if let Some(doc) = state.active_doc_mut() {
                    let ch = doc.buffer.pos_to_char(pos);
                    doc.cursors = vec![vsr_editor::Cursor::collapsed(ch)];
                    doc.scroll.first_visible_line = pos.line.saturating_sub(5);
                    state.editor_focused = true;
                    state.terminal_focused = false;
                }
            }
        }
    }
}

// Parse from the right so drive letters and colons in paths remain intact.
// Convert to zero-based editor coordinates only once.
fn split_location(text: &str) -> (&str, Option<Position>) {
    let Some((head, last)) = text.rsplit_once(':') else { return (text, None) };
    let Ok(value) = last.trim().parse::<usize>() else { return (text, None) };
    if let Some((name, line)) = head.rsplit_once(':') {
        if let Ok(line) = line.trim().parse::<usize>() {
            return (name, Some(Position::new(line.saturating_sub(1), value.saturating_sub(1))));
        }
    }
    (head, Some(Position::new(value.saturating_sub(1), 0)))
}

// Return UTF-8 byte ranges suitable for slicing the display label.
fn matches(label: &str, needle: &str) -> Option<Vec<std::ops::Range<usize>>> {
    if needle.is_empty() {
        return Some(Vec::new());
    }
    if label.is_ascii() && needle.is_ascii() {
        if let Some(start) = label.to_ascii_lowercase().find(&needle.to_ascii_lowercase()) {
            return Some(std::iter::once(start..start + needle.len()).collect());
        }
    }
    let mut chars = label.char_indices();
    let mut ranges = Vec::<std::ops::Range<usize>>::new();
    for target in needle.chars() {
        let (i, ch) = chars.find(|(_, ch)| ch.to_lowercase().eq(target.to_lowercase()))?;
        if let Some(last) = ranges.last_mut().filter(|r| r.end == i) {
            last.end += ch.len_utf8();
        } else {
            ranges.push(i..i + ch.len_utf8());
        }
    }
    Some(ranges)
}

struct Results<'a> {
    items: Vec<Item>,
    filter: &'a str,
    empty: String,
}

fn results<'a>(state: &VsrAppState, query: &'a str) -> Results<'a> {
    let mut out =
        Results { items: Vec::new(), filter: query.trim(), empty: "No matching results.".into() };
    if state.overlay == Overlay::RecentFolders {
        out.empty = "No matching recent folders.".into();
        for entry in state.recent_workspaces.entries() {
            let detail = entry.path.display().to_string();
            if matches(&entry.name, out.filter).is_none() && matches(&detail, out.filter).is_none()
            {
                continue;
            }
            let mut item = Item::new(entry.name.clone(), Action::Folder(entry.path.clone()));
            item.detail = detail;
            out.items.push(item);
        }
    } else if state.overlay == Overlay::BranchPicker {
        out.empty = if state.git.current.root.is_none() {
            "Open a Git repository to switch branches.".into()
        } else {
            "No matching local branches.".into()
        };
        for branch in &state.git.current.snapshot.branches {
            if branch.is_remote || matches(&branch.name, out.filter).is_none() {
                continue;
            }
            let mut item = Item::new(branch.name.clone(), Action::Checkout);
            item.icon = Some(if branch.is_current { '\u{eab2}' } else { '\u{ea68}' });
            item.detail = if branch.is_current {
                "Current".to_owned()
            } else {
                branch.upstream.clone().unwrap_or_default()
            };
            out.items.push(item);
        }
    } else if matches!(state.overlay, Overlay::ThemePicker) {
        static NAMES: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
            vsr_config::builtin_themes().into_iter().map(|t| t.name).collect()
        });
        let themes = NAMES.iter().cloned().map(|name| (name, None)).chain(
            state.extensions.all_themes().into_iter().map(|(ext, t)| {
                (
                    t.label.clone(),
                    Some(ExtensionTheme { root: ext.path.clone(), entry: PathBuf::from(&t.path) }),
                )
            }),
        );
        for (name, path) in themes {
            if matches(&name, out.filter).is_none() {
                continue;
            }
            let current = name == state.theme.name;
            let mut item = Item::new(name, Action::Theme(path));
            if current {
                item.icon = Some('\u{eab2}');
                item.detail = "Current".into();
            }
            out.items.push(item);
        }
    } else if let Some(commands) = query.strip_prefix('>') {
        out.filter = commands.trim();
        out.empty = "No matching commands.".into();
        let needle = out.filter.to_lowercase();
        let mut ranked = Vec::new();
        for (id, title) in &state.host.commands {
            let label = match &state.host.owner {
                Some(owner) => format!("Extension {owner}: {title}"),
                None => format!("Extension: {title}"),
            };
            if matches(&label, out.filter).is_some() || id.to_lowercase().contains(&needle) {
                let mut item = Item::new(label, Action::Command(format!("vsrustium.host:{id}")));
                item.detail = id.clone();
                ranked.push((1, item));
            }
        }
        for offer in crate::host::offers(state) {
            let package = &offer.extension.id;
            let label = format!("Activate {package}: {}…", offer.title);
            if matches(&label, out.filter).is_some() || offer.id.to_lowercase().contains(&needle) {
                let mut item = Item::new(
                    label,
                    Action::Activate { package: package.clone(), command: offer.id.to_owned() },
                );
                item.detail = offer.id.to_owned();
                // A declaration must never displace a matching built-in or live command.
                ranked.push((4, item));
            }
        }
        for cmd in builtin_commands() {
            let label = cmd.label();
            let lower = label.to_lowercase();
            let score = if lower.starts_with(&needle) {
                0
            } else if lower.contains(&needle) {
                1
            } else if cmd.id.as_str().to_lowercase().contains(&needle) {
                2
            } else if matches(&label, out.filter).is_some() {
                3
            } else {
                continue;
            };
            let mut item = Item::new(label, Action::Command(cmd.id.to_string()));
            item.keys = crate::keybindings::hint(
                &state.keybindings,
                cmd.id.as_str(),
                cmd.keybinding_hint.unwrap_or_default(),
            );
            ranked.push((score, item));
        }
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.label.cmp(&b.1.label)));
        out.items = ranked.into_iter().map(|(_, item)| item).collect();
    } else if query.starts_with(':') {
        out.filter = "";
        let Some(doc) = state.active_doc() else {
            out.empty = "Open a text editor to go to a line.".into();
            return out;
        };
        let lines = doc.buffer.len_lines();
        let cursor = doc.cursor_position();
        if let ("", Some(mut pos)) = split_location(query) {
            pos.line = pos.line.min(lines.saturating_sub(1));
            pos.character = pos.character.min(doc.buffer.line_len_chars(pos.line));
            out.items.push(Item::new(
                format!("Go to line {} and character {}.", pos.line + 1, pos.character + 1),
                Action::Line(pos),
            ));
        } else {
            out.empty=format!("Current line: {}, character: {}. Type a line number between 1 and {} to navigate to.",cursor.line+1,cursor.character+1,lines);
        }
    } else if let Some(symbols) = query.strip_prefix('@') {
        out.filter = symbols.trim();
        let Some(picker) = &state.document_symbol_picker else {
            out.empty = "No symbol provider for the active editor.".into();
            return out;
        };
        if picker.loading {
            out.empty = "Loading document symbols…".into();
            return out;
        }
        out.empty = picker.error.clone().unwrap_or_else(|| "No matching editor symbols.".into());
        let mut flat = Vec::new();
        super::flatten_symbols(&picker.symbols, 0, &mut flat);
        for (_, symbol) in flat {
            if matches(&symbol.name, out.filter).is_none() {
                continue;
            }
            let mut item = Item::new(
                symbol.name.clone(),
                Action::File(picker.path.clone(), Some(symbol.selection_range.start)),
            );
            item.detail = symbol
                .detail
                .clone()
                .unwrap_or_else(|| super::symbol_kind_label(symbol.kind).into());
            item.icon = Some(match symbol.kind {
                5 => '\u{eb5b}',
                6 | 9 | 12 => '\u{ea8c}',
                7 => '\u{eb65}',
                8 => '\u{eb5f}',
                10 => '\u{ea95}',
                11 => '\u{eb61}',
                13 => '\u{ea88}',
                14 => '\u{eb5d}',
                23 => '\u{ea91}',
                _ => '\u{ea8b}',
            });
            out.items.push(item);
        }
    } else {
        let root = state.workspace_root.as_deref().unwrap_or(Path::new(""));
        let editors = query.strip_prefix("edt ");
        let (name, location) = split_location(editors.unwrap_or(query));
        out.filter = name.trim();
        out.empty =
            if editors.is_some() { "No matching editors." } else { "No matching files." }.into();
        for tab in &state.tabs {
            let title = tab.title();
            let rel = tab.file_path().map(|path| path.strip_prefix(root).unwrap_or(path));
            if matches(&title, out.filter).is_none()
                && !rel.is_some_and(|p| matches(&p.to_string_lossy(), out.filter).is_some())
            {
                continue;
            }
            let action = match (tab.file_path(), location) {
                (Some(path), Some(pos)) => Action::File(path.to_owned(), Some(pos)),
                _ => Action::Tab(tab.id),
            };
            let mut item = Item::new(title, action);
            item.detail =
                rel.and_then(Path::parent).map(|p| p.display().to_string()).unwrap_or_default();
            if tab.is_dirty() {
                item.detail.push_str("  ●");
            }
            out.items.push(item);
        }
        if editors.is_none() {
            if out.filter.is_empty() {
                out.items.sort_by_key(
                    |item| !matches!(item.action,Action::Tab(id) if Some(id)==state.active_tab),
                );
            }
            let index = if out.filter.is_empty() {
                &state.file_index[..state.file_index.len().min(100)]
            } else {
                &state.file_index
            };
            for file in vsr_workspace::fuzzy_filter_files(index, root, out.filter, 100) {
                if state.tabs.iter().any(|t| t.file_path() == Some(&file.path)) {
                    continue;
                }
                let (folder, name) =
                    file.relative_path.rsplit_once('/').unwrap_or(("", &file.relative_path));
                let mut item = Item::new(name.to_owned(), Action::File(file.path, location));
                item.detail = folder.to_owned();
                out.items.push(item);
            }
        }
    }
    out
}

// Claim list navigation before TextEdit can move the input caret, then apply
// it to the result count after edits and asynchronous updates.
pub(super) fn navigation(ctx: &Context, page: usize) -> impl FnOnce(usize, usize) -> usize {
    let key = ctx.input_mut(|input| {
        [Key::ArrowDown, Key::ArrowUp, Key::PageDown, Key::PageUp]
            .into_iter()
            .find(|&key| input.consume_key(Modifiers::NONE, key))
    });
    move |old, len| {
        if len == 0 {
            return 0;
        }
        let index = old.min(len - 1);
        match key {
            Some(Key::ArrowDown) => (index + 1) % len,
            Some(Key::ArrowUp) => (index + len - 1) % len,
            Some(Key::PageDown) => (index + page).min(len - 1),
            Some(Key::PageUp) => index.saturating_sub(page),
            _ => index,
        }
    }
}

pub(super) fn release_focus(ctx: &Context) {
    ctx.memory_mut(|mem| mem.surrender_focus(Id::new("quick-input-field")));
}

pub(super) fn show(state: &mut VsrAppState, ctx: &Context) {
    let field_id = Id::new("quick-input-field");
    let is_theme = state.overlay == Overlay::ThemePicker;
    let recent = state.overlay == Overlay::RecentFolders;
    let is_branch = state.overlay == Overlay::BranchPicker;
    let first = std::mem::take(&mut state.overlay_focus_requested);
    if first {
        match state.overlay {
            Overlay::CommandPalette => state.overlay_query = ">".into(),
            Overlay::GoToLine => state.overlay_query = ":".into(),
            _ => {}
        }
    }
    // A symbol command can also be dispatched directly, outside Quick Open.
    let direct = state.document_symbol_picker.is_some() && state.overlay == Overlay::None;
    if direct {
        state.overlay_query = "@".into();
        state.overlay_selected_idx = 0;
        state.overlay = Overlay::QuickOpen;
    }
    let fresh = first || direct;
    if fresh {
        egui::text_edit::TextEditState::default().store(ctx, field_id);
    }
    let screen = ctx.screen_rect();
    let width = (screen.width() - 16.).clamp(36., 600.);
    let top = screen.top() + 36_f32.min(screen.height() * 0.1);
    let height = (screen.bottom() - top - FIELD - 24.).min(screen.height() * 0.4).max(ROW);
    let p = state.palette.clone();
    let color = |key: &str, fallback| {
        state.theme.raw_colors.get(key).map_or(fallback, |hex| hex_to_color32(hex, fallback))
    };
    let bg = color(
        "quickInput.background",
        if p.is_dark { Color32::from_gray(34) } else { p.side_bar_bg },
    );
    let selected = color("quickInputList.focusBackground", p.list_active_selection_bg);
    let highlight = color(
        "list.highlightForeground",
        if p.is_dark { Color32::from_rgb(0x2a, 0xaa, 0xff) } else { p.accent },
    );
    let mut chosen = None;
    let mut preview = None;
    let mut cancel = ctx.input(|i| i.key_pressed(Key::Escape));
    let area = egui::Area::new(Id::new("quick-input"))
        .order(egui::Order::Foreground)
        .movable(false)
        .fade_in(false)
        .fixed_pos(pos2((screen.center().x - width * 0.5).round(), top))
        .default_size(vec2(width, height + FIELD + 16.))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            egui::Frame::new()
                .fill(bg)
                .shadow(egui::epaint::Shadow {
                    offset: [0, 5],
                    blur: 18,
                    spread: 1,
                    color: Color32::from_black_alpha(100),
                })
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(6, 6))
                .show(ui, |ui| {
                    let inner = width - 12.;
                    ui.set_width(inner);
                    let (field, _) = ui.allocate_exact_size(vec2(inner, FIELD), Sense::hover());
                    ui.painter().rect(
                        field,
                        3,
                        p.input_bg,
                        Stroke::new(1_f32, p.focus_border),
                        StrokeKind::Inside,
                    );
                    let hint = if is_theme {
                        "Select Color Theme"
                    } else if recent {
                        "Open Recent Folder"
                    } else if is_branch {
                        "Select a local branch to check out"
                    } else {
                        "Search files by name (use : for line, @ for symbols, > for commands)"
                    };
                    ui.memory_mut(|mem| mem.request_focus(field_id));
                    let enter = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                    let navigate = navigation(ctx, (height / ROW).floor() as usize);
                    let before = state.overlay_query.starts_with('@');
                    let edit = ui.put(
                        field.shrink2(vec2(6., 1.)),
                        egui::TextEdit::singleline(&mut state.overlay_query)
                            .id(field_id)
                            .frame(false)
                            .margin(0)
                            .font(FontId::proportional(13.))
                            .text_color(p.input_fg)
                            .vertical_align(Align::Center)
                            .desired_width(f32::INFINITY)
                            .hint_text(hint),
                    );
                    if !is_theme && !is_branch && !recent {
                        state.overlay = match state.overlay_query.chars().next() {
                            Some('>') => Overlay::CommandPalette,
                            Some(':') => Overlay::GoToLine,
                            _ => Overlay::QuickOpen,
                        };
                        if state.overlay_query.starts_with('@') {
                            if !before || (fresh && state.document_symbol_picker.is_none()) {
                                state.request_document_symbols();
                            }
                        } else {
                            state.document_symbol_picker = None;
                        }
                    }
                    let mut data = results(state, &state.overlay_query);
                    let reset = fresh || edit.changed();
                    if reset {
                        state.overlay_selected_idx = if is_theme && data.filter.is_empty() {
                            data.items
                                .iter()
                                .position(|item| item.icon.is_some())
                                .unwrap_or_default()
                        } else {
                            0
                        };
                    }
                    let old = state.overlay_selected_idx;
                    let index = navigate(old, data.items.len());
                    state.overlay_selected_idx = index;
                    if is_theme && (old != index || edit.changed()) {
                        if let Some(Item { label, action: Action::Theme(path), .. }) =
                            data.items.get(index)
                        {
                            preview = resolve_theme(label, path.as_ref()).ok();
                        }
                    }
                    let mut picked = (enter && !data.items.is_empty()).then_some(index);
                    ui.add_space(6.);
                    if data.items.is_empty() {
                        let text = ui.painter().layout(
                            data.empty,
                            FontId::proportional(13.),
                            p.foreground,
                            inner - 12.,
                        );
                        let row = (text.size().y + 4.).clamp(ROW, height);
                        let (rect, _) = ui.allocate_exact_size(vec2(inner, row), Sense::hover());
                        ui.painter_at(rect).galley(
                            rect.left_top() + vec2(6., ((row - text.size().y) * 0.5).max(0.)),
                            text,
                            p.foreground,
                        );
                    } else {
                        let mut scroll = ScrollArea::vertical()
                            .max_height(height)
                            .min_scrolled_height(ROW)
                            .auto_shrink([false, true]);
                        if reset {
                            scroll = scroll.vertical_scroll_offset(0.);
                        }
                        scroll.show(ui, |ui| {
                            for (i, item) in data.items.iter().enumerate() {
                                let (rect, response) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), ROW),
                                    Sense::click(),
                                );
                                if i == index && (reset || old != index) {
                                    response.scroll_to_me_animation(
                                        None,
                                        egui::style::ScrollAnimation::none(),
                                    );
                                }
                                if !ui.is_rect_visible(rect) {
                                    continue;
                                }
                                if i == index {
                                    ui.painter().rect_filled(rect, 3, selected);
                                } else if response.hovered() {
                                    ui.painter().rect_filled(rect, 3, p.list_hover_bg);
                                }
                                let fg = if i == index {
                                    p.list_active_selection_fg
                                } else {
                                    p.foreground
                                };
                                let path = match &item.action {
                                    Action::File(path, _) => Some(path.as_path()),
                                    Action::Tab(id) => state
                                        .tabs
                                        .iter()
                                        .find(|t| t.id == *id)
                                        .and_then(|t| t.file_path()),
                                    _ => None,
                                };
                                let mut content = rect;
                                if matches!(item.action, Action::Command(_)) && rect.width() > 200.
                                {
                                    content.max.x -= 24.;
                                    if i == index || response.contains_pointer() {
                                        let gear = Rect::from_center_size(
                                            rect.right_center() - vec2(13., 0.),
                                            vec2(20., 20.),
                                        );
                                        let settings = ui.interact(
                                            gear,
                                            response.id.with("keys"),
                                            Sense::click(),
                                        );
                                        if settings.hovered() {
                                            ui.painter().rect_filled(
                                                gear,
                                                3,
                                                fg.gamma_multiply(0.13),
                                            );
                                        }
                                        icons::codicon(
                                            ui.painter(),
                                            gear.center(),
                                            '\u{eaf8}',
                                            16.,
                                            fg,
                                        );
                                        if settings
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .on_hover_text("Open Keyboard Shortcuts")
                                            .clicked()
                                        {
                                            chosen = Some(Item::new(
                                                String::new(),
                                                Action::Command(
                                                    "workbench.action.openGlobalKeybindings".into(),
                                                ),
                                            ));
                                        }
                                    }
                                }
                                paint_item(
                                    ui,
                                    content,
                                    item,
                                    path,
                                    data.filter,
                                    [fg, p.muted_fg, highlight],
                                );
                                if response.clicked() {
                                    picked = Some(i);
                                }
                                response.on_hover_cursor(egui::CursorIcon::PointingHand);
                            }
                        });
                    }
                    if let Some(i) = picked {
                        chosen = Some(data.items.swap_remove(i));
                    }
                });
        });
    cancel |= !fresh
        && ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|pos| !area.response.rect.contains(pos))
        });
    if !cancel && chosen.is_none() {
        if let Some(mut theme) = preview {
            theme.customize(&state.settings.extra);
            state.theme_before_preview.get_or_insert_with(|| state.theme.clone());
            state.palette = ThemePalette::from_theme(&theme);
            state.theme = theme;
            ctx.request_repaint();
        }
    }
    if cancel || chosen.is_some() {
        super::cancel_theme_preview(state);
        release_focus(ctx);
        state.document_symbol_picker = None;
        state.overlay = Overlay::None;
        if let Some(item) = chosen.filter(|_| !cancel) {
            item.run(state, ctx);
        }
    }
}

fn paint_item(
    ui: &Ui,
    rect: Rect,
    item: &Item,
    path: Option<&Path>,
    filter: &str,
    [fg, muted, highlight]: [Color32; 3],
) {
    let painter = ui.painter_at(rect);
    let mut left = rect.left() + 6.;
    let mut right = rect.right() - 6.;
    let y = rect.center().y;
    if let Some(ch) = item.icon {
        icons::codicon(&painter, pos2(left + 8., y), ch, 16., fg);
        left += 21.;
    } else if let Some(path) =
        path.or_else(|| matches!(item.action, Action::Tab(_)).then(|| Path::new(&item.label)))
    {
        icons::file_icon(&painter, pos2(left + 8., y), path, 16., fg);
        left += 21.;
    } else if matches!(item.action, Action::Theme(_)) {
        left += 21.;
    }
    if let Some(keys) = item.keys.as_deref().filter(|_| rect.width() > 300.) {
        let area = Rect::from_min_max(pos2(left + 100., y - 9.), pos2(right, y + 9.));
        if let Some(width) = crate::keybindings::paint_caps(&painter, area, keys, true, fg) {
            right -= width + 6.;
        }
    }
    if right <= left {
        return;
    }
    let painter = painter
        .with_clip_rect(Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom())));
    let ranges = matches(&item.label, filter);
    let detail_filter = if ranges.is_some() { "" } else { filter };
    for (text, size, color, hits) in [
        (&item.label, 13., fg, ranges),
        (&item.detail, 12., muted, matches(&item.detail, detail_filter)),
    ] {
        if text.is_empty() || left >= right {
            continue;
        }
        let mut job = egui::text::LayoutJob::default();
        let fmt = egui::TextFormat::simple(FontId::proportional(size), color);
        let mut start = 0;
        for range in hits.unwrap_or_default() {
            job.append(&text[start..range.start], 0., fmt.clone());
            job.append(
                &text[range.clone()],
                0.,
                egui::TextFormat { color: highlight, ..fmt.clone() },
            );
            start = range.end;
        }
        job.append(&text[start..], 0., fmt);
        job.wrap = egui::text::TextWrapping::truncate_at_width(right - left);
        let galley = painter.layout_job(job);
        let size = galley.size();
        painter.galley(pos2(left, y - size.y * 0.5), galley, color);
        left += size.x + 8.;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, RawInput};

    #[test]
    fn deferred_commands_keep_their_source_without_claiming_builtins() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let id = "workbench.action.files.newUntitledFile";
        for name in ["one", "two"] {
            let manifest = vsr_lsp::ExtensionManifest::parse_str(
                &serde_json::json!({
                    "publisher":"demo","name":name,"version":"1.0.0","main":"index.js",
                    "contributes":{"commands":[{"command":id,"title":"Create document"}]}
                })
                .to_string(),
            )?;
            let package = manifest.id();
            let ext = vsr_lsp::InstalledExtension {
                id: package.clone(),
                manifest,
                enabled: true,
                source: vsr_lsp::ExtensionSource::VsRustium,
                path: state.paths.data_dir.join("extensions").join(&package),
            };
            state.extensions.update_local(&package, Some(ext));
        }
        let query = format!(">{id}");
        let items = results(&state, &query).items;
        assert!(matches!(&items[0].action, Action::Command(builtin) if builtin == id));
        for name in ["demo.one", "demo.two"] {
            let matches = results(&state, &format!(">{name}")).items;
            assert!(matches.iter().any(|item| item.label.contains(name) && item.detail == id &&
                matches!(&item.action, Action::Activate { package, command } if package == name && command == id)));
        }
        assert!(state.host.commands.is_empty());
        Ok(())
    }

    #[test]
    fn file_locations_allow_drive_letters_and_unicode() {
        assert_eq!(
            split_location(r"C:\src\привіт.rs:10:4"),
            (r"C:\src\привіт.rs", Some(Position::new(9, 3)))
        );
        assert_eq!(split_location("lib.rs:2"), ("lib.rs", Some(Position::new(1, 0))));
        assert_eq!(split_location(":1:8"), ("", Some(Position::new(0, 7))));
        assert_eq!(split_location("main.rs:abc"), ("main.rs:abc", None));
    }

    #[test]
    fn highlights_are_valid_byte_ranges() {
        let text = "Файл: Відкрити";
        let ranges = matches(text, "фі").unwrap();
        assert_eq!(&text[ranges[0].clone()], "Ф");
        assert_eq!(&text[ranges[1].clone()], "і");
        let text = "File: Open Folder";
        assert_eq!(&text[matches(text, "folder").unwrap()[0].clone()], "Folder");
    }

    fn key(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn quick_input_switches_modes_and_preserves_selection() {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        crate::actions::open_overlay(&mut state, Overlay::CommandPalette);
        let frame = |state: &mut VsrAppState, events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(260., 210.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| super::super::show(state, ctx));
        };
        frame(&mut state, vec![]);
        assert_eq!(state.overlay_query, ">");
        frame(&mut state, vec![key(Key::ArrowDown)]);
        frame(&mut state, vec![]);
        assert_eq!(state.overlay_selected_idx, 1);
        frame(&mut state, vec![key(Key::Backspace)]);
        assert_eq!(state.overlay, Overlay::QuickOpen);
        assert_eq!(state.overlay_selected_idx, 0);
        let tab_id = state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("first\nпривіт");
        frame(&mut state, vec![Event::Text(":12:3".into())]);
        assert_eq!(state.overlay, Overlay::GoToLine);
        frame(&mut state, vec![key(Key::Enter)]);
        assert_eq!(state.overlay, Overlay::None);
        assert_eq!(state.active_doc().unwrap().cursor_position(), Position::new(1, 2));

        crate::actions::open_overlay(&mut state, Overlay::QuickOpen);
        frame(&mut state, vec![Event::Text(">Close All Editors".into())]);
        frame(&mut state, vec![key(Key::Enter)]);
        assert_eq!(state.overlay, Overlay::ConfirmCloseTab { tab_id, remaining: Vec::new() });
    }

    #[test]
    fn branch_picker_only_offers_local_branches_and_accepts_literal_prefixes() {
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        execute_command(&mut state, &Context::default(), "git.checkout");
        assert_eq!(state.overlay, Overlay::BranchPicker);
        for (name, remote) in [("main", false), ("@docs", false), ("origin/main", true)] {
            state.git.current.snapshot.branches.push(vsr_git::BranchInfo {
                name: name.into(),
                is_current: name == "main",
                is_remote: remote,
                upstream: None,
                ahead: 0,
                behind: 0,
                last_commit_hash: None,
            });
        }
        assert_eq!(results(&state, "").items.len(), 2);
        assert_eq!(results(&state, "@").items[0].label, "@docs");
        assert_eq!(results(&state, "main").items[0].detail, "Current");
    }

    #[test]
    fn lsp_selection_survives_frames_and_resets_for_new_request() {
        let ctx = Context::default();
        let _ =
            ctx.run(RawInput { events: vec![key(Key::ArrowUp)], ..Default::default() }, |ctx| {
                assert_eq!(super::super::picker_selection(ctx, "locations", 1, 3).0, 2);
            });
        let _ = ctx.run(RawInput::default(), |ctx| {
            assert_eq!(super::super::picker_selection(ctx, "locations", 1, 3).0, 2);
            assert_eq!(super::super::picker_selection(ctx, "locations", 2, 3).0, 0);
        });
    }
}
