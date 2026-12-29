//! Project files supply identifiers only. No registry access or activation during discovery.
use super::{controls, marketplace, section_header, RichText, Ui, VsrAppState};
use crate::install::valid_id;
use crate::ui::review::text;
use anyhow::{ensure, Result};
use egui::Id;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

const MAX_FILE: u64 = 1024 * 1024;
const MAX_FOLDERS: usize = 128;
const MAX_IDS: usize = 256;

#[derive(Debug)]
struct Origin {
    name: String,
    path: PathBuf,
    workspace: bool,
}

impl Origin {
    fn label(&self) -> String {
        if self.workspace {
            "Workspace file".into()
        } else {
            format!("Folder · {}", text(&self.name))
        }
    }

    fn location(&self) -> String {
        text(&self.path.to_string_lossy()).into_owned()
    }
}

#[derive(Debug)]
struct Entry {
    id: String,
    origins: Vec<Arc<Origin>>,
}

struct Conflict {
    requested: Entry,
    excluded_by: Vec<Arc<Origin>>,
}

#[derive(Default)]
struct List {
    entries: BTreeMap<String, Entry>,
    conflicts: BTreeMap<String, Conflict>,
    warnings: Vec<String>,
}

fn directory(dir: &Path) -> Result<bool> {
    match dir.symlink_metadata() {
        Ok(meta) => {
            ensure!(crate::file_access::regular(&meta, true), "Invalid project directory");
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn read(path: &Path, workspace: bool, budget: &mut u64) -> Result<Option<Value>> {
    let parent = path.parent().ok_or_else(|| anyhow::anyhow!("Missing settings directory"))?;
    // A folder may have been replaced with a link since the workspace opened.
    let root = if workspace {
        parent
    } else {
        parent.parent().ok_or_else(|| anyhow::anyhow!("Missing workspace folder"))?
    };
    if !directory(root)? || (!workspace && !directory(parent)?) {
        return Ok(None);
    }
    let input = match crate::file_access::open_regular(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let limit = MAX_FILE.min(*budget);
    let before = input.metadata()?;
    let expected = before.len();
    ensure!(expected <= limit, "Recommendation file exceeds the read limit");
    let mut buffer = Vec::new();
    (&input).take(limit + 1).read_to_end(&mut buffer)?;
    let len = buffer.len() as u64;
    *budget = budget.saturating_sub(len);
    ensure!(len == expected, "Recommendation file changed while reading");
    ensure!(directory(root)? && (workspace || directory(parent)?), "Project folder changed");
    let file = path.file_name().ok_or_else(|| anyhow::anyhow!("Missing settings file"))?;
    crate::file_access::verify_file(&parent.canonicalize()?.join(file), &before, &input)?;
    let mut config = vsr_config::parse_jsonc_value(std::str::from_utf8(&buffer)?)?;
    ensure!(config.is_object(), "Expected an object");
    if workspace {
        let Some(extensions) = config.get_mut("extensions") else { return Ok(None) };
        config = extensions.take();
        ensure!(config.is_object(), "Expected an extensions object");
    }
    Ok(Some(config))
}

impl List {
    fn collect(
        workspace: Option<PathBuf>,
        folders: Vec<(PathBuf, String)>,
        cancelled: impl Fn() -> bool,
    ) -> Self {
        let mut list = Self::default();
        let mut exclusions = Vec::new();
        let mut budget = 4 * MAX_FILE;
        let mut truncated = folders.len() > MAX_FOLDERS;
        let saved = workspace.into_iter().map(|path| (path, None));
        let roots = folders.into_iter().take(MAX_FOLDERS).enumerate().map(|(i, (root, alias))| {
            let name = if alias.len() > 96
                || alias.contains(char::is_control)
                || alias.trim().is_empty()
            {
                format!("Folder {}", i + 1)
            } else {
                alias
            };
            (root.join(".vscode/extensions.json"), Some(name))
        });
        for (path, folder) in saved.chain(roots) {
            if cancelled() {
                return Self::default();
            }
            if budget == 0 {
                truncated = true;
                break;
            }
            let data = match read(&path, folder.is_none(), &mut budget) {
                Ok(Some(data)) => data,
                Ok(None) => continue,
                Err(err) => {
                    list.warnings.push(text(&format!("{} — {err}", path.display())).into_owned());
                    continue;
                }
            };
            let origin = Arc::new(Origin {
                workspace: folder.is_none(),
                name: folder.unwrap_or_else(|| "Workspace".into()),
                path,
            });
            let mut unwanted = BTreeSet::new();
            let mut invalid = false;
            for key in ["unwantedRecommendations", "recommendations"] {
                let Some(values) = data.get(key) else { continue };
                let Some(values) = values.as_array() else {
                    invalid = true;
                    continue;
                };
                for value in values {
                    let Some(id) = value.as_str().filter(|id| valid_id(id)) else {
                        invalid = true;
                        continue;
                    };
                    let normalized = id.to_ascii_lowercase();
                    if key == "unwantedRecommendations" {
                        unwanted.insert(normalized);
                        continue;
                    }
                    if list.entries.len() >= MAX_IDS && !list.entries.contains_key(&normalized) {
                        truncated = true;
                        continue;
                    }
                    let row = list
                        .entries
                        .entry(normalized)
                        .or_insert_with(|| Entry { id: id.to_owned(), origins: Vec::new() });
                    if row.origins.last().is_none_or(|last| !Arc::ptr_eq(last, &origin)) {
                        row.origins.push(origin.clone());
                    }
                }
            }
            if invalid {
                list.warnings
                    .push(format!("{} — expected lists of publisher.name IDs", origin.location()));
            }
            if !unwanted.is_empty() {
                exclusions.push((origin, unwanted));
            }
        }
        // Join in memory after all sources have been read. Only actual conflicts
        // need to retain provenance; bare exclusions are never advertised.
        for (key, requested) in std::mem::take(&mut list.entries) {
            let excluded_by: Vec<_> = exclusions
                .iter()
                .filter(|(_, ids)| ids.contains(&key))
                .map(|(origin, _)| origin.clone())
                .collect();
            if excluded_by.is_empty() {
                list.entries.insert(key, requested);
            } else {
                list.conflicts.insert(key, Conflict { requested, excluded_by });
            }
        }
        if truncated {
            list.warnings
                .push("Recommendation scan limited to 128 folders, 4 MiB and 256 IDs.".into());
        }
        list
    }

    fn visible(&self, registry: &vsr_lsp::ExtensionRegistry, filter: &str) -> Vec<&Entry> {
        self.entries
            .iter()
            .filter(|(key, item)| matches_filter(key, filter) && registry.local(&item.id).is_none())
            .map(|(_, item)| item)
            .collect()
    }
}

fn matches_filter(key: &str, filter: &str) -> bool {
    match filter.strip_prefix("@id:") {
        Some(id) => key == id.trim(),
        None => key.contains(filter),
    }
}

// One snapshot per sidebar. Switching workspace or refreshing drops older results.
// A new visit to Extensions also reads changes made while this panel was closed.
type Snapshot = Arc<OnceLock<List>>;

fn project_id(state: &VsrAppState) -> Id {
    Id::new((&state.paths.data_dir, &state.workspace_file, &state.folders))
}

fn snapshot(state: &VsrAppState, ui: &Ui, refresh: bool) -> Snapshot {
    let cache = ui.id().with("project_extensions");
    let project = project_id(state);
    let pass = ui.ctx().cumulative_pass_nr();
    let previous = ui.data(|d| d.get_temp::<(Id, u64, Snapshot)>(cache));
    let data = match previous {
        Some((old, seen, list)) if old == project && seen + 1 >= pass && !refresh => list,
        _ => {
            let list = Snapshot::default();
            let pending = Arc::downgrade(&list);
            let workspace = state.workspace_file.clone();
            let folders = state.folders.iter().take(MAX_FOLDERS + 1).cloned().collect();
            let ctx = ui.ctx().clone();
            state.runtime.spawn_blocking(move || {
                let result = List::collect(workspace, folders, || pending.strong_count() == 0);
                if let Some(output) = pending.upgrade() {
                    let _ = output.set(result);
                    ctx.request_repaint();
                }
            });
            list
        }
    };
    ui.data_mut(|d| d.insert_temp(cache, (project, pass, data.clone())));
    data
}

pub(super) fn only(query: &str) -> bool {
    matches!(query.split_whitespace().next(), Some("@recommended" | "@recommended:workspace"))
}

// Diagnostics only: this branch cannot return a registry lookup action.
fn conflicts(state: &VsrAppState, ui: &mut Ui, list: &List, filter: &str) {
    let rows: Vec<_> =
        list.conflicts.iter().filter(|(key, _)| matches_filter(key, filter)).collect();
    let p = &state.palette;
    let id = ui.id().with(("recommendation_conflicts", project_id(state)));
    let (mut expanded, mut selected) =
        ui.data_mut(|d| d.remove_temp::<(bool, Option<String>)>(id).unwrap_or_default());
    let (header, toggle) = section_header(ui, p, "CONFLICTS", expanded, 40., true);
    controls::count_badge(ui, p, header, rows.len());
    if toggle {
        expanded = !expanded;
    }
    if expanded {
        if rows.is_empty() {
            super::super::panel_message(ui, "No matching recommendation conflicts.");
        } else {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(10, 4)).show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new("Exclusions take priority. Select an ID to see why.").small(),
                    )
                    .wrap(),
                );
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                for (key, conflict) in rows {
                    let entry = &conflict.requested;
                    let active = selected.as_ref() == Some(key);
                    let row = ui
                        .push_id(key, |ui| {
                            ui.add_sized(
                                [ui.available_width(), 23.],
                                egui::SelectableLabel::new(active, &entry.id),
                            )
                        })
                        .inner
                        .on_hover_text(&entry.id);
                    if row.clicked() {
                        selected = (!active).then(|| key.clone());
                    }
                    if selected.as_ref() != Some(key) {
                        continue;
                    }
                    if state.extensions.local(&entry.id).is_some() {
                        ui.weak("Installed in this profile");
                    }
                    for (title, origins) in
                        [("Recommended by", &entry.origins), ("Excluded by", &conflict.excluded_by)]
                    {
                        ui.add_space(4.);
                        ui.strong(title);
                        for origin in origins {
                            let name = origin.label();
                            let path = origin.location();
                            ui.add(egui::Label::new(&name).truncate()).on_hover_text(name);
                            ui.add(
                                egui::Label::new(RichText::new(&path).small().color(p.muted_fg))
                                    .truncate(),
                            )
                            .on_hover_text(path);
                        }
                    }
                    ui.add_space(6.);
                }
            });
        }
    }
    ui.data_mut(|d| d.insert_temp(id, (expanded, selected)));
}

pub(super) fn show(state: &VsrAppState, ui: &mut Ui, query: &str, refresh: bool) -> Option<String> {
    let explicit = only(query);
    if state.workspace_file.is_none() && state.folders.is_empty() {
        if explicit {
            super::super::panel_message(ui, "Open a folder or workspace to see recommendations.");
        }
        return None;
    }
    let snapshot = snapshot(state, ui, refresh);
    let Some(list) = snapshot.get() else {
        if explicit {
            super::super::panel_message(ui, "Reading recommendations…");
        }
        return None;
    };
    let filter = if explicit {
        query.split_once(char::is_whitespace).map_or("", |(_, text)| text.trim())
    } else {
        query
    };
    if query.split_whitespace().next() == Some("@recommended:workspace") {
        conflicts(state, ui, list, filter);
    }
    let items = list.visible(&state.extensions, filter);
    if !explicit && items.is_empty() && (!query.is_empty() || list.warnings.is_empty()) {
        return None;
    }
    let p = &state.palette;
    let id = ui.id().with(("recommendations", explicit));
    let mut expanded = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(true);
    let (header, toggle) = section_header(ui, p, "RECOMMENDED", expanded, 40., true);
    controls::count_badge(ui, p, header, items.len());
    if toggle {
        expanded = !expanded;
        ui.data_mut(|d| d.insert_temp(id, expanded));
    }
    if !expanded {
        return None;
    }
    if !list.warnings.is_empty() {
        ui.add(
            egui::Label::new(
                RichText::new("Some entries were skipped.")
                    .size(12.)
                    .color(ui.visuals().warn_fg_color),
            )
            .truncate(),
        )
        .on_hover_text_at_pointer(
            list.warnings.iter().take(4).cloned().collect::<Vec<_>>().join("\n"),
        );
    }
    if items.is_empty() {
        super::super::panel_message(ui, "No missing extensions match this filter.");
    }
    let available = !marketplace::busy(ui.ctx());
    let mut selected = None;
    for item in items {
        // Avoid text layout and hover widgets for cards outside the scroll viewport.
        let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), 72.));
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("recommendation", &item.id))
                .max_rect(rect.shrink2(egui::vec2(12., 6.))),
        );
        row.set_clip_rect(rect.intersect(ui.clip_rect()));
        row.scope(|ui| {
            ui.add(
                egui::Label::new(RichText::new(&item.id).size(13.).strong().color(p.side_bar_fg))
                    .truncate(),
            )
            .on_hover_text(&item.id);
            let first = &item.origins[0];
            let mut from =
                if !first.workspace && first.name.trim().eq_ignore_ascii_case("workspace") {
                    first.label()
                } else {
                    text(&first.name).into_owned()
                };
            if item.origins.len() > 1 {
                from.push_str(&format!(" +{}", item.origins.len() - 1));
            }
            ui.add(
                egui::Label::new(RichText::new(format!("From {from}")).size(12.).color(p.muted_fg))
                    .truncate(),
            )
            .on_hover_ui(|ui| {
                for origin in &item.origins {
                    ui.label(format!("{} · {}", origin.label(), origin.location()));
                }
            });
            ui.add_space(3.);
            if ui
                .add_enabled(available, egui::Button::new("Search Open VSX"))
                .on_hover_text(format!(
                    "Look up {} on open-vsx.org. Installation requires separate confirmation.",
                    item.id
                ))
                .clicked()
            {
                selected = Some(item.id.clone());
            }
        });
    }
    selected
}

#[cfg(test)]
mod tests;
