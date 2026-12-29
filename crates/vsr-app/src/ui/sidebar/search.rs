use std::collections::BTreeSet;
use std::path::Path;

use egui::{text::LayoutJob, Align2, FontId, Key, Response, TextEdit, TextFormat, UiBuilder};
use vsr_workspace::SearchResult;

use super::{
    controls, explorer_button, header_bar, icons, vec2, BTreeMap, PathBuf, Rect, RichText,
    ScrollArea, Sense, Ui, VsrAppState, ROW,
};
use crate::state::WorkspaceSearchState;
use crate::theme::ThemePalette;

mod labels;
#[cfg(test)]
mod scope_tests;

pub(super) fn in_folder(state: &mut VsrAppState, ctx: &egui::Context, dir: PathBuf) {
    if crate::app::modal_input_active(state, ctx) {
        return;
    }
    if state.remote.is_mounted()
        || !dir.is_absolute()
        || state.roots().iter().filter(|root| dir.starts_with(root)).count() != 1
    {
        state.toast(
            vsr_core::NotificationLevel::Warning,
            "Choose a folder in this local workspace.",
        );
        return;
    }
    if state.search.replace_apply_running {
        state.toast(vsr_core::NotificationLevel::Info, "Wait for Replace All to finish.");
        return;
    }
    state.search.folder_scope = Some(dir);
    focus(state, ctx, false, true);
}

#[derive(Clone, Default)]
struct SearchView {
    last_pass: Option<u64>,
    generation: u64,
    details: bool,
    collapsed: BTreeSet<PathBuf>,
    confirm_generation: Option<u64>,
    applying: bool,
    selected: Option<(PathBuf, usize)>,
    offsets: labels::PreviewOffsets,
}

fn selection(state: &VsrAppState, ctx: &egui::Context) -> Option<String> {
    if !state.editor_focused
        || state.terminal_focused
        || state.debug_console_focused
        || state.find_bar.open
        || crate::app::editing_text_field(ctx)
    {
        return None;
    }
    let doc = state.active_doc()?;
    let [cursor] = doc.cursors.as_slice() else { return None };
    // Bound the rope slice before materializing a selection such as Select All.
    if !(1..=256).contains(&(cursor.end() - cursor.start())) {
        return None;
    }
    let text = cursor.selected_text(&doc.buffer);
    if text.trim().is_empty()
        || text.contains(['\u{200b}', '\u{feff}'])
        || !matches!(crate::ui::review::text(&text), std::borrow::Cow::Borrowed(_))
    {
        return None;
    }
    Some(if state.search.use_regex { vsr_workspace::search::escape_literal(&text) } else { text })
}

/// Commands focus the fields even when Search is visible. The activity icon
/// retains the ordinary sidebar toggle behavior.
pub(crate) fn focus_search(state: &mut VsrAppState, ctx: &egui::Context, replace: bool) {
    focus(state, ctx, replace, false);
}

fn focus(state: &mut VsrAppState, ctx: &egui::Context, replace: bool, scoped: bool) {
    if crate::app::modal_input_active(state, ctx) {
        return;
    }
    state.sidebar_visible = true;
    state.active_view = crate::state::ActivityView::Search;
    ctx.request_repaint();
    if state.search.replace_apply_running {
        return;
    }
    let seed = selection(state, ctx).filter(|text| *text != state.search.query);
    if scoped || seed.is_some() || state.search.show_replace != replace {
        state.invalidate_replace_preview();
    }
    if scoped || seed.is_some() {
        if let Some(text) = seed {
            state.search.query = text;
        }
        state.trigger_workspace_search();
    }
    state.search.show_replace = replace;
    state.search.request_focus = true;
    state.find_bar.request_focus = false;
    controls::take_keyboard(state);
    ctx.memory_mut(|m| m.stop_text_input());
}

fn select_field(ui: &Ui, hint: &str, value: &str) {
    use egui::text::{CCursor, CCursorRange};
    let id = ui.id().with(hint);
    ui.memory_mut(|m| m.request_focus(id));
    let mut field = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    field.cursor.set_char_range(Some(CCursorRange::two(
        CCursor::new(0),
        CCursor::new(value.chars().count()),
    )));
    field.store(ui.ctx(), id);
}

pub(super) fn show_search(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let id = ui.id().with(("search", &state.workspace_root));
    let mut view = ui.data_mut(|d| d.remove_temp::<SearchView>(id)).unwrap_or_default();
    let pass = ui.ctx().cumulative_pass_nr();
    let modal = crate::app::modal_input_active(state, ui.ctx());
    let request = std::mem::take(&mut state.search.request_focus) && !modal;
    let seeded = request && state.search.last_generation != view.generation;
    let mut focus = !request && !modal && view.last_pass.is_none_or(|last| pass > last + 1);
    view.last_pass = Some(pass);
    let mut refresh = view.applying && !state.search.replace_apply_running;
    let mut changed = false;
    let mut preview = false;
    let mut invalidate = false;
    let mut focused = false;
    ui.spacing_mut().item_spacing.y = 0.0;
    let search = &mut state.search;
    if search.replace_apply_running || modal {
        ui.disable();
    }
    header_bar(ui, &p, "SEARCH", |ui| {
        let more = explorer_button(ui, &p, '\u{ea7c}', "More Actions…");
        controls::popup(ui, &more, |ui| {
            if ui.selectable_label(search.show_replace, "Replace in Files").clicked() {
                search.show_replace = !search.show_replace;
                invalidate = true;
            }
            if ui.selectable_label(view.details, "Show Search Details").clicked() {
                view.details = !view.details;
            }
            if ui.button("Focus Search").clicked() {
                focus = true;
            }
        });
        let (glyph, tip) = if view.collapsed.is_empty() {
            ('\u{eac5}', "Collapse All")
        } else {
            ('\u{eb95}', "Expand All")
        };
        if explorer_button(ui, &p, glyph, tip).clicked() {
            if view.collapsed.is_empty() {
                view.collapsed.extend(search.summary.results.iter().map(|r| r.path.clone()));
                view.collapsed.extend(search.replace_preview.iter().map(|r| r.path.clone()));
            } else {
                view.collapsed.clear();
            }
        }
        if explorer_button(ui, &p, '\u{eabf}', "Clear Search Results").clicked() {
            search.folder_scope = None;
            search.query.clear();
            search.replace_text.clear();
            search.include_glob.clear();
            search.exclude_glob.clear();
            changed = true;
            focus = true;
        }
        refresh |= explorer_button(ui, &p, '\u{eb37}', "Refresh Search").clicked();
    });

    if let Some(folder) = &search.folder_scope {
        let label =
            labels::folder(folder, &state.folders).unwrap_or_else(|| folder.display().to_string());
        let mut clear = false;
        ui.horizontal(|ui| {
            clear = ui.small_button("×").on_hover_text("Search all workspace folders").clicked();
            let label = crate::ui::review::text(&label);
            ui.add(egui::Label::new(RichText::new(format!("In  {label}")).strong()).truncate())
                .on_hover_text(crate::ui::review::text(&folder.to_string_lossy()).as_ref());
        });
        if clear {
            search.folder_scope = None;
            changed = true;
            focus = true;
        }
    }
    ui.add_space(5.0);
    let (_, mut row) = ui.allocate_space(vec2(ui.available_width(), 26.0));
    let mut toggle = row;
    toggle.max.x = toggle.left() + 22.0;
    if search.show_replace {
        toggle.max.y += 30.0;
    }
    let glyph = if search.show_replace { '\u{eab4}' } else { '\u{eab6}' };
    if icon(ui, &p, toggle, glyph, "Toggle Replace", false).clicked() {
        search.show_replace = !search.show_replace;
        invalidate = true;
    }

    row.min.x += 22.0;
    row.max.x -= 12.0;
    if request && ui.is_enabled() {
        if search.show_replace && !search.query.is_empty() {
            select_field(ui, "Replace", &search.replace_text);
        } else {
            select_field(ui, "Search", &search.query);
        }
    }
    let query = field(ui, &p, row, &mut search.query, "Search", 66.0);
    if focus && ui.is_enabled() {
        query.request_focus();
    }
    focused |= query.has_focus();
    changed |= query.changed();
    refresh |= submitted(&query);
    for (index, (value, glyph, tip)) in [
        (&mut search.case_sensitive, '\u{eab1}', "Match Case"),
        (&mut search.whole_word, '\u{eb7e}', "Match Whole Word"),
        (&mut search.use_regex, '\u{eb38}', "Use Regular Expression"),
    ]
    .into_iter()
    .enumerate()
    {
        let center = row.right_center() - vec2(56.0 - 21.0 * index as f32, 0.0);
        let rect = Rect::from_center_size(center, vec2(21.0, 21.0));
        if icon(ui, &p, rect, glyph, tip, *value).clicked() {
            *value = !*value;
            changed = true;
            query.request_focus();
        }
    }

    if search.show_replace {
        ui.add_space(4.0);
        let mut replace = row.translate(vec2(0.0, 30.0));
        ui.allocate_space(vec2(ui.available_width(), 26.0));
        let mut actions = replace;
        actions.min.x = actions.right() - 44.0;
        replace.max.x = actions.left() - 2.0;
        let resp = field(ui, &p, replace, &mut search.replace_text, "Replace", 0.0);
        invalidate |= resp.changed();
        focused |= resp.has_focus();
        preview |= submitted(&resp);
        let mut bar = ui.new_child(
            UiBuilder::new()
                .id_salt("replace-actions")
                .max_rect(actions)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        bar.spacing_mut().item_spacing.x = 0.0;
        if search.query.is_empty() || search.replace_running {
            bar.disable();
        }
        preview |=
            explorer_button(&mut bar, &p, '\u{eb2f}', "Preview Replacements (Enter)").clicked();
        if search.replace_preview.is_empty() {
            bar.disable();
        }
        if explorer_button(&mut bar, &p, '\u{eb3c}', "Replace All…").clicked() {
            view.confirm_generation = Some(search.replace_generation);
        }
    }

    let (_, details) = ui.allocate_space(vec2(ui.available_width(), 20.0));
    let toggle = Rect::from_center_size(details.right_center() - vec2(22.0, 0.0), vec2(24.0, 19.0));
    let filtered = !search.include_glob.is_empty() || !search.exclude_glob.is_empty();
    if icon(ui, &p, toggle, '\u{ea7c}', "Toggle Search Details", filtered && !view.details)
        .clicked()
    {
        view.details = !view.details;
    }
    if view.details {
        for (text, label, hint) in [
            (&mut search.include_glob, "files to include", "e.g. *.rs, *.toml"),
            (&mut search.exclude_glob, "files to exclude", "e.g. target/**"),
        ] {
            let (_, caption) = ui.allocate_space(vec2(ui.available_width(), 20.0));
            ui.painter().text(
                caption.left_center() + vec2(22.0, 0.0),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(12.0),
                p.side_bar_fg,
            );
            let (_, mut rect) = ui.allocate_space(vec2(ui.available_width(), 25.0));
            rect.min.x = row.min.x;
            rect.max.x = row.max.x;
            let response = field(ui, &p, rect, text, hint, 0.0);
            changed |= response.changed();
            focused |= response.has_focus();
            refresh |= submitted(&response);
        }
        ui.add_space(6.0);
    }
    if focused || query.has_focus() || view.confirm_generation.is_some() {
        controls::take_keyboard(state);
    }
    if changed || invalidate {
        state.invalidate_replace_preview();
    }
    if changed || seeded {
        view.collapsed.clear();
        view.selected = None;
    }
    if changed || refresh {
        state.trigger_workspace_search();
    }
    if preview && !state.search.replace_running && !state.search.query.is_empty() {
        state.trigger_replace_preview();
    }

    let search = &state.search;
    if let Some(generation) = view.confirm_generation {
        if generation != search.replace_generation || search.replace_preview.is_empty() {
            view.confirm_generation = None;
        } else {
            let count: usize = search.replace_preview.iter().map(|r| r.replacement_count).sum();
            let message = format!(
                "Apply {} for “{}”? Files changed since preview will be skipped.",
                labels::quantity(count, "replacement"),
                search.query
            );
            if let Some(confirmed) = controls::confirmation(ui, &p, "Replace All", &message) {
                view.confirm_generation = None;
                if confirmed {
                    state.trigger_replace_all();
                }
            }
        }
    }
    view.applying = state.search.replace_apply_running;
    view.generation = state.search.last_generation;
    if let Some((path, line, col)) = results(ui, state, &mut view, changed || seeded) {
        view.selected = Some((path.clone(), line));
        state.open_file_at(&path, line, col);
    }
    ui.data_mut(|d| d.insert_temp(id, view));
}

fn field(
    ui: &mut Ui,
    p: &ThemePalette,
    rect: Rect,
    text: &mut String,
    hint: &str,
    reserve: f32,
) -> Response {
    ui.painter().rect_filled(rect, 3, p.input_bg);
    let mut area = rect;
    area.max.x -= reserve;
    let id = ui.id().with(hint);
    let mut input = ui.new_child(UiBuilder::new().max_rect(area));
    let response = input.add(
        TextEdit::singleline(text)
            .id(id)
            .hint_text(RichText::new(hint).size(13.0).color(p.muted_fg))
            .frame(false)
            .vertical_align(egui::Align::Center)
            .margin(egui::Margin::symmetric(6, 0))
            .font(FontId::proportional(13.0))
            .text_color(p.input_fg)
            .min_size(area.size())
            .desired_width(f32::INFINITY),
    );
    controls::focus_border(ui, p, rect, response.has_focus());
    response
}

fn submitted(response: &Response) -> bool {
    if response.lost_focus() && response.ctx.input(|i| i.key_pressed(Key::Enter)) {
        response.request_focus();
        true
    } else {
        false
    }
}

fn icon(
    ui: &mut Ui,
    p: &ThemePalette,
    rect: Rect,
    glyph: char,
    tip: &str,
    selected: bool,
) -> Response {
    let response = ui.interact(rect, ui.id().with(tip), Sense::click());
    if selected {
        ui.painter().rect_filled(rect.shrink(0.5), 3, p.list_active_selection_bg);
        controls::focus_border(ui, p, rect, true);
    } else if response.hovered() {
        ui.painter().rect_filled(rect.shrink(1.0), 3, p.side_bar_fg.gamma_multiply(0.12));
    }
    icons::codicon(ui.painter(), rect.center(), glyph, 16.0, p.side_bar_fg);
    response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip)
}

enum Row<'a> {
    File(&'a Path, usize),
    Match(&'a SearchResult),
    Change(usize, bool),
}

fn results(
    ui: &mut Ui,
    state: &VsrAppState,
    view: &mut SearchView,
    reset: bool,
) -> Option<(PathBuf, usize, usize)> {
    let p = &state.palette;
    let search = &state.search;
    let replacing = search.show_replace && !search.replace_preview.is_empty();
    let mut groups = BTreeMap::<&Path, Vec<Row<'_>>>::new();
    if replacing {
        for (index, change) in search.replace_preview.iter().enumerate() {
            let group = groups.entry(&change.path).or_default();
            group.push(Row::Change(index, false));
            group.push(Row::Change(index, true));
        }
    } else if !search.running && search.error.is_none() && !search.query.is_empty() {
        for hit in &search.summary.results {
            groups.entry(&hit.path).or_default().push(Row::Match(hit));
        }
    }
    let mut rows = Vec::new();
    let mut total = 0;
    let files = groups.len();
    for (path, group) in groups {
        let count = group
            .iter()
            .map(|r| match r {
                Row::Match(hit) if hit.match_count == 0 => hit.match_ranges.len().max(1),
                Row::Match(hit) => hit.match_count,
                Row::Change(index, true) => search.replace_preview[*index].replacement_count,
                _ => 0,
            })
            .sum::<usize>();
        total += count;
        rows.push(Row::File(path, count));
        if !view.collapsed.contains(path) {
            rows.extend(group);
        }
    }
    egui::Frame::new().inner_margin(egui::Margin { left: 22, right: 12, top: 0, bottom: 4 }).show(
        ui,
        |ui| {
            if let Some(err) = &search.error {
                ui.colored_label(p.error_fg, err);
            } else if search.running {
                ui.label(RichText::new("Searching…").size(12.0).color(p.muted_fg));
            } else if !search.query.is_empty() {
                let summary = if state.workspace_root.is_none() {
                    "Open a folder to search the workspace.".to_owned()
                } else if total == 0 {
                    "No results found.".to_owned()
                } else {
                    let suffix = if search.summary.truncated { "+" } else { "" };
                    let noun = match (replacing, total) {
                        (true, 1) => "replacement",
                        (true, _) => "replacements",
                        (false, 1) => "result",
                        _ => "results",
                    };
                    let file = if files == 1 { "file" } else { "files" };
                    format!("{total}{suffix} {noun} in {files} {file}")
                };
                ui.label(RichText::new(summary).size(12.0).color(p.side_bar_fg))
                    .on_hover_text(format!("{} files searched", search.summary.files_searched));
            }
            if search.show_replace {
                replace_status(ui, search, p);
            }
        },
    );

    let mut jump = None;
    let mut scroll = ScrollArea::vertical().id_salt("search-results").auto_shrink([false, false]);
    if reset {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    scroll.show_rows(ui, ROW, rows.len(), |ui, range| {
        for i in range {
            let (mut rect, resp) =
                ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.hovered() {
                ui.painter().rect_filled(rect, 0, p.list_hover_bg);
            }
            if let Row::File(path, count) = rows[i] {
                let collapsed = view.collapsed.contains(path);
                icons::codicon(
                    ui.painter(),
                    rect.left_center() + vec2(16.0, 0.0),
                    if collapsed { '\u{eab6}' } else { '\u{eab4}' },
                    16.0,
                    p.side_bar_fg,
                );
                rect.min.x += 26.0;
                labels::file(ui, state, controls::count_badge(ui, p, rect, count), path);
                if resp.on_hover_text(path.display().to_string()).clicked()
                    && !view.collapsed.remove(path)
                {
                    view.collapsed.insert(path.to_owned());
                }
                continue;
            }

            let (path, line, col, job) = match rows[i] {
                Row::Match(hit) => {
                    (&hit.path, hit.line, hit.column, match_label(p, hit, rect.width()))
                }
                Row::Change(index, new) => {
                    let change = &search.replace_preview[index];
                    let offset = view.offsets.for_line(search.replace_generation, index, change);
                    let (sign, color, text) = if new {
                        ("+", p.git_added, &change.new_line)
                    } else {
                        ("−", p.git_deleted, &change.old_line)
                    };
                    let mut job = LayoutJob::simple_singleline(
                        format!("{sign} {}", labels::excerpt(text, offset, rect.width())),
                        FontId::monospace(12.0),
                        color,
                    );
                    job.wrap =
                        egui::text::TextWrapping::truncate_at_width((rect.width() - 54.0).max(1.0));
                    (&change.path, change.line, 1, job)
                }
                Row::File(..) => continue,
            };
            if view.selected.as_ref().is_some_and(|(file, num)| file == path && *num == line) {
                ui.painter().rect_filled(rect, 0, p.list_active_selection_bg);
            }
            rect.min.x += 46.0;
            rect.max.x -= 8.0;
            let galley = ui.fonts(|f| f.layout_job(job));
            let pos = rect.left_center() - vec2(0.0, galley.size().y * 0.5);
            ui.painter_at(rect).galley(pos, galley, p.side_bar_fg);
            if resp.on_hover_text(format!("{}:{line}:{col}", path.display())).clicked() {
                jump = Some((path.clone(), line, col));
            }
        }
    });
    jump
}

fn match_label(p: &ThemePalette, hit: &SearchResult, width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let text = &hit.line_text;
    let normal = TextFormat {
        font_id: FontId::proportional(13.0),
        color: p.side_bar_fg,
        ..Default::default()
    };
    let highlighted = TextFormat { background: p.editor_find_match_bg, ..normal.clone() };
    let first = hit.match_ranges.first().map_or(text.len(), |m| m.0);
    let prefix = &text[..first];
    let indent = prefix.len() - prefix.trim_start().len();
    let mut start = indent;
    // Keep the first hit visible even on long lines or at the minimum sidebar width.
    let context = (width / 22.0) as usize;
    if let Some((offset, _)) = prefix[start..].char_indices().rev().nth(context) {
        start += offset;
    }
    if start > indent || hit.column > prefix.chars().count() + 1 {
        job.append("…", 0.0, normal.clone());
    }
    for &(from, to) in &hit.match_ranges {
        job.append(&text[start..from], 0.0, normal.clone());
        job.append(&text[from..to], 0.0, highlighted.clone());
        start = to;
    }
    job.append(&text[start..], 0.0, normal);
    job
}

fn replace_status(ui: &mut Ui, search: &WorkspaceSearchState, p: &ThemePalette) {
    use vsr_workspace::ReplaceFileOutcome::*;
    if let Some(err) = &search.replace_error {
        ui.colored_label(p.error_fg, err);
    } else if search.replace_running {
        ui.label(RichText::new("Working…").size(12.0).color(p.muted_fg));
    } else if let Some(applied) = &search.replace_applied {
        let conflicts =
            applied.results.iter().filter(|r| matches!(r.outcome, Modified(_) | Deleted)).count();
        let errors = applied.results.iter().filter(|r| matches!(r.outcome, Error(_))).count();
        let mut parts = vec![format!(
            "Replaced {} in {}",
            labels::quantity(applied.replacements_applied, "occurrence"),
            labels::quantity(applied.files_modified, "file")
        )];
        if applied.cancelled {
            parts.push("cancelled".to_owned());
        }
        if conflicts > 0 {
            parts.push(labels::quantity(conflicts, "conflict"));
        }
        if errors > 0 {
            parts.push(labels::quantity(errors, "error"));
        }
        let color =
            if conflicts + errors > 0 || applied.cancelled { p.warning_fg } else { p.muted_fg };
        ui.label(RichText::new(parts.join(" · ")).size(12.0).color(color));
        if conflicts + errors > 0 {
            ui.collapsing(RichText::new("Skipped files").size(12.0).color(p.side_bar_fg), |ui| {
                // Keep every conflict inspectable without laying out thousands
                // of paths in a narrow sidebar or relying on a hover timeout.
                let skipped = applied
                    .results
                    .iter()
                    .filter_map(|item| {
                        let reason = match &item.outcome {
                            Modified(_) => "Changed since preview",
                            Deleted => "Deleted since preview",
                            Error(message) => message.as_str(),
                            _ => return None,
                        };
                        Some((&item.path, reason))
                    })
                    .collect::<Vec<_>>();
                let id = ui.id().with(("skipped-file", search.replace_generation));
                let mut index =
                    ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(0).min(skipped.len() - 1);
                if skipped.len() > 1 {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if ui.small_button("‹").clicked() {
                            index = (index + skipped.len() - 1) % skipped.len();
                        }
                        ui.label(format!("{} / {}", index + 1, skipped.len()));
                        if ui.small_button("›").clicked() {
                            index = (index + 1) % skipped.len();
                        }
                    });
                    ui.data_mut(|d| d.insert_temp(id, index));
                }
                let (path, reason) = skipped[index];
                ScrollArea::vertical().id_salt((id, index)).max_height(110.0).show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(reason).size(12.0).color(p.warning_fg))
                            .wrap(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(path.display().to_string())
                                .size(12.0)
                                .color(p.side_bar_fg),
                        )
                        .wrap(),
                    );
                });
            });
        }
    } else if !search.replace_preview.is_empty() {
        ui.label(RichText::new("Preview changes").size(12.0).color(p.muted_fg));
    }
}
