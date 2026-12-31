//! Interactive settings editor. Edits are saved to the selected scope only.
mod catalog;
mod document;
pub(crate) mod drafts;
pub(crate) mod sync;

use crate::folder_settings::{
    Scope, INLAY_HINTS, MINIMAP_SLIDER, SCROLL_HORIZONTAL, SCROLL_VERTICAL, SEMANTIC,
};
use egui::{vec2, Align, Align2, FontId, Layout, Rect, RichText, ScrollArea, Sense, Stroke, Ui};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use vsr_config::builtin_themes;

use crate::{
    state::VsrAppState,
    theme::{FileIconTheme, ThemePalette},
    ui::icons::codicon,
};
use catalog::{Kind, Setting, GROUPS, SETTINGS};
use document::Document;

#[derive(Clone, Default)]
struct Page {
    doc: Document,
    drafts: HashMap<PathBuf, Document>,
    tab: Option<u64>,
    query: String,
    group: usize,
    top: bool,
    sync: Option<sync::Panel>,
}

/// A saved workspace owns its "settings" member. In an unsaved multi-folder
/// window the user may edit individual folders but there is no shared file yet.
struct Scopes<'a> {
    user: PathBuf,
    workspace: Option<PathBuf>,
    saved: bool,
    folders: &'a [(PathBuf, String)],
}

impl<'a> Scopes<'a> {
    fn for_state(state: &'a VsrAppState) -> Self {
        let saved = state.workspace_file.is_some();
        let scoped = saved || state.folders.len() > 1;
        Self {
            user: state.paths.settings_path(),
            workspace: if scoped {
                state.workspace_file.clone()
            } else {
                state.workspace_root.as_ref().map(|root| root.join(".vscode/settings.json"))
            },
            saved,
            folders: if scoped { &state.folders } else { &[] },
        }
    }

    fn id(&self) -> egui::Id {
        // Keep drafts across changes to the folder list, Save Workspace As and tab switches.
        egui::Id::new(("settings", &self.user))
    }

    fn kind(&self, path: &Path) -> Scope {
        if path == self.user {
            Scope::User
        } else if self.workspace.as_deref() == Some(path) {
            if self.saved {
                Scope::SavedWorkspace
            } else {
                Scope::Workspace
            }
        } else {
            Scope::Folder
        }
    }

    fn open(&self, path: &Path) -> Document {
        Document::open(path.to_owned(), &self.user, self.kind(path), self.workspace.as_deref())
    }

    fn allows(&self, path: &Path) -> bool {
        self.kind(path) != Scope::Folder || self.folder_label(path).is_some()
    }

    fn folder_label(&self, path: &Path) -> Option<&str> {
        if !path.ends_with(".vscode/settings.json") {
            return None;
        }
        let root = path.parent()?.parent()?;
        self.folders.iter().find(|(p, _)| p == root).map(|(_, label)| label.as_str())
    }
}

/// The global keybinding handler consumes Ctrl+S before the editor is drawn.
pub fn request_save(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("save_settings"), true));
}

/// Check the visible or hidden User draft without cloning workspace JSON.
pub(crate) fn user_draft_pending(state: &VsrAppState, ctx: &egui::Context) -> bool {
    let scopes = Scopes::for_state(state);
    ctx.data_mut(|data| {
        let page = data.get_temp_mut_or_default::<Page>(scopes.id());
        (page.doc.path == scopes.user && page.doc.dirty())
            || page.drafts.get(&scopes.user).is_some_and(Document::dirty)
    })
}

pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let open_user_json = std::mem::take(&mut state.settings_json_requested);
    let scopes = Scopes::for_state(state);
    let id = scopes.id();
    let mut page = ui.data_mut(|d| d.remove_temp::<Page>(id)).unwrap_or_default();
    let tab = state
        .tabs
        .iter()
        .find(|t| matches!(t.content, crate::state::TabContent::Settings))
        .map(|t| t.id);
    if !scopes.allows(&page.doc.path) {
        page.switch_scope(&scopes.user, &scopes);
    } else if page.doc.scope != scopes.kind(&page.doc.path)
        || (page.doc.scope == Scope::Folder && page.doc.parent_workspace != scopes.workspace)
        || (page.tab != tab && !page.doc.dirty() && page.drafts.is_empty())
    {
        let path = if page.tab != tab && !page.doc.dirty() {
            scopes.user.clone()
        } else {
            page.doc.path.clone()
        };
        page.load_scope(&path, &scopes);
    }
    if page.tab != tab || open_user_json {
        page.sync = None;
    }
    page.tab = tab;
    if open_user_json {
        page.switch_scope(&scopes.user, &scopes);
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

    if let Some(mut panel) = page.sync.take() {
        match panel.show(ui, state, &mut page.doc) {
            sync::Outcome::Stay => page.sync = Some(panel),
            sync::Outcome::Close => {}
            sync::Outcome::Shortcuts { matcher, message } => {
                state.keybindings = matcher;
                state.toast(vsr_core::NotificationLevel::Info, message);
                ui.ctx().request_repaint();
            }
            sync::Outcome::Applied { imported, message } => {
                if imported {
                    state.reload_workspace_settings();
                    crate::theme::apply_egui_visuals(ui.ctx(), &state.palette);
                }
                state.toast(vsr_core::NotificationLevel::Info, message);
                ui.ctx().request_repaint();
            }
        }
        ui.data_mut(|d| d.insert_temp(id, page));
        return;
    }

    if !page.doc.raw {
        page.search(ui, p);
    }
    page.toolbar(ui, p, &scopes);
    if let Some(err) = page.doc.error.clone() {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(p.error_fg, err);
            if ui.button("Reload").on_hover_text("Discard local changes and reload").clicked() {
                page.doc = scopes.open(&page.doc.path);
            }
        });
    }
    let next = if page.doc.raw {
        let import =
            state.vscode_settings_detected.as_deref().filter(|_| page.doc.scope == Scope::User);
        page.raw_editor(ui, p, import, save)
    } else {
        page.list(ui, p, &state.extensions).map(|(key, value)| page.doc.edit(key, value))
    };
    if let Some(result) = next {
        let old_mode = page.doc.overrides.get("update.mode").cloned();
        match result.and_then(|text| page.doc.save(&scopes.user, text)) {
            Ok(()) => {
                if page.doc.scope == Scope::User
                    && page.doc.overrides.get("update.mode") != old_mode.as_ref()
                {
                    crate::updates::settings_changed(ui.ctx());
                }
                if page.doc.scope == Scope::Folder {
                    state.reload_changed_settings(std::slice::from_ref(&page.doc.path));
                } else {
                    state.reload_workspace_settings();
                    crate::theme::apply_egui_visuals(ui.ctx(), &state.palette);
                }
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
    fn switch_scope(&mut self, path: &Path, scopes: &Scopes<'_>) {
        if self.doc.path != path && scopes.allows(path) {
            self.load_scope(path, scopes);
        }
    }

    fn load_scope(&mut self, path: &Path, scopes: &Scopes<'_>) {
        self.sync = None;
        if self.doc.dirty() {
            self.drafts.insert(self.doc.path.clone(), std::mem::take(&mut self.doc));
        }
        self.doc = self.drafts.remove(path).unwrap_or_else(|| scopes.open(path));
        self.doc.scope = scopes.kind(path);
        self.doc.parent_workspace =
            scopes.workspace.clone().filter(|_| self.doc.scope == Scope::Folder);
        self.top = true;
    }

    fn label(&self, title: &str, path: &Path) -> String {
        if (self.doc.path == path && self.doc.dirty()) || self.drafts.contains_key(path) {
            format!("{title} •")
        } else {
            title.to_owned()
        }
    }

    fn search(&mut self, ui: &mut Ui, p: &ThemePalette) {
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
                            .filter(|s| self.doc.scope.supports(s.key))
                            .filter(|s| s.matches(&query, self.group, &self.doc.overrides))
                            .count();
                        let label =
                            if n == 1 { "1 result".to_owned() } else { format!("{n} results") };
                        ui.add_sized(
                            [95., 22.],
                            egui::Label::new(RichText::new(label).size(12.).color(p.muted_fg)),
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

    fn toolbar(&mut self, ui: &mut Ui, p: &ThemePalette, scopes: &Scopes<'_>) {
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
            let compact = ui.available_width() < 370.;
            let global =
                [("User", Some(scopes.user.as_path())), ("Workspace", scopes.workspace.as_deref())];
            if !compact {
                for (name, path) in global {
                    let Some(path) = path else { continue };
                    let selected = self.doc.path == path;
                    let label = RichText::new(self.label(name, path))
                        .size(14.0)
                        .color(if selected { p.foreground } else { p.muted_fg });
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
                        self.switch_scope(path, scopes);
                    }
                    ui.add_space(11.0);
                }
            }
            if compact || !scopes.folders.is_empty() {
                let name = match self.doc.scope {
                    Scope::Folder => scopes.folder_label(&self.doc.path).unwrap_or("Folder"),
                    Scope::User if compact => "User",
                    _ if compact => "Workspace",
                    _ => "Folder",
                };
                let title = if !compact && self.doc.scope != Scope::Folder {
                    name.to_owned()
                } else {
                    self.label(name, &self.doc.path)
                };
                let tools = if self.doc.scope == Scope::User && !self.doc.raw { 100. } else { 34. };
                egui::ComboBox::from_id_salt("scope")
                    .selected_text(title)
                    .width((ui.available_width() - tools).clamp(54., 260.))
                    .truncate()
                    .show_ui(ui, |ui| {
                        if compact {
                            for (name, path) in global {
                                let Some(path) = path else { continue };
                                if ui
                                    .selectable_label(self.doc.path == path, self.label(name, path))
                                    .clicked()
                                {
                                    self.switch_scope(path, scopes);
                                }
                            }
                        }
                        if !scopes.folders.is_empty() {
                            if compact {
                                ui.separator();
                            }
                            ui.weak("Folder settings");
                            for (root, label) in scopes.folders {
                                let path = root.join(".vscode/settings.json");
                                if ui
                                    .add(egui::SelectableLabel::new(
                                        self.doc.path == path,
                                        self.label(label, &path),
                                    ))
                                    .on_hover_text(path.display().to_string())
                                    .clicked()
                                {
                                    self.switch_scope(&path, scopes);
                                }
                            }
                            if scopes.workspace.is_none() {
                                ui.weak("Save the workspace to add shared settings.");
                            }
                        }
                    });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.doc.raw && icon(ui, p, '\u{eae9}', "Open Settings (JSON)", false) {
                    self.doc.raw = true;
                }
                if self.doc.scope == Scope::User
                    && !self.doc.raw
                    && ui
                        .add_enabled(
                            !self.doc.dirty() && self.doc.error.is_none(),
                            egui::Button::new("Sync…"),
                        )
                        .on_hover_text(
                            "Settings Sync — compare editor preferences or keyboard shortcuts with your own file",
                        )
                        .clicked()
                {
                    self.sync = Some(sync::Panel::default());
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
                    match vsr_config::read_config(path) {
                        Ok(text) => self.doc.draft = text,
                        Err(err) => self.doc.error = Some(err.to_string()),
                    }
                }
            }
        });
        ui.add_space(8.);
        ui.add(
            egui::Label::new(
                RichText::new(if self.doc.scope == Scope::SavedWorkspace {
                    format!("settings object · {}", self.doc.path.display())
                } else {
                    self.doc.path.display().to_string()
                })
                .color(p.muted_fg),
            )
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
                if !self.doc.scope.supports(setting.key) {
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
                        | "breadcrumbs.icons"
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
        Kind::Theme | Kind::IconTheme | Kind::Choice(_) => {
            let icon_theme = FileIconTheme::from_id(value.as_str());
            let selected = if matches!(s.kind, Kind::IconTheme) {
                icon_theme.map_or("Seti (unknown theme)", FileIconTheme::label)
            } else if s.key == "workbench.editor.labelFormat" {
                value
                    .as_str()
                    .filter(|&v| matches!(v, "short" | "medium" | "long"))
                    .unwrap_or("default")
            } else if matches!(s.key, SCROLL_VERTICAL | SCROLL_HORIZONTAL) {
                value.as_str().filter(|&v| matches!(v, "visible" | "hidden")).unwrap_or("auto")
            } else if s.key == MINIMAP_SLIDER {
                if value.as_str() == Some("always") {
                    "always"
                } else {
                    "mouseover"
                }
            } else if s.key == SEMANTIC {
                match value.as_bool() {
                    Some(true) => "true",
                    Some(false) => "false",
                    None => "configuredByTheme",
                }
            } else {
                value.as_str().unwrap_or(match s.key {
                    "window.restoreWindows" => "none",
                    "update.mode" => "default",
                    "files.hotExit" => "onExit",
                    INLAY_HINTS if value.as_bool() == Some(false) => "off",
                    "breadcrumbs.filePath" | "breadcrumbs.symbolPath" | INLAY_HINTS => "on",
                    _ => "welcomePage",
                })
            };
            let color = p.input_fg;
            egui::ComboBox::from_id_salt(s.key)
                .selected_text(RichText::new(selected).size(13.).color(color))
                .width(ui.available_width().min(320.))
                .truncate()
                .icon(move |ui, rect, _, _, _| {
                    codicon(ui.painter(), rect.center(), '\u{eab4}', 16., color)
                })
                .show_ui(ui, |ui| {
                    if matches!(s.kind, Kind::IconTheme) {
                        for theme in FileIconTheme::ALL {
                            if ui
                                .selectable_label(icon_theme == Some(theme), theme.label())
                                .clicked()
                            {
                                change = Some(Value::from(theme.id()));
                            }
                        }
                        return;
                    }
                    let mut option = |name: &str| {
                        if ui.selectable_label(selected == name, name).clicked() {
                            change = Some(match (s.key, name) {
                                (SEMANTIC, "true") => true.into(),
                                (SEMANTIC, "false") => false.into(),
                                _ => name.into(),
                            });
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

/// Only modify an existing workspace override when it takes precedence over user settings.
pub(crate) fn save_theme(
    state: &VsrAppState,
    ctx: &egui::Context,
    name: &str,
) -> anyhow::Result<()> {
    let scopes = Scopes::for_state(state);
    let key = "workbench.colorTheme";
    let mut doc = scopes.open(&scopes.user);
    if let Some(path) = scopes.workspace.as_ref().filter(|p| p.is_file()) {
        let local = scopes.open(path);
        anyhow::ensure!(local.error.is_none(), "Resolve errors in {} first", path.display());
        if local.overrides.get(key).is_some() {
            doc = local;
        }
    }
    save_appearance(&scopes, ctx, doc, key, name.into())
}

/// The picker always targets the active profile. A repository cannot redirect
/// the write to a workspace file by setting its own icon theme.
pub(crate) fn save_icon_theme(
    state: &mut VsrAppState,
    ctx: &egui::Context,
    theme: FileIconTheme,
) -> anyhow::Result<()> {
    let scopes = Scopes::for_state(state);
    let canonical = scopes.user.canonicalize().unwrap_or_else(|_| scopes.user.clone());
    anyhow::ensure!(
        !state.tabs.iter().any(|tab| tab.is_dirty()
            && tab.file_path().is_some_and(|p| p == scopes.user || p == canonical)),
        "Save your settings draft first"
    );
    let doc = scopes.open(&scopes.user);
    if !vsr_config::strip_jsonc(&doc.source).trim().is_empty() {
        crate::jsonc::member_range(&doc.source, "workbench.iconTheme")?;
    }
    save_appearance(&scopes, ctx, doc, "workbench.iconTheme", theme.id().into())?;
    // Resolve only the file icon setting. Do not reload color themes, reset
    // per-editor indentation or change other live preferences from disk.
    let workspace = scopes.workspace.as_ref().map(|path| scopes.open(path));
    let local = workspace
        .as_ref()
        .filter(|doc| doc.error.is_none())
        .and_then(|doc| doc.overrides.get("workbench.iconTheme"));
    let effective = match local {
        Some(value) => value.as_str(),
        None => theme.id(),
    };
    state.settings.workbench_icon_theme = effective.map(str::to_owned);
    state.palette.file_icons = FileIconTheme::from_id(effective).unwrap_or_default();
    state.reload_clean_buffer(&canonical);
    if effective != theme.id() {
        state.toast(
            vsr_core::NotificationLevel::Info,
            "File icon theme saved in User settings. Workspace settings override this choice.",
        );
    }
    Ok(())
}

fn save_appearance(
    scopes: &Scopes<'_>,
    ctx: &egui::Context,
    mut doc: Document,
    key: &str,
    value: Value,
) -> anyhow::Result<()> {
    anyhow::ensure!(doc.error.is_none(), "Resolve errors in {} first", doc.path.display());
    let id = scopes.id();
    let page = ctx.data(|d| d.get_temp::<Page>(id));
    if let Some(page) = &page {
        anyhow::ensure!(
            !(page.doc.path == doc.path && page.doc.dirty())
                && !page.drafts.contains_key(&doc.path),
            "Save your settings draft first"
        );
    }
    let text = doc.edit(key, Some(value))?;
    doc.save(&scopes.user, text)?;
    if let Some(mut page) = page {
        if !page.doc.dirty() && scopes.allows(&page.doc.path) {
            let raw = page.doc.raw;
            page.doc = scopes.open(&page.doc.path);
            page.doc.raw = raw;
            ctx.data_mut(|d| d.insert_temp(id, page));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
