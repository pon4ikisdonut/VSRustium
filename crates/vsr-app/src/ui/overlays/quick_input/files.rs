//! Use the same folder labels and ranking for open editors and the file index.
use super::{matches, Action, Item, Position, VsrAppState};
use std::collections::{HashMap, HashSet};
use std::path::Path;

struct Paths<'a> {
    root: &'a Path,
    names: HashMap<&'a Path, &'a str>,
}

impl<'a> Paths<'a> {
    fn new(state: &'a VsrAppState) -> Self {
        let root = state.workspace_root.as_deref().unwrap_or(Path::new(""));
        let mut names = HashMap::new();
        if state.folders.len() > 1 {
            for (dir, label) in &state.folders {
                names.insert(dir.as_path(), label.as_str());
            }
        }
        Self { root, names }
    }

    fn display(&self, path: &Path) -> String {
        if !self.names.is_empty() {
            for parent in path.ancestors().skip(1) {
                if let Some(name) = self.names.get(parent) {
                    let rel = path.strip_prefix(parent).unwrap_or(path);
                    return format!("{name}/{}", rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        path.strip_prefix(self.root).unwrap_or(path).to_string_lossy().replace('\\', "/")
    }
}

// Stable ordering breaks ties in favour of open editors, as before. An exact
// basename or folder-qualified path always precedes a fuzzy tab match.
fn rank(display: &str, title: &str, needle: &str) -> u8 {
    if !needle.is_empty() && display == needle {
        0
    } else if title == needle {
        1
    } else if !needle.is_empty() && display.to_lowercase() == needle.to_lowercase() {
        2
    } else if title.to_lowercase() == needle.to_lowercase() {
        3
    } else {
        4
    }
}

pub(super) fn items(
    state: &VsrAppState,
    filter: &str,
    location: Option<Position>,
    editors_only: bool,
) -> Vec<Item> {
    let paths = Paths::new(state);
    let mut ranked = Vec::new();
    let mut open = HashSet::new();
    let needle = filter.replace('\\', "/");
    for tab in &state.tabs {
        let title = tab.title();
        let display = tab
            .file_path()
            .map(|path| {
                open.insert(path);
                paths.display(path)
            })
            .unwrap_or_default();
        if matches(&title, &needle).is_none() && matches(&display, &needle).is_none() {
            continue;
        }
        let action = match (tab.file_path(), location) {
            (Some(path), Some(pos)) => Action::File(path.to_owned(), Some(pos)),
            _ => Action::Tab(tab.id),
        };
        let order = if filter.is_empty() {
            u8::from(!editors_only && Some(tab.id) != state.active_tab)
        } else {
            rank(&display, &title, &needle)
        };
        let mut item = Item::new(title, action);
        item.detail = display.rsplit_once('/').map_or("", |(dir, _)| dir).to_owned();
        if tab.is_dirty() {
            item.detail.push_str("  ●");
        }
        ranked.push((order, item));
    }
    if !editors_only {
        let index = if filter.is_empty() {
            &state.file_index[..state.file_index.len().min(100)]
        } else {
            &state.file_index
        };
        let files =
            vsr_workspace::search::fuzzy_filter_files_by(index, &needle, 100, |p| paths.display(p));
        for file in files {
            if open.contains(file.path.as_path()) {
                continue;
            }
            let (folder, name) =
                file.relative_path.rsplit_once('/').unwrap_or(("", &file.relative_path));
            let order =
                if filter.is_empty() { 2 } else { rank(&file.relative_path, name, &needle) };
            let mut item = Item::new(name.to_owned(), Action::File(file.path, location));
            item.detail = folder.to_owned();
            ranked.push((order, item));
        }
    }
    ranked.sort_by_key(|(order, _)| *order);
    ranked.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Overlay;
    use std::{fs, path::PathBuf};

    #[test]
    fn exact_names_and_named_roots_take_priority_over_an_open_fuzzy_match() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            dir.join("config"),
            dir.join("data"),
            dir.join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let first = dir.join("native");
        let second = dir.join("other-parent").join("Глава #2 % UTF8");
        fs::create_dir(&first)?;
        fs::create_dir_all(&second)?;
        let target = first.join("other.txt");
        let sibling = second.join("other.txt");
        let fuzzy = second.join("mother.txt");
        for file in [&target, &sibling, &fuzzy] {
            fs::write(file, "first\nsecond line\n")?;
        }
        state.workspace_root = Some(first.clone());
        state.folders = vec![(first, "Local".to_owned()), (second, "Документы".to_owned())];
        state.file_index = vec![sibling.clone(), fuzzy.clone(), target.clone()];
        let open = state.open_file(&fuzzy).unwrap();
        state.overlay = Overlay::QuickOpen;
        let found = super::super::results(&state, "other.txt:2:4");
        assert_eq!(found.items.len(), 3);
        assert!(found.items[..2].iter().all(|i| i.label == "other.txt"));
        assert_eq!(found.items[2].detail, "Документы");
        assert!(super::super::results(&state, "other-parent").items.is_empty());
        let local = super::super::results(&state, "Local/other.txt:2:4");
        assert_eq!(local.items.len(), 1);
        assert_eq!(local.items[0].detail, "Local");
        local.items.into_iter().next().unwrap().run(&mut state, &egui::Context::default());
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.path.as_deref(), Some(target.as_path()));
        assert_eq!(doc.cursor_position(), Position::new(1, 3));
        let other = super::super::results(&state, r"документы\other.txt");
        assert!(matches!(&other.items[0].action, Action::File(path, None) if path == &sibling));
        let tabs = super::super::results(&state, "edt other.txt");
        assert_eq!(tabs.items.len(), 2);
        assert!(matches!(tabs.items[1].action, Action::Tab(id) if id == open));
        let empty = super::super::results(&state, "");
        assert!(matches!(empty.items[0].action, Action::Tab(id) if Some(id) == state.active_tab));
        Ok(())
    }

    #[test]
    fn quick_open_keeps_exact_match_before_the_result_limit() {
        let mut index: Vec<_> = (0..110).map(|i| PathBuf::from(format!("test.txt.{i}"))).collect();
        let exact = PathBuf::from("deep".repeat(75)).join("test.txt");
        index.push(exact.clone());
        let first = vsr_workspace::fuzzy_filter_files(&index, Path::new(""), "test.txt", 1);
        assert_eq!(first[0].path, exact);
    }
}
