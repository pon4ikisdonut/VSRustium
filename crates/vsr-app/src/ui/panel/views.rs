use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use egui::{vec2, Align2, FontId, Key, Rect, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder};
use vsr_core::{Diagnostic, DiagnosticSeverity};

use super::PanelOptions;
use crate::log_buffer::LogLevel;
use crate::state::{TabContent, VsrAppState};
use crate::ui::icons;

#[derive(Clone, Default)]
pub(super) struct Problems {
    pub filter: String,
    pub collapsed: bool,
    exceptions: HashSet<String>,
    hidden: HashSet<DiagnosticSeverity>,
    active_only: bool,
}

impl Problems {
    pub fn toggle_all(&mut self) {
        self.collapsed = !self.collapsed;
        self.exceptions.clear();
    }

    pub fn menu(&mut self, ui: &mut Ui) {
        for level in [
            DiagnosticSeverity::Error,
            DiagnosticSeverity::Warning,
            DiagnosticSeverity::Information,
            DiagnosticSeverity::Hint,
        ] {
            let mut shown = !self.hidden.contains(&level);
            if ui.checkbox(&mut shown, level.as_str()).changed() {
                if shown {
                    self.hidden.remove(&level);
                } else {
                    self.hidden.insert(level);
                }
            }
        }
        ui.checkbox(&mut self.active_only, "Active File Only");
        if ui.button(if self.collapsed { "Expand All" } else { "Collapse All" }).clicked() {
            self.toggle_all();
        }
    }
}

struct File<'a> {
    path: Option<&'a Path>,
    title: String,
    tab: Option<u64>,
    diagnostics: &'a [Diagnostic],
}

fn files(state: &VsrAppState) -> BTreeMap<String, File<'_>> {
    let mut files = BTreeMap::new();
    for (path, diagnostics) in &state.workspace_diagnostics {
        if diagnostics.is_empty() {
            continue;
        }
        let title = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
        files.insert(
            path.display().to_string(),
            File { path: Some(path), title, tab: None, diagnostics },
        );
    }
    for tab in &state.tabs {
        let TabContent::Editor(doc) = &tab.content else { continue };
        let key = doc
            .path
            .as_ref()
            .map_or_else(|| format!("untitled:{}", tab.id), |path| path.display().to_string());
        if doc.diagnostics.is_empty() {
            files.remove(&key);
        } else {
            files.insert(
                key,
                File {
                    path: doc.path.as_deref(),
                    title: doc.display_name(),
                    tab: Some(tab.id),
                    diagnostics: &doc.diagnostics,
                },
            );
        }
    }
    files
}

pub(super) fn problem_count(state: &VsrAppState) -> usize {
    let (errors, warnings) = state.total_diagnostics();
    errors + warnings
}

fn directory_label(state: &VsrAppState, dir: &Path) -> String {
    if state.folders.len() > 1 {
        if let Some((root, label)) = state.folders.iter().find(|(root, _)| dir.starts_with(root)) {
            if state.folders.iter().filter(|(_, other)| other == label).count() == 1 {
                let sub = dir.strip_prefix(root).unwrap_or(dir);
                return if sub.as_os_str().is_empty() {
                    label.clone()
                } else {
                    format!("{label} · {}", sub.display())
                };
            }
        }
        return dir.display().to_string();
    }
    state
        .workspace_root
        .as_deref()
        .and_then(|root| dir.strip_prefix(root).ok())
        .unwrap_or(dir)
        .display()
        .to_string()
}

fn matches_filter(text: &str, filter: &str) -> bool {
    filter.is_empty() || text.to_lowercase().contains(filter)
}

fn matches_problem(d: &Diagnostic, filter: &str) -> bool {
    matches_filter(&d.message, filter)
        || d.code.as_deref().is_some_and(|s| matches_filter(s, filter))
        || d.source.as_deref().is_some_and(|s| matches_filter(s, filter))
}

enum ProblemRow<'a> {
    File { key: &'a str, file: &'a File<'a>, collapsed: bool, count: usize },
    Item(&'a File<'a>, &'a Diagnostic),
}

pub(super) fn problems(state: &mut VsrAppState, ui: &mut Ui, options: &mut Problems) {
    let files = files(state);
    let p = &state.palette;
    let filter = options.filter.trim().to_lowercase();
    let mut rows = Vec::new();
    for (key, file) in &files {
        if options.active_only && (file.tab.is_none() || file.tab != state.active_tab) {
            continue;
        }
        let file_match = matches_filter(key, &filter);
        let visible = file.diagnostics.iter().filter(|d| {
            !options.hidden.contains(&d.severity) && (file_match || matches_problem(d, &filter))
        });
        let count = visible.clone().count();
        if count == 0 {
            continue;
        }
        let collapsed = options.collapsed ^ options.exceptions.contains(key);
        rows.push(ProblemRow::File { key, file, collapsed, count });
        if !collapsed {
            rows.extend(visible.map(|d| ProblemRow::Item(file, d)));
        }
    }

    let mut jump = None;
    ScrollArea::vertical().id_salt("problems").auto_shrink([false, false]).show_rows(
        ui,
        22.0,
        rows.len(),
        |ui, range| {
            for row in &rows[range] {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
                if response.hovered() {
                    ui.painter().rect_filled(rect, 0, p.list_hover_bg);
                }
                let painter = ui.painter_at(rect);
                match *row {
                    ProblemRow::File { key, file, collapsed, count } => {
                        let center = rect.left_center() + vec2(20.0, 0.0);
                        let glyph = if collapsed { '\u{eab6}' } else { '\u{eab4}' };
                        icons::codicon(&painter, center, glyph, 16.0, p.foreground);
                        if let Some(path) = file.path {
                            p.file_icons.paint(
                                &painter,
                                center + vec2(19.0, 0.0),
                                path,
                                16.0,
                                p.foreground,
                            );
                        }
                        let name = painter.text(
                            center + vec2(if p.file_icons.visible() { 31.0 } else { 12.0 }, 0.0),
                            Align2::LEFT_CENTER,
                            &file.title,
                            FontId::proportional(13.0),
                            p.foreground,
                        );
                        let mut x = name.right() + 8.0;
                        if let Some(dir) = file.path.and_then(Path::parent) {
                            let relative = directory_label(state, dir);
                            if !relative.is_empty() {
                                x = painter
                                    .text(
                                        egui::pos2(x, center.y),
                                        Align2::LEFT_CENTER,
                                        relative,
                                        FontId::proportional(12.0),
                                        p.muted_fg,
                                    )
                                    .right()
                                    + 8.0;
                            }
                        }
                        let badge = painter.layout_no_wrap(
                            count.to_string(),
                            FontId::proportional(11.0),
                            p.badge_fg,
                        );
                        let badge_rect = Rect::from_min_size(
                            egui::pos2(x, center.y - 8.0),
                            vec2(badge.size().x + 12.0, 16.0),
                        );
                        painter.rect_filled(badge_rect, 8, p.badge_bg);
                        painter.galley(badge_rect.center() - badge.size() / 2.0, badge, p.badge_fg);
                        if response.on_hover_text(key).clicked() && !options.exceptions.remove(key)
                        {
                            options.exceptions.insert(key.to_owned());
                        }
                    }
                    ProblemRow::Item(file, d) => {
                        let glyph = match d.severity {
                            DiagnosticSeverity::Error => '\u{ea87}',
                            DiagnosticSeverity::Warning => '\u{ea6c}',
                            DiagnosticSeverity::Information => '\u{ea74}',
                            DiagnosticSeverity::Hint => '\u{ea7c}',
                        };
                        let center = rect.left_center() + vec2(39.0, 0.0);
                        icons::codicon(
                            &painter,
                            center,
                            glyph,
                            16.0,
                            p.diagnostic_color(d.severity),
                        );
                        let message = d.message.lines().next().unwrap_or_default();
                        let text = painter.text(
                            center + vec2(12.0, 0.0),
                            Align2::LEFT_CENTER,
                            message,
                            FontId::proportional(13.0),
                            p.foreground,
                        );
                        let pos = d.range.start;
                        let location = format!(
                            "{}{} [Ln {}, Col {}]",
                            d.source.as_deref().unwrap_or_default(),
                            d.code.as_ref().map_or_else(String::new, |code| format!("({code})")),
                            pos.line.saturating_add(1),
                            pos.character.saturating_add(1)
                        );
                        painter.text(
                            text.right_center() + vec2(8.0, 0.0),
                            Align2::LEFT_CENTER,
                            &location,
                            FontId::proportional(12.0),
                            p.muted_fg,
                        );
                        if response
                            .on_hover_ui(|ui| {
                                ui.label(&d.message);
                                ui.weak(&location);
                            })
                            .clicked()
                        {
                            jump = Some((
                                file.path.map(Path::to_owned),
                                file.tab,
                                pos,
                                crate::tasks::problems::owns(d),
                            ));
                        }
                    }
                }
            }
        },
    );
    if rows.is_empty() {
        let message = if files.is_empty() {
            "No problems have been detected in the workspace."
        } else {
            "No problems match the current filters."
        };
        ui.painter().text(
            ui.max_rect().left_top() + vec2(16.0, 14.0),
            Align2::LEFT_CENTER,
            message,
            FontId::proportional(13.0),
            p.foreground,
        );
    }
    if let Some((path, tab, pos, task_problem)) = jump {
        if let Some(path) = path {
            if task_problem && !crate::tasks::problems::can_jump(state, &path) {
                return;
            }
            state.open_file_at(&path, pos.line.saturating_add(1), pos.character.saturating_add(1));
        } else if let Some(tab) = tab {
            state.select_tab(tab);
            if let Some(doc) = state.active_doc_mut() {
                let offset = doc.buffer.pos_to_char(pos);
                doc.cursors = vec![vsr_editor::Cursor::collapsed(offset)];
                doc.scroll.first_visible_line = pos.line.saturating_sub(5);
            }
        }
        state.editor_focused = true;
    }
}

fn output_picker(state: &mut VsrAppState, ui: &mut Ui) {
    if state.host.output.entries().is_empty() {
        return;
    }
    let source = state.host.output_source();
    let channels = &mut state.host.output;
    ui.add_space(4.);
    ui.horizontal(|ui| {
        ui.add_space(12.);
        let current = channels.selected();
        let mut selected = current.map(|c| c.id);
        let label = current.map_or("VSRustium", |c| c.label.as_str());
        let width = (ui.available_width() - 12.).clamp(64., 270.);
        let picker = egui::ComboBox::from_id_salt(("output_channel", &source))
            .width(width)
            .truncate()
            .selected_text(label)
            .show_ui(ui, |ui| {
                ui.set_max_width(width);
                ui.selectable_value(&mut selected, None, "VSRustium");
                for channel in channels.entries() {
                    ui.selectable_value(&mut selected, Some(channel.id), &channel.label)
                        .on_hover_text(format!("{}\n{source}", channel.label));
                }
            })
            .response
            .on_hover_text(if current.is_some() {
                format!("{label}\n{source}")
            } else {
                "VSRustium log".to_owned()
            });
        if selected != current.map(|c| c.id) {
            channels.select(selected);
        }
        if std::mem::take(&mut channels.focus) {
            picker.request_focus();
            state.editor_focused = false;
        }
        if let Some(channel) = channels.selected() {
            ui.add_space(8.);
            let note = if channel.clipped {
                format!("Earlier output trimmed · {source}")
            } else {
                source
            };
            ui.add(egui::Label::new(RichText::new(&note).weak()).truncate()).on_hover_text(note);
        }
    });
    ui.add_space(4.);
}

pub(super) fn output(state: &mut VsrAppState, ui: &mut Ui, options: &PanelOptions) {
    output_picker(state, ui);
    let p = &state.palette;
    let filter = options.output_filter.trim().to_lowercase();
    if let Some(channel) = state.host.output.selected() {
        let lines: Vec<_> = channel.lines.iter().filter(|s| matches_filter(s, &filter)).collect();
        ScrollArea::both()
            .id_salt(("extension_output", channel.id))
            .auto_shrink([false, false])
            .stick_to_bottom(!options.output_locked)
            .show_rows(ui, 19.0, lines.len(), |ui, rows| {
                for line in &lines[rows] {
                    output_line(ui, (*line).clone(), p.foreground);
                }
            });
        return;
    }
    let entries = state.log_buffer.snapshot();
    let lines: Vec<_> = entries
        .iter()
        .filter(|entry| filter.is_empty() || matches_filter(&entry.format_line(), &filter))
        .collect();
    ScrollArea::both()
        .id_salt("output")
        .auto_shrink([false, false])
        .stick_to_bottom(!options.output_locked)
        .show_rows(ui, 19.0, lines.len(), |ui, rows| {
            for entry in &lines[rows] {
                let color = match entry.level {
                    LogLevel::Error => p.error_fg,
                    LogLevel::Warn => p.warning_fg,
                    LogLevel::Info => p.foreground,
                    LogLevel::Debug | LogLevel::Trace => p.muted_fg,
                };
                output_line(ui, entry.format_line(), color);
            }
        });
}

fn output_line(ui: &mut Ui, line: String, color: egui::Color32) {
    let text = ui.painter().layout_no_wrap(line, FontId::monospace(13.0), color);
    let (rect, _) = ui.allocate_exact_size(vec2(text.size().x + 24.0, 19.0), Sense::hover());
    ui.painter().galley(rect.left_center() + vec2(12.0, -text.size().y / 2.0), text, color);
}

pub(super) fn repl_id() -> egui::Id {
    egui::Id::new("vsr_debug_console_repl")
}

pub(super) fn debug_console(state: &mut VsrAppState, ui: &mut Ui, options: &PanelOptions) {
    let p = &state.palette;
    let rect = ui.max_rect();
    let input = Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 28.0), rect.max);
    let history = rect.with_max_y(input.top());
    let mut output = ui.new_child(UiBuilder::new().id_salt("console_history").max_rect(history));
    output.set_clip_rect(history.intersect(ui.clip_rect()));
    let filter = options.console_filter.trim().to_lowercase();
    let lines = &state.debug.console_lines;
    let filtered = (!filter.is_empty())
        .then(|| lines.iter().filter(|line| matches_filter(line, &filter)).collect::<Vec<_>>());
    let count = filtered.as_ref().map_or(lines.len(), Vec::len);
    ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show_rows(
        &mut output,
        19.0,
        count,
        |ui, rows| {
            for index in rows {
                let line = filtered.as_ref().map_or(&lines[index], |filtered| filtered[index]);
                let color = if line.starts_with("[error]") {
                    p.error_fg
                } else if line.starts_with("> ") {
                    p.info_fg
                } else if line.starts_with("[event]") || line.starts_with("[info]") {
                    p.muted_fg
                } else {
                    p.foreground
                };
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 19.0), Sense::hover());
                ui.painter_at(rect).text(
                    rect.left_center() + vec2(12.0, 0.0),
                    Align2::LEFT_CENTER,
                    line,
                    FontId::monospace(13.0),
                    color,
                );
                response.on_hover_text(line);
            }
        },
    );

    ui.painter().hline(input.x_range(), input.top() + 0.5, Stroke::new(1.0_f32, p.panel_border));
    icons::codicon(
        ui.painter(),
        input.left_center() + vec2(18.0, 0.0),
        '\u{eab6}',
        16.0,
        p.info_fg,
    );
    let field = input.with_min_x(input.left() + 30.0);
    let response = ui.put(
        field,
        egui::TextEdit::singleline(&mut state.debug.console_input)
            .id(repl_id())
            .frame(false)
            .desired_width(field.width())
            .font(FontId::monospace(13.0))
            .hint_text(RichText::new("Enter expression to evaluate").color(p.muted_fg)),
    );
    state.debug_console_repl_id = Some(response.id);
    if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        state.evaluate_debug_expression();
        response.request_focus();
    }
    if response.lost_focus() && !response.has_focus() && !ui.memory(|m| m.focused().is_some()) {
        state.editor_focused = state.active_doc().is_some();
    }
    if response.has_focus() {
        state.debug_console_focused = true;
        state.editor_focused = false;
        state.terminal_focused = false;
    }
}
