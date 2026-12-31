//! Named local workspace folders with a dedicated recovery identity.
mod file;
pub(crate) mod guard;
mod layout;

pub(crate) use file::read;

use crate::VsrAppState;
use anyhow::{ensure, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use vsr_core::NotificationLevel;

type Folders = Vec<(PathBuf, String)>;
type SavedFolders = Vec<(PathBuf, Value)>;

#[derive(Clone, Copy)]
pub(crate) enum FolderMove {
    Up,
    Down,
    First,
    Last,
}

impl FolderMove {
    pub(crate) fn destination(self, index: usize, count: usize) -> Option<usize> {
        match self {
            Self::First => (index > 0).then_some(0),
            Self::Last => count.checked_sub(1).filter(|&last| index < last),
            Self::Up => index.checked_sub(1),
            Self::Down => index.checked_add(1).filter(|&next| next < count),
        }
    }
}

fn add(folders: &mut Folders, path: &Path, label: Option<&str>) -> Result<()> {
    let path = path.canonicalize()?;
    ensure!(path.is_dir(), "{} is not a directory", path.display());
    ensure!(
        !folders.iter().any(|(p, _)| p.starts_with(&path) || path.starts_with(p)),
        "Duplicate or nested folder: {}",
        path.display()
    );
    let name = label.filter(|s| !s.trim().is_empty()).map(str::to_owned).unwrap_or_else(|| {
        path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().to_string()
    });
    folders.push((path, name));
    Ok(())
}

impl VsrAppState {
    pub(crate) fn roots(&self) -> Vec<PathBuf> {
        if self.folders.is_empty() {
            return self.workspace_root.iter().cloned().collect();
        }
        self.folders.iter().map(|(p, _)| p.clone()).collect()
    }
    pub(crate) fn workspace_id(&self) -> Option<&PathBuf> {
        self.workspace_file
            .as_ref()
            .or(self.untitled_origin.as_ref())
            .or(self.workspace_root.as_ref())
    }
    pub(crate) fn workspace_folders_changed(&self) -> bool {
        if self.workspace_file.is_none() {
            return self.folders.len() > 1
                || self.folders.first().is_some_and(|(path, name)| {
                    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy() != *name
                });
        }
        self.saved_folders.len() != self.folders.len()
            || self.folders.iter().zip(&self.saved_folders).any(|((path, name), (saved, entry))| {
                if path != saved {
                    return true;
                }
                match entry["name"].as_str().filter(|s| !s.trim().is_empty()) {
                    Some(label) => label != name,
                    None => path.file_name().unwrap_or(path.as_os_str()).to_string_lossy() != *name,
                }
            })
    }
    pub(crate) fn open_workspace(&mut self, path: &Path) -> bool {
        match read(path) {
            Ok((folders, originals)) => {
                let file = path.canonicalize().unwrap_or_else(|_| path.to_owned());
                if !self.activate_folders(folders, Some(file)) {
                    return false;
                }
                self.saved_folders = originals;
                true
            }
            Err(err) => {
                self.toast(NotificationLevel::Error, format!("Open workspace: {err}"));
                false
            }
        }
    }
    fn save_workspace(&mut self, path: &Path) -> Result<()> {
        ensure!(!self.folders.is_empty(), "Open a folder first");
        // The configuration can also be open as a regular text editor.
        // Never replace its backing file or copy an older draft on Save As.
        let target = file::destination_path(path)?;
        ensure!(
            !self.tabs.iter().any(|tab| tab.is_dirty()
                && tab
                    .file_path()
                    .is_some_and(|p| { p == target || self.workspace_file.as_deref() == Some(p) })),
            "Save or revert the open workspace JSON before saving the workspace."
        );
        let saved = file::save(
            &target,
            self.workspace_file.as_deref(),
            &self.saved_folders,
            &self.folders,
        )?;
        let workspace = target.canonicalize()?;
        if self.workspace_id() != Some(&workspace) {
            crate::session::flush_activity_bar(self);
        }
        self.workspace_file = Some(workspace);
        self.untitled_origin = None;
        self.stop_container_debug();
        self.switch_breakpoint_workspace(true);
        self.stop_container_language();
        self.reload_clean_buffer(&target);
        self.saved_folders = saved;
        if let Some(tree) = &mut self.file_tree {
            tree.promote_to_workspace();
        }
        self.reload_extension_scope();
        self.reload_workspace_settings();
        self.reload_launch_after_workspace_edit();
        self.record_workspace();
        self.toast(NotificationLevel::Info, format!("Saved {}", path.display()));
        Ok(())
    }
    pub(crate) fn rename_workspace_folder(&mut self, path: &Path, label: &str) -> Result<()> {
        let label = label.trim();
        ensure!(
            !label.is_empty()
                && label.chars().count() <= 128
                && !label.chars().any(char::is_control),
            "Choose a folder label with 1 to 128 printable characters"
        );
        ensure!(!label.contains(['{', '}']), "Braces are reserved for workspace variables");
        ensure!(
            !self.folders.iter().any(|(p, name)| p != path && name == label),
            "Another workspace folder already uses that label"
        );
        let (_, current) = self
            .folders
            .iter_mut()
            .find(|(p, _)| p == path)
            .ok_or_else(|| anyhow::anyhow!("This folder is no longer open"))?;
        if current == label {
            return Ok(());
        }
        ensure!(
            self.file_tree.as_mut().is_some_and(|tree| tree.label_folder(path, label)),
            "Open a workspace first"
        );
        *current = label.to_owned();
        self.git.update_labels(&self.folders);
        self.reset_lsp_folders();
        self.reload_launch_profiles();
        self.toast(NotificationLevel::Info, "Label changed. Use Save Workspace to keep it.");
        Ok(())
    }

    pub(crate) fn remove_folder(&mut self, path: &Path) {
        if self.folders.len() < 2 {
            return;
        }
        let mut next = self.folders.clone();
        next.retain(|(p, _)| p != path);
        self.set_folders(next, self.workspace_file.clone(), true);
    }

    pub(crate) fn move_workspace_folder(
        &mut self,
        path: &Path,
        direction: FolderMove,
    ) -> Result<()> {
        let index = self
            .folders
            .iter()
            .position(|(root, _)| root == path)
            .ok_or_else(|| anyhow::anyhow!("This folder is no longer open"))?;
        let next = direction
            .destination(index, self.folders.len())
            .ok_or_else(|| anyhow::anyhow!("Cannot move this folder any farther"))?;
        // The approved task plan pins the folder order, including between
        // steps and while a pre-launch build owns the debug continuation.
        ensure!(
            !self.task_runner.busy(),
            "Wait for the running task to finish or stop it before moving folders."
        );
        ensure!(
            self.file_tree.as_mut().is_some_and(|tree| tree.move_workspace_folder(
                &self.folders,
                index,
                next
            )),
            "The Explorer folder list changed. Try again."
        );
        // Membership is unchanged. Keep open editors, watchers,
        // breakpoint storage and Git operations attached to their original paths.
        if self.workspace_file.is_none() && self.untitled_origin.is_none() {
            self.untitled_origin.clone_from(&self.workspace_root);
        }
        let moved = self.folders.remove(index);
        self.folders.insert(next, moved);
        let root = self.folders[0].0.clone();
        self.workspace_root = Some(root.clone());
        self.git.update_labels(&self.folders);
        self.reset_lsp_folders();
        crate::host::refresh_workspace(self);
        self.reload_launch_after_workspace_edit();
        self.spawn_file_index(&root);
        if self.workspace_folders_changed() {
            self.toast(
                NotificationLevel::Info,
                "Folder moved. Use Save Workspace to keep the order.",
            );
        }
        Ok(())
    }
}

fn save_destination() -> Result<Option<PathBuf>> {
    let Some(mut path) = rfd::FileDialog::new()
        .add_filter("Code Workspace", &["code-workspace"])
        .set_file_name("project.code-workspace")
        .save_file()
    else {
        return Ok(None);
    };
    if path.extension().is_none() {
        path.set_extension("code-workspace");
        ensure!(
            !path.exists(),
            "Choose the existing .code-workspace file explicitly to replace it."
        );
    }
    Ok(Some(path))
}

pub(crate) fn command(state: &mut VsrAppState, ctx: &egui::Context, id: &str) {
    match id {
        "workbench.action.openWorkspace" => {
            if let Some(path) =
                rfd::FileDialog::new().add_filter("Code Workspace", &["code-workspace"]).pick_file()
            {
                guard::open(state, ctx, path);
            }
        }
        "workbench.action.addRootFolder" => {
            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                let mut folders = state.folders.clone();
                match add(&mut folders, &path, None) {
                    Ok(()) => {
                        state.set_folders(folders, state.workspace_file.clone(), true);
                    }
                    Err(err) => state.toast(NotificationLevel::Error, err.to_string()),
                }
            }
        }
        _ => {
            let destination =
                if id == "workbench.action.saveWorkspace" && state.workspace_file.is_some() {
                    Ok(state.workspace_file.clone())
                } else {
                    save_destination()
                };
            let save = |path: Option<PathBuf>| -> Result<()> {
                let Some(path) = path else { return Ok(()) };
                let target = file::destination_path(&path)?;
                ensure!(
                    !crate::ui::settings_view::drafts::pending(state, ctx).iter().any(
                        |(draft, _)| {
                            state.workspace_file.as_ref() == Some(draft)
                                || draft == &target
                                || draft.canonicalize().as_ref().ok() == Some(&target)
                        }
                    ),
                    "Save the Settings (JSON) draft before saving the workspace."
                );
                state.save_workspace(&target)
            };
            if let Err(err) = destination.and_then(save) {
                state.toast(NotificationLevel::Error, err.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    mod metadata;
    mod order;

    use super::*;
    use std::fs;
    fn isolated(base: &Path) -> Result<VsrAppState> {
        VsrAppState::new_with_paths(
            None,
            crate::LogBuffer::default(),
            vsr_core::AppPaths::from_root_dirs(
                base.join("config"),
                base.join("data"),
                base.join("cache"),
            ),
        )
    }

    #[test]
    fn rename_preserves_paths_expansion_and_jsonc_across_save_and_reopen() -> Result<()> {
        use crate::tasks::variables::{command_path, expand_variables};
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let api = base.join("api");
        let web = base.join("web");
        fs::create_dir_all(api.join("src"))?;
        fs::create_dir(&web)?;
        let file = base.join("demo.code-workspace");
        let source = r#"{
            "folders": [
                { "name":"Front", "path":"./web", "custom": [{"x":"}"}] },
                // retain comments between roots
                { /* inside */ "path":"api", },
            ],
            "tasks": {"version":"2.0.0","tasks":[]},
            "launch": {"configurations":[]},
            "settings": {"editor.fontSize": 17},
        }"#;
        fs::write(&file, source)?;
        let mut state = isolated(&base)?;
        state.open_workspace(&file);
        assert!(!state.workspace_folders_changed());
        state.file_tree.as_mut().unwrap().expand(&api)?;
        for invalid in ["", "  ", "Front", "a\nb", "{api}", &"x".repeat(129)] {
            assert!(state.rename_workspace_folder(&api, invalid).is_err());
        }
        state.rename_workspace_folder(&api, "  Сервис  ")?;
        state.rename_workspace_folder(&web, "Client")?;
        assert!(state.workspace_folders_changed());
        let node = state.file_tree.as_ref().unwrap().find_node(&api).unwrap();
        assert!(node.expanded && node.children.iter().any(|child| child.name == "src"));
        assert_eq!(node.name, "Сервис");
        assert!(api.is_dir() && !base.join("Сервис").exists());
        assert_eq!(fs::read_to_string(&file)?, source);
        let variable =
            expand_variables("${workspaceFolder:Сервис}", &web, None, &state.folders).unwrap();
        assert_eq!(variable, command_path(&api).unwrap());
        assert!(expand_variables("${workspaceFolder:api}", &web, None, &state.folders).is_err());
        fs::write(&file, source.replace(": 17", ": 19"))?;
        command(&mut state, &egui::Context::default(), "workbench.action.saveWorkspace");
        assert!(!state.workspace_folders_changed());
        let saved = fs::read_to_string(&file)?;
        for marker in [
            "// retain comments",
            "/* inside */",
            "\"./web\"",
            "\"custom\"",
            "\"launch\"",
            "\"tasks\"",
            ": 19",
        ] {
            assert!(saved.contains(marker), "{marker} missing from {saved}");
        }
        let mut reopened = isolated(&base)?;
        reopened.open_workspace(&file);
        assert_eq!(reopened.folders, state.folders);
        assert_eq!(reopened.settings.editor_font_size as u32, 19);
        let dir = base.join("subdir");
        fs::create_dir(&dir)?;
        let copy = dir.join("copy.code-workspace");
        reopened.save_workspace(&copy)?;
        assert_eq!(read(&copy)?.0, state.folders);
        let copy_text = fs::read_to_string(copy)?;
        assert!(copy_text.contains("../api") && copy_text.contains("/* inside */"));
        assert_eq!(fs::read_to_string(&file)?, saved);
        let external = saved.replace("Сервис", "Remote");
        fs::write(&file, &external)?;
        state.rename_workspace_folder(&api, "Local")?;
        assert!(state.save_workspace(&file).is_err());
        assert!(state.workspace_folders_changed());
        assert_eq!(fs::read_to_string(file)?, external);
        Ok(())
    }

    #[test]
    fn save_new_workspace_promotes_single_root_without_moving_it() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let folder = base.join("project");
        fs::create_dir(&folder)?;
        let file = folder.join("one.code-workspace");
        let mut state = isolated(&base)?;
        state.open_folder(&folder);
        state.save_workspace(&file)?;
        assert!(state.file_tree.as_ref().unwrap().root().path.as_os_str().is_empty());
        state.rename_workspace_folder(&folder, "My project")?;
        state.save_workspace(&file)?;
        let (folders, entries) = read(&file)?;
        assert_eq!(folders, vec![(folder, "My project".to_string())]);
        assert_eq!(entries[0].1["path"], ".");
        Ok(())
    }
    #[test]
    fn roundtrip_and_search_sibling_folders() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        for name in ["frontend", "api"] {
            std::fs::create_dir(base.join(name))?;
            std::fs::write(base.join(name).join("main.txt"), "unique_search_18")?;
        }
        let file = base.join("demo.code-workspace");
        std::fs::write(
            &file,
            r#"{ // keep this comment
    "folders":[{"path":"frontend","name":"Web"},{"path":"api"}],
    "settings":{"editor.fontSize":17},
    }"#,
        )?;
        let mut state = isolated(&base)?;
        state.open_workspace(&file);
        assert_eq!(state.folders.len(), 2);
        assert_eq!(state.settings.editor_font_size as u32, 17);
        assert_eq!(state.file_tree.as_ref().unwrap().root().children[0].name, "Web");
        state.open_file(&base.join("api/main.txt"));
        assert_eq!(state.active_root(), Some(&base.join("api")));
        state.search.query = "unique_search_18".into();
        state.trigger_workspace_search();
        state.search.replace_text = "updated".into();
        state.trigger_replace_preview();
        for _ in 0..500 {
            state.drain_async_messages();
            if !state.search.running && !state.search.replace_running && state.file_index.len() >= 2
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(state.search.summary.results.len(), 2);
        assert_eq!(state.search.replace_preview.len(), 2);
        assert!(state.file_index.contains(&base.join("api/main.txt")));
        state.trigger_replace_all();
        for _ in 0..500 {
            state.drain_async_messages();
            if !state.search.replace_apply_running {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for folder in ["frontend", "api"] {
            assert_eq!(std::fs::read_to_string(base.join(folder).join("main.txt"))?, "updated");
        }
        state.remove_folder(&base.join("frontend"));
        state.save_workspace(&file)?;
        assert_eq!(read(&file)?.0.len(), 1);
        let text = std::fs::read_to_string(&file)?;
        assert!(text.contains("keep this comment") && text.contains("editor.fontSize"));
        assert!(base.join("frontend/main.txt").exists());
        let copy = base.join("copy.code-workspace");
        state.save_workspace(&copy)?;
        assert_eq!(state.recent_workspaces.entries()[0].path, copy.canonicalize()?);
        Ok(())
    }
}
