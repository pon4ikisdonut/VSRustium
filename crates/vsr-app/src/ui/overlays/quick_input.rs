//! Shared Quick Input field. The editable prefix selects the provider.
use std::path::PathBuf;

#[cfg(test)]
use egui::Rect;
use egui::{
    pos2, vec2, Align, Color32, Context, FontId, Id, Key, Modifiers, ScrollArea, Sense, Stroke,
    StrokeKind,
};
use vsr_core::{builtin_commands, NotificationLevel, Position};

use crate::state::quick_open::OpenTarget;
use crate::{
    actions::execute_command,
    state::{Overlay, VsrAppState},
    theme::{hex_to_color32, FileIconTheme, ThemePalette},
};

mod files;
mod highlights;
mod roots;
mod row;
#[cfg(test)]
mod rows_tests;
use highlights::Source;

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
    Folder(vsr_workspace::RecentEntry),
    Browse(crate::state::quick_open::RootPicker, usize),
    Checkout(String),
    Track(crate::git_roots::branch::Candidate),
    CreateBranch,
    Theme(Option<ExtensionTheme>),
    IconTheme(FileIconTheme),
    File(PathBuf, Option<Position>),
    Tab(u64),
    Terminal(vsr_terminal::TerminalId),
    Line(Position),
}

struct Item {
    label: String,
    detail: String,
    printed_keys: Option<&'static str>,
    icon: Option<char>,
    source: Source,
    dirty: bool,
    action: Action,
}

impl Item {
    fn new(label: String, action: Action) -> Self {
        Self {
            label,
            detail: String::new(),
            printed_keys: None,
            icon: None,
            source: Source::Label,
            dirty: false,
            action,
        }
    }

    fn can_open_beside(&self, state: &VsrAppState) -> bool {
        state.active_doc().is_some()
            && match &self.action {
                Action::File(..) => true,
                Action::Tab(id) => state.tabs.iter().any(|tab| {
                    tab.id == *id && matches!(tab.content, crate::state::TabContent::Editor(_))
                }),
                _ => false,
            }
    }

    fn run(self, state: &mut VsrAppState, ctx: &Context, target: OpenTarget) {
        let origin = state.active_tab;
        let right = !state.right_pane_active;
        let beside = target == OpenTarget::Beside && self.can_open_beside(state);
        match self.action {
            Action::Folder(entry) => crate::multi::guard::open(state, ctx, entry.path),
            Action::Browse(picker, index) => {
                crate::actions::open_overlay(state, Overlay::QuickOpenFolder(picker.scope(index)));
                ctx.request_repaint();
            }
            Action::Command(id) => execute_command(state, ctx, &id),
            Action::Activate { package, command } => {
                crate::host::activate_command(state, &package, &command)
            }
            Action::CreateBranch => execute_command(state, ctx, "git.branch"),
            Action::Track(candidate) => crate::git_roots::branch::track(state, ctx, candidate),
            Action::Checkout(name) => crate::git_roots::branch::checkout(state, ctx, name),
            Action::Tab(id) => state.select_tab(id),
            Action::Terminal(id) => crate::ui::panel::terminal_actions::select(state, ctx, id),
            Action::File(path, position) => {
                if state.open_file(&path).is_none() {
                    return;
                }
                if let Some(pos) = position {
                    state.jump_to(origin, pos);
                }
            }
            Action::IconTheme(theme) => {
                if let Err(err) = crate::ui::settings_view::save_icon_theme(state, ctx, theme) {
                    state.toast(NotificationLevel::Error, format!("File icon theme: {err}"));
                }
            }
            Action::Theme(path) => {
                match resolve_theme(&self.label, path.as_ref()).and_then(|theme| {
                    crate::ui::settings_view::save_theme(state, ctx, &self.label)?;
                    Ok(theme)
                }) {
                    Ok(mut theme) => {
                        theme.customize(&state.settings.extra);
                        state.settings.workbench_color_theme = self.label;
                        state.palette = ThemePalette::for_settings(&theme, &state.settings);
                        state.theme = theme;
                    }
                    Err(err) => state.toast(NotificationLevel::Error, format!("Theme: {err}")),
                }
            }
            Action::Line(pos) => state.jump_to(state.active_tab, pos),
        }
        if let Some(peer) = origin.filter(|_| beside) {
            state.show_peer(peer, right);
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
    let ascii = label.is_ascii() && needle.is_ascii();
    if ascii {
        if let Some(start) = label.to_ascii_lowercase().find(&needle.to_ascii_lowercase()) {
            return Some(std::iter::once(start..start + needle.len()).collect());
        }
    }
    let mut chars = label.char_indices();
    let mut ranges = Vec::<std::ops::Range<usize>>::new();
    for target in needle.chars() {
        let Some((i, ch)) = chars.find(|(_, ch)| ch.to_lowercase().eq(target.to_lowercase()))
        else {
            // Opening a file excludes it from the index. Keep matching a
            // lowercase expansion such as İ → i + combining dot in its tab.
            if !ascii {
                return vsr_workspace::search::fuzzy_file_ranges(label, needle);
            }
            return None;
        };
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
    waiting: bool,
}

fn file_results<'a>(state: &VsrAppState, query: &'a str, editors: bool) -> Results<'a> {
    let (name, location) = split_location(query);
    let filter = name.trim();
    let mut out = Results {
        items: Vec::new(),
        filter,
        empty: if editors { "No matching editors." } else { "No matching files." }.into(),
        waiting: false,
    };
    match files::items(state, filter, location, editors) {
        Ok(Some(items)) => out.items = items,
        Ok(None) => {
            out.waiting = true;
            out.empty = "Searching files…".into();
        }
        Err(message) => out.empty = message.into(),
    }
    out
}

fn results<'a>(state: &VsrAppState, query: &'a str) -> Results<'a> {
    if let Overlay::QuickOpenRoots(picker) = &state.overlay {
        return roots::results(picker, query);
    }
    if matches!(state.overlay, Overlay::QuickOpenFolder(_)) {
        return file_results(state, query, false);
    }
    let mut out = Results {
        items: Vec::new(),
        filter: query.trim(),
        empty: "No matching results.".into(),
        waiting: false,
    };
    if let Overlay::SwitchTerminal(snapshot) = &state.overlay {
        let manager = &state.terminal_manager;
        // A task can add/remove a PTY while this picker is open. Do not let a
        // keystroke or an in-flight click switch to a different row by index.
        if snapshot.len() != manager.len()
            || snapshot
                .iter()
                .zip(manager.tabs())
                .any(|((id, title), tab)| *id != tab.id || title != tab.display_title())
        {
            out.empty = "Terminals changed. Reopen Switch Terminal.".into();
            return out;
        }
        out.empty = "No matching terminals.".into();
        let number = out.filter.strip_prefix('#').and_then(|n| n.parse::<u64>().ok());
        let query = out.filter.to_lowercase();
        let mut exact = 0;
        for ((id, title), tab) in snapshot.iter().zip(manager.tabs()) {
            let name = crate::ui::review::text(title);
            if number.map_or_else(|| matches(&name, out.filter).is_none(), |n| n != id.as_u64()) {
                continue;
            }
            let mut item = Item::new(format!("#{} · {name}", id.as_u64()), Action::Terminal(*id));
            item.icon = Some('\u{ea85}');
            if manager.active_id() == Some(*id) {
                item.detail.push_str("Active · ");
            }
            if let Some(group) = manager.panes(*id) {
                if let Some(i) = group.iter().position(|pane| pane == id) {
                    item.detail.push_str(&format!(
                        "Group #{} · {}/{} · ",
                        group[0].as_u64(),
                        i + 1,
                        group.len()
                    ));
                }
            }
            item.detail.push_str(if tab.session.is_alive() { "Running" } else { "Exited" });
            if !query.is_empty() && query == name.to_lowercase() {
                out.items.insert(exact, item);
                exact += 1;
            } else {
                out.items.push(item);
            }
        }
    } else if state.overlay == Overlay::RecentFolders {
        use crate::ui::review::text;
        out.empty = "No matching recent folders or workspaces.".into();
        for entry in state.recent_workspaces.entries() {
            let detail = text(&entry.path.to_string_lossy()).into_owned();
            let name = text(&entry.name);
            let by_path = matches(&name, out.filter).is_none();
            if by_path && matches(&detail, out.filter).is_none() {
                continue;
            }
            let mut item = Item::new(name.into_owned(), Action::Folder(entry.clone()));
            if by_path {
                item.source = Source::Detail;
            }
            item.icon =
                Some(if entry.path.extension().is_some_and(|ext| ext == "code-workspace") {
                    '\u{eb45}'
                } else {
                    '\u{eaf7}'
                });
            item.detail = detail;
            out.items.push(item);
        }
    } else if state.overlay == Overlay::BranchPicker {
        use crate::ui::review::text as display;
        out.empty = if state.git.current.root.is_none() {
            "Open a Git repository to switch branches.".into()
        } else {
            "No matching branches.".into()
        };
        let label = "Create New Branch…";
        if state.git.current.root.is_some() && matches(label, out.filter).is_some() {
            let mut item = Item::new(label.into(), Action::CreateBranch);
            item.icon = Some('\u{ea60}');
            item.detail = display(&state.git.current.label).into_owned();
            out.items.push(item);
        }
        for branch in &state.git.current.snapshot.branches {
            if branch.is_remote {
                if let Some(target) =
                    crate::git_roots::branch::Candidate::from_snapshot(state, branch)
                {
                    let label = format!("Track {}…", display(&branch.name));
                    if matches(&label, out.filter).is_some() {
                        let mut item = Item::new(label, Action::Track(target));
                        item.icon = Some('\u{ea68}');
                        item.detail = "Cached remote branch".into();
                        out.items.push(item);
                    }
                }
                continue;
            }
            let label = display(&branch.name);
            if matches(&label, out.filter).is_none() {
                continue;
            }
            let mut item = Item::new(label.into_owned(), Action::Checkout(branch.name.clone()));
            item.icon = Some(if branch.is_current { '\u{eab2}' } else { '\u{ea68}' });
            item.detail = if branch.is_current {
                "Current".to_owned()
            } else {
                display(branch.upstream.as_deref().unwrap_or_default()).into_owned()
            };
            out.items.push(item);
        }
    } else if state.overlay == Overlay::IconThemePicker {
        let current = FileIconTheme::from_id(state.settings.workbench_icon_theme.as_deref());
        for theme in FileIconTheme::ALL {
            if matches(theme.label(), out.filter).is_none() {
                continue;
            }
            let mut item = Item::new(theme.label().into(), Action::IconTheme(theme));
            if current.unwrap_or_default() == theme {
                item.icon = Some('\u{eab2}');
                item.detail =
                    if current.is_some() { "Current" } else { "Fallback for unknown theme" }.into();
            }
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
            let by_id = matches(&label, out.filter).is_none();
            if !by_id || id.to_lowercase().contains(&needle) {
                let mut item = Item::new(label, Action::Command(format!("vsrustium.host:{id}")));
                item.icon = Some('\u{eae6}');
                if by_id {
                    item.source = Source::Detail;
                }
                item.detail = id.clone();
                ranked.push((1, item));
            }
        }
        for offer in crate::host::offers(state) {
            let package = &offer.extension.id;
            let label = format!("Activate {package}: {}…", offer.title);
            let by_id = matches(&label, out.filter).is_none();
            if !by_id || offer.id.to_lowercase().contains(&needle) {
                let mut item = Item::new(
                    label,
                    Action::Activate { package: package.clone(), command: offer.id.to_owned() },
                );
                item.detail = offer.id.to_owned();
                item.icon = Some('\u{eae6}');
                if by_id {
                    item.source = Source::Detail;
                }
                // A declaration must never displace a matching built-in or live command.
                ranked.push((4, item));
            }
        }
        for cmd in builtin_commands() {
            // Only the direction toward the peer can move a group in a pair.
            let swap = vsr_core::command::editor_groups::is_move(cmd.id.as_str());
            if swap && (!state.split_editor || cmd.id.as_str() != state.group_move_command()) {
                continue;
            }
            let label = cmd.label();
            let lower = label.to_lowercase();
            let score = if lower.starts_with(&needle) {
                0
            } else if lower.contains(&needle) || (swap && "swap editor groups".contains(&needle)) {
                1
            } else if cmd.id.as_str().to_lowercase().contains(&needle) {
                2
            } else if matches(&label, out.filter).is_some() {
                3
            } else {
                continue;
            };
            let mut item = Item::new(label, Action::Command(cmd.id.to_string()));
            item.icon = Some(row::command_icon(cmd.category));
            if score == 2 {
                item.detail = cmd.id.to_string();
                item.source = Source::Detail;
            } else if swap {
                item.detail = "Swap Editor Groups".into();
                if score == 1 && !lower.contains(&needle) {
                    item.source = Source::Detail;
                }
            }
            item.printed_keys = Some(cmd.keybinding_hint.unwrap_or_default());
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
                format!(
                    "Go to line {} and character {}.",
                    pos.line.saturating_add(1),
                    pos.character.saturating_add(1)
                ),
                Action::Line(pos),
            ));
        } else {
            out.empty=format!("Current line: {}, character: {}. Type a line number between 1 and {} to navigate to.",cursor.line+1,cursor.character+1,lines);
        }
    } else if let Some(symbols) = query.strip_prefix('@') {
        let grouped = symbols.starts_with(':');
        out.filter = symbols.strip_prefix(':').unwrap_or(symbols).trim();
        let Some(picker) = &state.document_symbol_picker else {
            out.empty = "No symbol provider for the active editor.".into();
            return out;
        };
        if picker.loading {
            out.empty = "Loading document symbols…".into();
            return out;
        }
        if let Some((id, language, _)) = picker.local {
            if state.active_doc().is_none_or(|doc| {
                (doc.id, doc.language, doc.version) != (id, language, picker.document_version)
                    || doc.path.as_ref() != Some(&picker.path)
            }) {
                out.empty = "The editor changed. Request symbols again.".into();
                return out;
            }
        }
        out.empty = picker.error.clone().unwrap_or_else(|| "No matching editor symbols.".into());
        let mut flat = Vec::new();
        super::flatten_symbols(&picker.symbols, 0, &mut flat);
        if grouped {
            flat.sort_unstable_by_key(|(_, s)| {
                (super::symbol_kind_label(s.kind), s.selection_range.start)
            });
        }
        for (_, symbol) in flat {
            if matches(&symbol.name, out.filter).is_none() {
                continue;
            }
            let pos = symbol.selection_range.start;
            let action = if picker.local.is_some() {
                Action::Line(pos)
            } else {
                Action::File(picker.path.clone(), Some(pos))
            };
            let mut item = Item::new(symbol.name.clone(), action);
            let kind = super::symbol_kind_label(symbol.kind);
            item.detail = match symbol.detail.as_deref() {
                Some(detail) if grouped && !detail.trim().is_empty() && detail != kind => {
                    format!("{kind} · {detail}")
                }
                Some(detail) if !grouped => detail.into(),
                _ => kind.into(),
            };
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
        let editors = query.strip_prefix("edt ");
        return file_results(state, editors.unwrap_or(query), editors.is_some());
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
    // Keep an invalidated picker modal until dismissed. Otherwise a queued
    // search keystroke or Enter could land in the editor behind it.
    let stale =
        if let Some(picker) = state.overlay.root_picker().filter(|picker| !picker.valid(state)) {
            state.file_ranking.clear();
            state.overlay = Overlay::QuickOpenRoots(picker.clone());
            true
        } else {
            false
        };
    let field_id = Id::new("quick-input-field");
    let is_theme = matches!(state.overlay, Overlay::ThemePicker | Overlay::IconThemePicker);
    let recent = state.overlay == Overlay::RecentFolders;
    let terminals = matches!(state.overlay, Overlay::SwitchTerminal(_));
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
        state.file_ranking.clear();
        egui::text_edit::TextEditState::default().store(ctx, field_id);
    }
    let screen = ctx.screen_rect();
    let width = (screen.width() - 16.).clamp(36., 600.);
    let top = screen.top() + 6_f32.min(screen.height() * 0.1);
    let scoped = matches!(state.overlay, Overlay::QuickOpenFolder(_));
    let roots = matches!(state.overlay, Overlay::QuickOpenRoots(_));
    let compact = width < 410.
        && (scoped
            || terminals
            || (matches!(state.overlay, Overlay::QuickOpen | Overlay::CommandPalette)
                && !state.overlay_query.starts_with('@')));
    let row_height = if roots {
        2. * ROW
    } else if compact {
        40.
    } else {
        ROW
    };
    let scope_height = if scoped { ROW } else { 0. };
    let height = (screen.bottom() - top - FIELD - 24. - scope_height)
        .min(screen.height() * 0.4)
        .max(row_height);
    let p = state.palette.clone();
    let color = |key: &str, fallback| {
        state.theme.raw_colors.get(key).map_or(fallback, |hex| hex_to_color32(hex, fallback))
    };
    let bg = color(
        "quickInput.background",
        if p.is_dark { Color32::from_gray(34) } else { p.side_bar_bg },
    );
    let selected = color("quickInputList.focusBackground", p.list_active_selection_bg);
    let foreground = color("quickInput.foreground", p.foreground);
    let focused = color("quickInputList.focusForeground", p.list_active_selection_fg);
    let highlight = color(
        "list.highlightForeground",
        if p.is_dark { Color32::from_rgb(0x2a, 0xaa, 0xff) } else { p.accent },
    );
    let focus_highlight = color("list.focusHighlightForeground", highlight);
    let normal = row::colors(bg, foreground, p.muted_fg, highlight);
    let hovered_colors = row::colors(bg.blend(p.list_hover_bg), foreground, p.muted_fg, highlight);
    let focused_colors = row::colors(bg.blend(selected), focused, focused, focus_highlight);
    let mut chosen = None;
    let mut target = OpenTarget::Active;
    let mut recent_change = None;
    let mut preview = None;
    let mut cancel = ctx.input(|i| i.key_pressed(Key::Escape));
    let max_height = height + FIELD + scope_height + 18.; // two frame margins and the gap
    let area = egui::Area::new(Id::new("quick-input"))
        .order(egui::Order::Foreground)
        .movable(false)
        .fade_in(false)
        .fixed_pos(pos2((screen.center().x - width * 0.5).round(), top))
        .default_size(vec2(width, max_height))
        .show(ctx, |ui| {
            ui.set_width(width);
            // Area remembers the previous content size. Restore the available
            // height before the auto-shrinking list measures new results.
            ui.set_max_height(max_height);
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
                    let mut unscoped = false;
                    let mut step = None;
                    if let Overlay::QuickOpenFolder(scope) = &state.overlay {
                        let dir = &scope.dir;
                        let label = roots::scope_label(state, scope);
                        let label = if label.is_empty() {
                            dir.file_name()
                                .unwrap_or(dir.as_os_str())
                                .to_string_lossy()
                                .into_owned()
                        } else {
                            label
                        };
                        ui.horizontal(|ui| {
                            ui.set_height(ROW);
                            ui.spacing_mut().item_spacing.x = 6.;
                            unscoped = ui
                                .small_button("All files")
                                .on_hover_text(
                                    "Search across the workspace (Backspace in an empty field)",
                                )
                                .clicked();
                            ui.add(
                                egui::Label::new(egui::RichText::new(label).color(p.muted_fg))
                                    .truncate(),
                            )
                            .on_hover_ui(|ui| {
                                ui.label(crate::ui::review::text(&dir.to_string_lossy()).as_ref());
                                if scope.picker.is_none() {
                                    ui.weak("Use Left and Right in an empty field to move along the path");
                                }
                            });
                        });
                        if state.overlay_query.is_empty() {
                            unscoped |=
                                ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace));
                            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft)) {
                                step = scope.step(state, false);
                            } else if ctx
                                .input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight))
                            {
                                step = scope.step(state, true);
                            }
                        }
                    }
                    let moved = step.is_some();
                    if unscoped {
                        crate::actions::open_overlay(state, Overlay::QuickOpen);
                        state.file_ranking.clear();
                    } else if let Some(scope) = step {
                        state.overlay = Overlay::QuickOpenFolder(scope);
                        state.file_ranking.clear();
                        ctx.request_repaint();
                    }
                    let (field, _) = ui.allocate_exact_size(vec2(inner, FIELD), Sense::hover());
                    ui.painter().rect(
                        field,
                        3,
                        p.input_bg,
                        Stroke::new(1_f32, p.focus_border),
                        StrokeKind::Inside,
                    );
                    let hint = if state.overlay == Overlay::IconThemePicker {
                        "Select File Icon Theme (User)"
                    } else if is_theme {
                        "Select Color Theme"
                    } else if recent {
                        "Open Recent Folder or Workspace"
                    } else if terminals {
                        "Switch Terminal by name or #number"
                    } else if is_branch {
                        "Switch branches or track a cached remote branch"
                    } else if roots {
                        "Select a workspace folder by name or path"
                    } else if scoped && !unscoped {
                        "Search in this folder (file:line:column)"
                    } else {
                        "Search files by name (use : for line, @ for symbols, > for commands)"
                    };
                    ui.memory_mut(|mem| mem.request_focus(field_id));
                    let enter = ctx.input_mut(|i| {
                        if i.consume_key(Modifiers::ALT, Key::Enter) {
                            Some(OpenTarget::Beside)
                        } else {
                            i.consume_key(Modifiers::NONE, Key::Enter).then_some(OpenTarget::Active)
                        }
                    });
                    // Physical Ctrl on all platforms, including macOS. Leave
                    // Home/End and selection shortcuts to the query editor.
                    let jump = ctx.input_mut(|input| {
                        let mut jump = None;
                        input.events.retain(|e| {
                            if let egui::Event::Key {
                                key: key @ (Key::Home | Key::End),
                                pressed: true,
                                modifiers: m,
                                ..
                            } = e
                            {
                                if m.ctrl && !m.shift && !m.alt && !m.mac_cmd {
                                    jump = Some(*key);
                                    return false;
                                }
                            }
                            true
                        });
                        jump
                    });
                    let navigate = navigation(ctx, (height / row_height).floor() as usize);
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
                    if !is_theme && !is_branch && !recent && !scoped && !roots && !terminals {
                        state.overlay = match state.overlay_query.chars().next() {
                            Some('>') => Overlay::CommandPalette,
                            Some(':') => Overlay::GoToLine,
                            _ => Overlay::QuickOpen,
                        };
                        if state.overlay_query.starts_with('@') {
                            if !before || (fresh && state.document_symbol_picker.is_none()) {
                                state.show_document_symbols();
                            }
                        } else {
                            state.document_symbol_picker = None;
                        }
                    }
                    let mut data = if stale {
                        const MESSAGE: &str = "Workspace folders changed. Choose a folder again.";
                        if enter.is_some() {
                            cancel = true;
                            state.toast(NotificationLevel::Warning, MESSAGE);
                        }
                        Results {
                            items: Vec::new(),
                            filter: "",
                            empty: format!("{MESSAGE} (Esc to close)"),
                            waiting: false,
                        }
                    } else {
                        results(state, &state.overlay_query)
                    };
                    let reset = fresh || edit.changed() || unscoped || moved;
                    let enter = state.file_ranking.submit(enter, data.waiting, reset);
                    if reset {
                        state.overlay_selected_idx = if direct && data.filter.is_empty() {
                            state
                                .document_symbol_picker
                                .as_ref()
                                .and_then(|picker| picker.local)
                                .map_or(0, |(_, _, index)| index)
                        } else if terminals && data.filter.is_empty() {
                            data.items.iter().position(|item| matches!(item.action,
                                Action::Terminal(id) if Some(id) == state.terminal_manager.active_id()
                            )).unwrap_or_default()
                        } else if is_theme && data.filter.is_empty() {
                            data.items
                                .iter()
                                .position(|item| item.icon.is_some())
                                .unwrap_or_default()
                        } else {
                            0
                        };
                    }
                    let old = state.overlay_selected_idx;
                    let index = match jump {
                        Some(Key::Home) => 0,
                        Some(Key::End) => data.items.len().saturating_sub(1),
                        _ => navigate(old, data.items.len()),
                    };
                    state.overlay_selected_idx = index;
                    if is_theme && (old != index || edit.changed()) {
                        if let Some(Item { label, action: Action::Theme(path), .. }) =
                            data.items.get(index)
                        {
                            preview = resolve_theme(label, path.as_ref()).ok();
                        }
                    }
                    let mut picked = enter.filter(|target| {
                        data.items.get(index).is_some_and(|item| {
                            *target == OpenTarget::Active || item.can_open_beside(state)
                        })
                    }).map(|target| (index, target));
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
                            // Keep the keyboard selection visible in the next frame,
                            // even when Ctrl+End jumps across the whole result set.
                            .animated(false)
                            .max_height(height)
                            .min_scrolled_height(row_height)
                            .auto_shrink([false, true]);
                        if reset {
                            scroll = scroll.vertical_scroll_offset(0.);
                        }
                        scroll.show(ui, |ui| {
                            for (i, item) in data.items.iter().enumerate() {
                                let (rect, response) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), row_height),
                                    Sense::hover(),
                                );
                                if i == index && (reset || old != index || jump.is_some()) {
                                    response.scroll_to_me(None);
                                }
                                if !ui.is_rect_visible(rect) {
                                    continue;
                                }
                                let hovered = ui.rect_contains_pointer(rect);
                                if i == index {
                                    ui.painter().rect_filled(rect, 3, selected);
                                } else if hovered {
                                    ui.painter().rect_filled(rect, 3, p.list_hover_bg);
                                }
                                let colors = if i == index {
                                    focused_colors
                                } else if hovered {
                                    hovered_colors
                                } else {
                                    normal
                                };
                                let fg = colors[0];
                                let gear = matches!(item.action, Action::Command(_))
                                    && rect.width() > 200.;
                                let side = rect.width() > 120. && item.can_open_beside(state);
                                let response = if let Action::Folder(entry) = &item.action {
                                    let (link, change) = crate::ui::recent::controls(
                                        ui,
                                        rect,
                                        response.id,
                                        entry,
                                        i == index,
                                        fg,
                                    );
                                    if change.is_some() {
                                        recent_change = change;
                                    }
                                    link
                                } else {
                                    // Keep row actions separate from the main hit area,
                                    // even on the first frame with the pointer inside it.
                                    let target = if gear || side {
                                        rect.with_max_x(rect.right() - 24.)
                                    } else {
                                        rect
                                    };
                                    ui.interact(
                                        target,
                                        row::target(response.id, item),
                                        Sense::click(),
                                    )
                                };
                                if (gear || side) && row::action_button(
                                    ui, rect, response.id, i == index || hovered, fg, side,
                                ) {
                                    if side {
                                        picked = Some((i, OpenTarget::Beside));
                                    } else {
                                        chosen = Some(Item::new(
                                            String::new(),
                                            Action::Command(
                                                "workbench.action.openGlobalKeybindings".into(),
                                            ),
                                        ));
                                    }
                                }
                                row::paint(ui, &response, item, state, data.filter, colors);
                                if response.clicked() {
                                    picked = Some((i, OpenTarget::Active));
                                }
                                let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                                if roots {
                                    roots::tooltip(response, item);
                                }
                            }
                        });
                    }
                    if let Some((i, selection)) = picked {
                        target = selection;
                        chosen = Some(data.items.swap_remove(i));
                    }
                });
        });
    cancel |= !fresh
        && ctx.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|pos| !area.response.rect.contains(pos))
        });
    if !cancel {
        if let Some(change) = recent_change {
            crate::ui::recent::apply(state, change);
            ctx.request_repaint();
            return;
        }
    }
    if !cancel && chosen.is_none() {
        if let Some(mut theme) = preview {
            theme.customize(&state.settings.extra);
            state.theme_before_preview.get_or_insert_with(|| state.theme.clone());
            state.palette = ThemePalette::for_settings(&theme, &state.settings);
            state.theme = theme;
            ctx.request_repaint();
        }
    }
    if cancel || chosen.is_some() {
        state.file_ranking.clear();
        super::cancel_theme_preview(state);
        release_focus(ctx);
        state.document_symbol_picker = None;
        state.overlay = Overlay::None;
        if let Some(item) = chosen.filter(|_| !cancel) {
            item.run(state, ctx, target);
        }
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
    fn quick_input_regrows_after_filtering_and_switching_to_file_icon_theme() -> anyhow::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let file = root.join("main.rs");
        std::fs::write(&file, "fn main() {}")?;
        state.open_file(&file).expect("open editor");
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        for size in [vec2(1360., 840.), vec2(280., 210.)] {
            let screen = Rect::from_min_size(egui::Pos2::ZERO, size);
            let frame = |state: &mut VsrAppState, events| {
                let input = RawInput { screen_rect: Some(screen), events, ..Default::default() };
                ctx.run(input, |ctx| super::super::show(state, ctx))
            };
            let visible = |output: &egui::FullOutput, label: &str| {
                let (bounds, clip) = output
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => {
                            Some((t.visual_bounding_rect(), s.clip_rect.intersect(screen)))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {label} on {size:?}"));
                assert!(
                    clip.contains(bounds.center())
                        && clip.top() <= bounds.top()
                        && clip.bottom() >= bounds.bottom(),
                    "{label} {bounds:?} clipped by {clip:?}"
                );
            };
            crate::actions::open_overlay(&mut state, Overlay::CommandPalette);
            let _ = frame(&mut state, vec![]);
            let _ = frame(&mut state, vec![Event::Text("File Icon Theme".into())]);
            visible(&frame(&mut state, vec![]), "Preferences: File Icon Theme");
            let _ = frame(&mut state, vec![key(Key::Enter)]);
            assert_eq!(state.overlay, Overlay::IconThemePicker);
            let _ = frame(&mut state, vec![]);
            let _ = frame(&mut state, vec![key(Key::ArrowDown)]);
            assert_eq!(state.overlay_selected_idx, 1);
            let picker = frame(&mut state, vec![]);
            let _ = frame(&mut state, vec![Event::Text("s".into())]);
            assert_eq!(results(&state, &state.overlay_query).items.len(), 1);
            let _ = frame(&mut state, vec![key(Key::Backspace)]);
            let cleared = frame(&mut state, vec![]);
            for theme in FileIconTheme::ALL {
                visible(&picker, theme.label());
                visible(&cleared, theme.label());
            }
            let _ = frame(&mut state, vec![key(Key::Escape)]);
        }
        Ok(())
    }

    #[test]
    fn file_icon_theme_picker_cancels_and_commits_only_to_active_profile() -> anyhow::Result<()> {
        use std::fs;
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let base = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        base.ensure_dirs()?;
        let paths = base.create_profile("Работа")?;
        let user = paths.settings_path();
        let original = "{\r\n    // 注释\r\n    \"custom.data\": [42],\r\n}\r\n";
        fs::write(&user, original)?;
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let frame = |state: &mut VsrAppState, events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(520., 320.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| super::super::show(state, ctx));
        };
        crate::actions::open_overlay(&mut state, Overlay::CommandPalette);
        frame(&mut state, vec![]);
        frame(&mut state, vec![Event::Text("Preferences: File Icon Theme".into())]);
        frame(&mut state, vec![key(Key::Enter)]);
        assert_eq!(state.overlay, Overlay::IconThemePicker);
        frame(&mut state, vec![]);
        frame(&mut state, vec![key(Key::ArrowDown)]);
        assert_eq!(state.overlay_selected_idx, 1);
        frame(&mut state, vec![key(Key::Escape)]);
        assert_eq!(state.overlay, Overlay::None);
        assert_eq!(state.palette.file_icons, FileIconTheme::Seti);
        assert_eq!(fs::read_to_string(&user)?, original);

        state.open_file(&user).expect("open User settings");
        for (index, theme) in [FileIconTheme::Minimal, FileIconTheme::Hidden, FileIconTheme::Seti]
            .into_iter()
            .enumerate()
        {
            execute_command(&mut state, &ctx, "workbench.action.selectIconTheme");
            frame(&mut state, vec![]);
            assert_eq!(state.overlay_selected_idx, index);
            frame(&mut state, vec![key(Key::ArrowDown)]);
            frame(&mut state, vec![key(Key::Enter)]);
            assert_eq!(state.overlay, Overlay::None);
            assert_eq!(state.palette.file_icons, theme);
            let text = fs::read_to_string(&user)?;
            assert!(text.contains("\r\n    // 注释\r\n    \"custom.data\": [42],\r\n"));
            let raw = vsr_config::parse_jsonc_value(&text)?;
            assert_eq!(
                vsr_config::parse_jsonc_value(&state.active_doc().unwrap().buffer.text())?,
                raw
            );
            assert_eq!(raw.get("workbench.iconTheme"), Some(&serde_json::Value::from(theme.id())));
            state.reload_workspace_settings();
            state.set_theme("Default Light Modern");
            assert_eq!(state.palette.file_icons, theme);
            assert_eq!(state.settings.workbench_icon_theme.as_deref(), theme.id());
        }
        state.active_doc_mut().unwrap().insert_text("// unsaved");
        let before = fs::read_to_string(&user)?;
        assert!(crate::ui::settings_view::save_icon_theme(&mut state, &ctx, FileIconTheme::Hidden)
            .is_err());
        assert_eq!(fs::read_to_string(&user)?, before);
        assert!(state.active_doc().unwrap().is_dirty());
        assert!(!base.settings_path().exists());
        Ok(())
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
        assert_eq!(
            state.overlay,
            Overlay::ConfirmCloseTab { tab_id, remaining: Vec::new(), bulk: true }
        );
    }

    #[test]
    fn folder_picker_uses_the_physical_scope_and_never_treats_files_as_commands(
    ) -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut state = VsrAppState::new_with_paths(
            None,
            crate::LogBuffer::default(),
            vsr_core::AppPaths::from_root_dirs(
                root.join("config"),
                root.join("data"),
                root.join("cache"),
            ),
        )?;
        let a = root.join("one");
        let b = root.join("two");
        let scope = b.join("@shared");
        let other = a.join("@shared").join("@notes.rs");
        let exact = scope.join("@notes.rs");
        for path in [&other, &exact] {
            std::fs::create_dir_all(path.parent().unwrap())?;
            std::fs::write(path, "one\ntwo\n")?;
        }
        state.workspace_root = Some(a.clone());
        state.folders = vec![(a, "Same".into()), (b, "Same".into())];
        let old = state.open_file(&other).unwrap();
        state.active_doc_mut().unwrap().insert_text("unsaved ");
        state.new_untitled_tab();
        state.file_index = vec![other.clone(), exact.clone()].into();
        let frame = |state: &mut VsrAppState, events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(260., 210.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| super::super::show(state, ctx));
        };
        crate::actions::execute_command(&mut state, &ctx, "breadcrumbs.focusAndSelect");
        assert_eq!(state.overlay, Overlay::None);
        let scope =
            crate::state::quick_open::FolderScope::for_file(&state, &exact, &scope).unwrap();
        crate::actions::open_overlay(&mut state, Overlay::QuickOpenFolder(scope.clone()));
        frame(&mut state, vec![]);
        assert_eq!(results(&state, "").items.len(), 1);
        frame(&mut state, vec![Event::Text("@notes.rs:2:2".into())]);
        frame(&mut state, vec![key(Key::ArrowLeft)]);
        assert_eq!(state.overlay, Overlay::QuickOpenFolder(scope.clone()));
        assert!(state.document_symbol_picker.is_none());
        let selected = results(&state, &state.overlay_query);
        assert_eq!(selected.items.len(), 1);
        assert_eq!(selected.items[0].detail, "Same/@shared");
        frame(&mut state, vec![key(Key::Enter)]);
        assert_eq!(state.overlay, Overlay::None);
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.path.as_deref(), Some(exact.as_path()));
        assert_eq!(doc.cursor_position(), Position::new(1, 1));
        assert!(state.tabs.iter().find(|t| t.id == old).unwrap().is_dirty());
        crate::actions::execute_command(&mut state, &ctx, "breadcrumbs.focusAndSelect");
        assert_eq!(state.overlay, Overlay::QuickOpenFolder(scope.clone()));
        frame(&mut state, vec![]);
        frame(&mut state, vec![key(Key::ArrowLeft)]);
        let parent = scope.step(&state, false).unwrap();
        assert_eq!(parent.dir, state.folders[1].0);
        assert_eq!(state.overlay, Overlay::QuickOpenFolder(parent.clone()));
        frame(&mut state, vec![key(Key::ArrowLeft)]);
        assert_eq!(state.overlay, Overlay::QuickOpenFolder(parent));
        frame(&mut state, vec![key(Key::ArrowRight)]);
        assert_eq!(state.overlay, Overlay::QuickOpenFolder(scope.clone()));
        frame(&mut state, vec![key(Key::ArrowRight)]);
        frame(&mut state, vec![Event::Text(">Close All Editors".into()), key(Key::Enter)]);
        assert_eq!(state.overlay, Overlay::QuickOpenFolder(scope.clone()));
        frame(&mut state, vec![key(Key::Escape)]);
        assert_eq!(state.overlay, Overlay::None);
        crate::actions::open_overlay(&mut state, Overlay::QuickOpenFolder(scope));
        frame(&mut state, vec![]);
        frame(&mut state, vec![key(Key::Backspace)]);
        assert_eq!(state.overlay, Overlay::QuickOpen);
        assert_eq!(results(&state, "notes.rs").items.len(), 2);
        Ok(())
    }

    #[test]
    fn branch_picker_requires_a_repository_and_full_object_id_for_remote_tracking() {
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
        state.git.current.root = Some(std::env::temp_dir());
        assert_eq!(results(&state, "origin").items.len(), 0);
        state.git.current.snapshot.branches[2].last_commit_hash = Some("b".repeat(40));
        let rows = results(&state, "origin");
        assert_eq!(rows.items[0].label, "Track origin/main…");
        assert!(matches!(rows.items[0].action, Action::Track(_)));
        assert!(matches!(results(&state, "@docs").items[0].action, Action::Checkout(_)));
        let name = "draft\u{202e}dev";
        state.git.current.snapshot.branches[1].name = name.into();
        state.git.current.snapshot.branches[1].upstream = Some(format!("origin/{name}"));
        let rows = results(&state, "draft");
        assert_eq!(rows.items[0].label, r"draft\u{202e}dev");
        assert_eq!(rows.items[0].detail, r"origin/draft\u{202e}dev");
        assert!(matches!(&rows.items[0].action, Action::Checkout(raw) if raw == name));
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
