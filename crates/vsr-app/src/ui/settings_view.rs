//! Interactive settings editor. Edits are saved to the selected scope only.
mod catalog;
mod document;

use egui::{vec2, Align, Align2, FontId, Layout, Rect, RichText, ScrollArea, Sense, Stroke, Ui};
use serde_json::Value;
use std::path::Path;
use vsr_config::builtin_themes;

use crate::{state::VsrAppState, theme::ThemePalette, ui::icons::codicon};
use catalog::{Kind, Setting, GROUPS, SETTINGS};
use document::Document;

#[derive(Clone, Default)]
struct Page {
    doc: Document,
    other_draft: Option<Document>,
    tab: Option<u64>,
    query: String,
    group: usize,
    top: bool,
}

/// The global keybinding handler consumes Ctrl+S before the editor is drawn.
pub fn request_save(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("save_settings"), true));
}

pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let user = state.paths.settings_path();
    let workspace = state.workspace_root.as_ref().map(|root| root.join(".vscode/settings.json"));
    let id = egui::Id::new(("settings", &user, &workspace));
    let mut page = ui.data_mut(|d| d.remove_temp::<Page>(id)).unwrap_or_default();
    let tab = state
        .tabs
        .iter()
        .find(|t| matches!(t.content, crate::state::TabContent::Settings))
        .map(|t| t.id);
    if page.doc.path.as_os_str().is_empty()
        || (page.tab != tab && !page.doc.dirty() && page.other_draft.is_none())
    {
        page.doc = Document::open(user.clone(), &user);
    }
    page.tab = tab;
    if std::mem::take(&mut state.settings_json_requested) {
        page.switch_scope(&user, &user);
        page.doc.raw = true;
    }
    let save =
        ui.data_mut(|d| d.remove_temp::<bool>(egui::Id::new("save_settings"))).unwrap_or_default();
    if save && !page.doc.raw {
        ui.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
    }
    let p = &state.palette;
    let area = ui.available_rect_before_wrap();
    ui.painter().rect_filled(area, 0, p.editor_bg);
    let width = area.width().min(1200.0);
    let pad = if width < 550.0 { 10.0 } else { 24.0 };
    let rect =
        Rect::from_center_size(area.center(), vec2(width, area.height())).shrink2(vec2(pad, 12.0));
    let mut pane = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(id));
    pane.shrink_clip_rect(rect);
    pane.spacing_mut().item_spacing = vec2(5.0, 0.0);
    pane.spacing_mut().button_padding = vec2(6.0, 4.0);
    pane.visuals_mut().widgets.inactive.weak_bg_fill = p.input_bg;
    pane.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.input_border);
    let ui = &mut pane;

    if !page.doc.raw {
        page.search(ui, p, page.doc.path == user);
    }
    page.toolbar(ui, p, &user, workspace.as_deref());
    if let Some(err) = page.doc.error.clone() {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(p.error_fg, err);
            if ui.button("Reload").on_hover_text("Discard local changes and reload").clicked() {
                page.doc = Document::open(page.doc.path.clone(), &user);
            }
        });
    }
    let next = if page.doc.raw {
        page.raw_editor(ui, p, state.vscode_settings_detected.as_deref(), save)
    } else {
        page.list(ui, p, &state.extensions, page.doc.path == user)
            .map(|(key, value)| page.doc.edit(key, value))
    };
    if let Some(result) = next {
        let old_mode = page.doc.overrides.get("update.mode").cloned();
        match result.and_then(|text| page.doc.save(&user, workspace.as_deref(), text)) {
            Ok(settings) => {
                if page.doc.path == user
                    && page.doc.overrides.get("update.mode") != old_mode.as_ref()
                {
                    crate::updates::settings_changed(ui.ctx());
                }
                let settings = state.workspace_settings().unwrap_or(settings);
                let theme = settings.workbench_color_theme.clone();
                state.settings = settings;
                state.set_theme(&theme);
                crate::theme::apply_egui_visuals(ui.ctx(), &state.palette);
                state.apply_settings_to_open_docs();
                page.doc.raw = false;
            }
            Err(err) => page.doc.error = Some(err.to_string()),
        }
        ui.ctx().request_repaint();
    }
    ui.data_mut(|d| d.insert_temp(id, page));
}

fn icon(ui: &mut Ui, p: &ThemePalette, ch: char, tip: &str, active: bool) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    if r.hovered() || r.has_focus() || active {
        ui.painter().rect_filled(
            rect,
            3,
            if active { p.list_active_selection_bg } else { p.list_hover_bg },
        );
    }
    codicon(ui.painter(), rect.center(), ch, 16.0, p.foreground);
    r.on_hover_text(tip).clicked()
}

fn group_title(group: usize, searching: bool) -> &'static str {
    if searching && group == 0 {
        "Search Results"
    } else {
        GROUPS[group]
    }
}

impl Page {
    fn switch_scope(&mut self, path: &Path, user: &Path) {
        if self.doc.path == path {
            return;
        }
        let other =
            self.other_draft.take().unwrap_or_else(|| Document::open(path.to_owned(), user));
        let old = std::mem::replace(&mut self.doc, other);
        if old.dirty() {
            self.other_draft = Some(old);
        }
        self.top = true;
    }

    fn search(&mut self, ui: &mut Ui, p: &ThemePalette, user_scope: bool) {
        let search_id = ui.id().with("search");
        let focused = ui.memory(|m| m.has_focus(search_id));
        let stroke = if focused { p.focus_border } else { p.input_border };
        let old = self.query.clone();
        egui::Frame::new()
            .fill(p.input_bg)
            .stroke(Stroke::new(1.0_f32, stroke))
            .corner_radius(3)
            .inner_margin(egui::Margin::symmetric(6, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let modified = self.query.split_whitespace().any(|w| w == "@modified");
                    let mut space = 27.0;
                    if !self.query.is_empty() {
                        space += 27.0;
                    }
                    let count = !self.query.is_empty() && ui.available_width() > 385.0;
                    if count {
                        space += 100.0;
                    }
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.query)
                            .id(search_id)
                            .hint_text("Search settings")
                            .margin(egui::Margin::symmetric(0, 3))
                            .font(FontId::proportional(14.0))
                            .frame(false)
                            .desired_width((ui.available_width() - space).max(10.0)),
                    );
                    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.query.clear();
                    }
                    if count {
                        let query = self.query.trim().to_lowercase();
                        let n = SETTINGS
                            .iter()
                            .filter(|s| user_scope || s.key != "update.mode")
                            .filter(|s| s.matches(&query, self.group, &self.doc.overrides))
                            .count();
                        ui.add_sized(
                            [95., 22.],
                            egui::Label::new(
                                RichText::new(format!("{n} results")).size(12.).color(p.muted_fg),
                            ),
                        );
                    }
                    if !self.query.is_empty()
                        && icon(ui, p, '\u{eabf}', "Clear Settings Search", false)
                    {
                        self.query.clear();
                        edit.request_focus();
                    }
                    if icon(ui, p, '\u{eaf1}', "Show Modified Settings", modified) {
                        self.query = if modified {
                            self.query
                                .split_whitespace()
                                .filter(|w| *w != "@modified")
                                .collect::<Vec<_>>()
                                .join(" ")
                        } else {
                            format!("@modified {}", self.query)
                        };
                        edit.request_focus();
                    }
                });
            });
        if old != self.query {
            self.group = 0;
            self.top = true;
        }
        ui.add_space(5.0);
    }

    fn toolbar(&mut self, ui: &mut Ui, p: &ThemePalette, user: &Path, workspace: Option<&Path>) {
        let line = ui.available_rect_before_wrap();
        ui.painter().hline(line.x_range(), line.top() + 34.0, Stroke::new(1.0_f32, p.border));
        ui.horizontal(|ui| {
            ui.set_height(34.0);
            if self.doc.raw && icon(ui, p, '\u{eab5}', "Back to Settings", false) {
                if self.doc.values.is_null() || self.doc.dirty() {
                    self.doc.error = Some("Save changes or reload to discard the draft.".into());
                } else {
                    self.doc.raw = false;
                }
            }
            for (name, path) in [("User", Some(user)), ("Workspace", workspace)] {
                let Some(path) = path else {
                    continue;
                };
                let selected = self.doc.path == path;
                let dirty = if selected { self.doc.dirty() } else { self.other_draft.is_some() };
                let name = if dirty { format!("{name} •") } else { name.to_owned() };
                let label = RichText::new(name).size(14.0).color(if selected {
                    p.foreground
                } else {
                    p.muted_fg
                });
                let r = ui
                    .add(egui::Label::new(label).sense(Sense::click()))
                    .on_hover_text(path.display().to_string());
                if selected || r.hovered() {
                    ui.painter().hline(
                        r.rect.x_range(),
                        line.top() + 34.0,
                        Stroke::new(1.0_f32, p.foreground),
                    );
                }
                if r.clicked() {
                    self.switch_scope(path, user);
                }
                ui.add_space(11.0);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.doc.raw && icon(ui, p, '\u{eae9}', "Open Settings (JSON)", false) {
                    self.doc.raw = true;
                }
            });
        });
        ui.add_space(10.0);
    }

    fn raw_editor(
        &mut self,
        ui: &mut Ui,
        p: &ThemePalette,
        import: Option<&Path>,
        mut save: bool,
    ) -> Option<anyhow::Result<String>> {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            save |= ui.button("Apply & Save JSON").clicked();
            if ui
                .button("Reset to Defaults")
                .on_hover_text("Clear this scope. Apply to save.")
                .clicked()
            {
                self.doc.draft = "{}\n".into();
            }
            if let Some(path) = import {
                if ui
                    .button("Import VS Code Settings")
                    .on_hover_text(path.display().to_string())
                    .clicked()
                {
                    match std::fs::read_to_string(path) {
                        Ok(text) => self.doc.draft = text,
                        Err(err) => self.doc.error = Some(err.to_string()),
                    }
                }
            }
        });
        ui.add_space(8.);
        ui.add(
            egui::Label::new(RichText::new(self.doc.path.display().to_string()).color(p.muted_fg))
                .truncate(),
        );
        ui.add_space(6.);
        ScrollArea::vertical().id_salt("json").auto_shrink([false, false]).show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut self.doc.draft)
                    .id(ui.id().with(&self.doc.path))
                    .code_editor()
                    .desired_rows(24)
                    .desired_width(f32::INFINITY)
                    .frame(false),
            );
        });
        save.then(|| Ok(self.doc.draft.clone()))
    }

    fn list(
        &mut self,
        ui: &mut Ui,
        p: &ThemePalette,
        extensions: &vsr_lsp::ExtensionRegistry,
        user_scope: bool,
    ) -> Option<(&'static str, Option<Value>)> {
        let mut body = ui.available_rect_before_wrap();
        let query = self.query.trim().to_lowercase();
        let searching = !query.is_empty();
        if body.width() > 555.0 {
            let mut side = body;
            side.set_width((body.width() * 0.22).clamp(162., 240.));
            body.min.x = side.right() + 12.;
            let mut nav = ui.new_child(egui::UiBuilder::new().max_rect(side));
            nav.shrink_clip_rect(side);
            ScrollArea::vertical().id_salt("groups").show(&mut nav, |ui| {
                ui.add_space(4.);
                for group in 0..GROUPS.len() {
                    let (r, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 24.), Sense::click());
                    let selected = self.group == group;
                    if selected || resp.hovered() {
                        ui.painter().rect_filled(
                            r,
                            0,
                            if selected { p.list_active_selection_bg } else { p.list_hover_bg },
                        );
                    }
                    let color = if selected { p.list_active_selection_fg } else { p.foreground };
                    ui.painter().text(
                        r.left_center() + vec2(16., 0.),
                        Align2::LEFT_CENTER,
                        group_title(group, searching),
                        FontId::proportional(13.),
                        color,
                    );
                    if resp.clicked() {
                        self.group = group;
                        self.top = true;
                    }
                }
            });
        } else {
            let previous = self.group;
            egui::ComboBox::from_id_salt("group")
                .selected_text(group_title(self.group, searching))
                .show_ui(ui, |ui| {
                    for group in 0..GROUPS.len() {
                        ui.selectable_value(&mut self.group, group, group_title(group, searching));
                    }
                });
            self.top |= previous != self.group;
            body.min.y = ui.cursor().top() + 8.;
        }
        let mut pane = ui.new_child(egui::UiBuilder::new().max_rect(body));
        pane.shrink_clip_rect(body);
        let mut scroll = ScrollArea::vertical().id_salt("list").auto_shrink([false, false]);
        if std::mem::take(&mut self.top) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        let mut change = None;
        scroll.show(&mut pane, |ui| {
            ui.add_space(4.);
            ui.horizontal(|ui| {
                ui.add_space(14.);
                ui.label(
                    RichText::new(group_title(self.group, searching))
                        .size(20.)
                        .strong()
                        .color(p.foreground),
                );
            });
            ui.add_space(7.);
            let mut empty = true;
            for setting in SETTINGS {
                if setting.key == "update.mode" && !user_scope {
                    continue;
                }
                if !setting.matches(&query, self.group, &self.doc.overrides) {
                    continue;
                }
                empty = false;
                let modified = self.doc.overrides.get(setting.key).is_some();
                let value = &self.doc.values[setting.key];
                let result = ui
                    .push_id((&self.doc.path, setting.key), |ui| {
                        row(ui, p, setting, value, modified, extensions)
                    })
                    .inner;
                if let Some(updated) = result {
                    change = Some((setting.key, updated));
                }
            }
            if empty {
                ui.label("No settings found.");
                if ui.link("Clear search").clicked() {
                    self.query.clear();
                    self.group = 0;
                    self.top = true;
                }
            }
        });
        change
    }
}

fn row(
    ui: &mut Ui,
    p: &ThemePalette,
    s: &Setting,
    value: &Value,
    modified: bool,
    extensions: &vsr_lsp::ExtensionRegistry,
) -> Option<Option<Value>> {
    let bg = ui.painter().add(egui::Shape::Noop);
    let mut result = None;
    let r = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.;
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(s.name).font(crate::fonts::ui_bold(ui, 13.)).color(p.foreground),
                )
                .on_hover_text(s.key);
                if modified && icon(ui, p, '\u{eae2}', "Reset Setting", false) {
                    result = Some(None);
                }
            });
            if matches!(s.kind, Kind::Check) {
                let mut checked = value.as_bool().unwrap_or(matches!(
                    s.key,
                    "editor.parameterHints.enabled"
                        | "workbench.localHistory.enabled"
                        | "breadcrumbs.enabled"
                ));
                if ui
                    .checkbox(
                        &mut checked,
                        RichText::new(s.description).size(13.).color(p.foreground),
                    )
                    .changed()
                {
                    result = Some(Some(checked.into()));
                }
            } else {
                ui.label(RichText::new(s.description).size(13.).color(p.foreground));
                if let Some(new) = control(ui, p, s, value, extensions) {
                    result = Some(Some(new));
                }
            }
        })
        .response
        .rect;
    if ui.rect_contains_pointer(r) {
        ui.painter().set(bg, egui::Shape::rect_filled(r, 0, p.list_hover_bg));
    }
    if modified {
        ui.painter().vline(
            r.left() + 2.,
            r.shrink(8.).y_range(),
            Stroke::new(2.0_f32, p.focus_border),
        );
    }
    result
}

fn control(
    ui: &mut Ui,
    p: &ThemePalette,
    s: &Setting,
    value: &Value,
    extensions: &vsr_lsp::ExtensionRegistry,
) -> Option<Value> {
    let mut change = None;
    match s.kind {
        Kind::Text | Kind::Number => {
            let number = matches!(s.kind, Kind::Number);
            let current = if number {
                let fallback = if s.key == "files.autoSaveDelay" { 1000. } else { 0. };
                value.as_f64().unwrap_or(fallback).to_string()
            } else {
                value.as_str().unwrap_or_default().to_owned()
            };
            let id = ui.id().with("value");
            let mut text =
                ui.data_mut(|d| d.remove_temp::<String>(id)).unwrap_or_else(|| current.clone());
            let response = ui.add(
                egui::TextEdit::singleline(&mut text)
                    .id(id)
                    .desired_width(ui.available_width().min(if number { 190. } else { 392. }))
                    .margin(egui::Margin::symmetric(6, 4))
                    .font(FontId::proportional(13.)),
            );
            if response.has_focus() {
                ui.data_mut(|d| d.insert_temp(id, text));
            } else if response.lost_focus()
                && text != current
                && !ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                change = Some(if number {
                    text.parse::<serde_json::Number>().map_or(Value::String(text), Value::Number)
                } else {
                    text.into()
                });
            }
        }
        Kind::Theme | Kind::Choice(_) => {
            let selected = value.as_str().unwrap_or(if s.key == "window.restoreWindows" {
                "none"
            } else if s.key == "update.mode" {
                "default"
            } else if s.key == "files.hotExit" {
                "onExit"
            } else {
                "welcomePage"
            });
            let color = p.input_fg;
            egui::ComboBox::from_id_salt(s.key)
                .selected_text(RichText::new(selected).size(13.).color(color))
                .width(ui.available_width().min(320.))
                .truncate()
                .icon(move |ui, rect, _, _, _| {
                    codicon(ui.painter(), rect.center(), '\u{eab4}', 16., color)
                })
                .show_ui(ui, |ui| {
                    let mut option = |name: &str| {
                        if ui.selectable_label(selected == name, name).clicked() {
                            change = Some(name.into());
                        }
                    };
                    if let Kind::Choice(choices) = s.kind {
                        for choice in choices {
                            option(choice);
                        }
                    } else {
                        for theme in builtin_themes() {
                            option(&theme.name);
                        }
                        for (_, theme) in extensions.all_themes() {
                            option(&theme.label);
                        }
                    }
                });
        }
        Kind::Check => {}
    }
    change
}

pub(crate) fn edit_folders(source: &str, folders: Value) -> anyhow::Result<String> {
    let doc = Document {
        source: source.into(),
        overrides: vsr_config::parse_jsonc_value(source)?,
        ..Default::default()
    };
    doc.edit("folders", Some(folders))
}

/// Only modify an existing workspace override when it takes precedence over user settings.
pub(crate) fn save_theme(
    state: &VsrAppState,
    ctx: &egui::Context,
    name: &str,
) -> anyhow::Result<()> {
    let user = state.paths.settings_path();
    let workspace = state.workspace_root.as_ref().map(|root| root.join(".vscode/settings.json"));
    let key = "workbench.colorTheme";
    let mut doc = Document::open(user.clone(), &user);
    if let Some(path) = workspace.as_ref().filter(|p| p.is_file()) {
        let local = Document::open(path.clone(), &user);
        if local.overrides.get(key).is_some() {
            doc = local;
        }
    }
    anyhow::ensure!(doc.error.is_none(), "Resolve errors in {} first", doc.path.display());
    let id = egui::Id::new(("settings", &user, &workspace));
    let page = ctx.data(|d| d.get_temp::<Page>(id));
    if let Some(page) = &page {
        anyhow::ensure!(
            !page.doc.dirty() && page.other_draft.is_none(),
            "Save your settings draft first"
        );
    }
    let text = doc.edit(key, Some(Value::String(name.into())))?;
    doc.save(&user, workspace.as_deref(), text)?;
    if let Some(mut page) = page {
        let raw = page.doc.raw;
        page.doc = Document::open(page.doc.path, &user);
        page.doc.raw = raw;
        ctx.data_mut(|d| d.insert_temp(id, page));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_unsaved_json_survives_scope_switches() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let user = dir.path().join("settings.json");
        let project = dir.path().join(".vscode/settings.json");
        let mut page = Page::default();
        page.switch_scope(&user, &user);
        page.doc.raw = true;
        page.doc.draft = "{ // unfinished".into();
        page.switch_scope(&project, &user);
        page.doc.raw = true;
        page.doc.draft = "{ // other".into();
        page.switch_scope(&user, &user);
        assert!(page.doc.raw);
        assert_eq!(page.doc.draft, "{ // unfinished");
        page.switch_scope(&project, &user);
        assert_eq!(page.doc.draft, "{ // other");
        assert!(!project.exists() && !user.exists());
        Ok(())
    }
}
