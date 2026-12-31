//! Pick an existing root without switching the workspace or the active repository.
use super::{matches, Action, Item, Results, Source, VsrAppState};
use crate::state::quick_open::{FolderScope, Paths, RootPicker};
use crate::ui::review::text;

fn label(index: usize, name: &str) -> String {
    format!("{}. {}", index + 1, text(name))
}

pub(super) fn scope_label(state: &VsrAppState, scope: &FolderScope) -> String {
    if let Some(picker) = &scope.picker {
        if let Some((index, (path, name))) =
            picker.folders().iter().enumerate().find(|(_, (p, _))| *p == scope.dir)
        {
            return format!("{} · {}", label(index, name), text(&path.to_string_lossy()));
        }
    }
    text(&Paths::new(state).display(&scope.dir)).into_owned()
}

pub(super) fn results<'a>(picker: &RootPicker, query: &'a str) -> Results<'a> {
    let filter = query.trim();
    let mut ranked = Vec::new();
    let needle = filter.to_lowercase().replace('\\', "/");
    for (index, (path, name)) in picker.folders().iter().enumerate() {
        let detail = text(&path.to_string_lossy()).into_owned();
        let path = detail.replace('\\', "/");
        let title = text(name);
        let rank =
            if filter.is_empty() || title.to_lowercase() == needle || path.to_lowercase() == needle
            {
                0
            } else if matches(&title, filter).is_some() {
                1
            } else if matches(&path, &needle).is_some() {
                2
            } else {
                continue;
            };
        let mut item = Item::new(label(index, name), Action::Browse(picker.clone(), index));
        item.source =
            if rank == 2 || (rank == 0 && !needle.is_empty() && title.to_lowercase() != needle) {
                Source::RootPath
            } else {
                Source::RootName(item.label.len() - title.len())
            };
        item.icon = Some('\u{eaf7}');
        item.detail = detail;
        ranked.push((rank, item));
    }
    ranked.sort_by_key(|(rank, _)| *rank);
    let empty = if picker.folders().is_empty() {
        "Open a folder or workspace first."
    } else {
        "No matching workspace folders."
    };
    Results {
        items: ranked.into_iter().map(|(_, item)| item).collect(),
        filter,
        empty: empty.into(),
        waiting: false,
    }
}

pub(super) fn tooltip(response: egui::Response, item: &Item) {
    response.on_hover_ui(|ui| {
        if ui.is_sizing_pass() {
            ui.ctx().request_discard("Measure workspace folder tooltip");
        }
        ui.strong(&item.label);
        ui.label(&item.detail);
    });
}
