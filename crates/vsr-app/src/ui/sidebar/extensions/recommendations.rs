//! Project files supply identifiers only. No registry access or activation during discovery.
use super::{controls, marketplace, section_header, RichText, Ui, VsrAppState};
use crate::install::valid_id;
use anyhow::{ensure, Result};
use egui::Id;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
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
}

#[derive(Debug)]
struct Entry {
    id: String,
    origins: Vec<Arc<Origin>>,
}

#[derive(Default)]
struct List {
    entries: BTreeMap<String, Entry>,
    warnings: Vec<String>,
}

fn regular(path: &Path, directory: bool) -> Result<bool> {
    let metadata = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(metadata.file_attributes() & 0x400 == 0, "Skipping a reparse point");
    }
    ensure!(
        if directory { metadata.is_dir() } else { metadata.is_file() },
        "Expected a regular file or directory"
    );
    Ok(true)
}

fn read(path: &Path, workspace: bool, budget: &mut u64) -> Result<Option<Value>> {
    if !workspace
        && !regular(
            path.parent().ok_or_else(|| anyhow::anyhow!("Missing settings directory"))?,
            true,
        )?
    {
        return Ok(None);
    }
    if !regular(path, false)? {
        return Ok(None);
    }
    let limit = MAX_FILE.min(*budget);
    let mut buffer = Vec::new();
    fs::File::open(path)?.take(limit + 1).read_to_end(&mut buffer)?;
    let len = buffer.len() as u64;
    *budget = budget.saturating_sub(len);
    ensure!(len <= limit, "Recommendation file exceeds the read limit");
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
        let mut unwanted = BTreeSet::new();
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
                    list.warnings.push(format!("{} — {err}", path.display()));
                    continue;
                }
            };
            let origin =
                Arc::new(Origin { name: folder.unwrap_or_else(|| "Workspace".into()), path });
            let mut invalid = false;
            for key in ["unwantedRecommendations", "recommendations"] {
                let Some(values) = data.get(key) else { continue };
                let Some(values) = values.as_array() else {
                    invalid = true;
                    continue;
                };
                for value in values {
                    let Some(id) = value.as_str().map(str::trim).filter(|id| valid_id(id)) else {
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
                list.warnings.push(format!(
                    "{} — expected lists of publisher.name IDs",
                    origin.path.display()
                ));
            }
        }
        // An explicit exclusion anywhere in the project wins, regardless of folder order.
        list.entries.retain(|key, _| !unwanted.contains(key));
        if truncated {
            list.warnings
                .push("Recommendation scan limited to 128 folders, 4 MiB and 256 IDs.".into());
        }
        list
    }

    fn visible(&self, registry: &vsr_lsp::ExtensionRegistry, filter: &str) -> Vec<&Entry> {
        self.entries
            .iter()
            .filter(|(key, item)| {
                let matches = match filter.strip_prefix("@id:") {
                    Some(id) => key.as_str() == id.trim(),
                    None => key.contains(filter),
                };
                matches && registry.local(&item.id).is_none()
            })
            .map(|(_, item)| item)
            .collect()
    }
}

// One snapshot per sidebar. Switching workspace or refreshing drops older results.
// A new visit to Extensions also reads changes made while this panel was closed.
type Snapshot = Arc<OnceLock<List>>;

fn snapshot(state: &VsrAppState, ui: &Ui, refresh: bool) -> Snapshot {
    let cache = ui.id().with("project_extensions");
    let project = Id::new((&state.workspace_file, &state.folders));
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
            let mut from = item.origins[0].name.clone();
            if item.origins.len() > 1 {
                from.push_str(&format!(" +{}", item.origins.len() - 1));
            }
            ui.add(
                egui::Label::new(RichText::new(format!("From {from}")).size(12.).color(p.muted_fg))
                    .truncate(),
            )
            .on_hover_ui(|ui| {
                for origin in &item.origins {
                    ui.label(format!("{} · {}", origin.name, origin.path.display()));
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
