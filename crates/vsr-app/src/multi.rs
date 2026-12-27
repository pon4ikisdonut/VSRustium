//! Named local workspace folders with a dedicated recovery identity.
use crate::VsrAppState;
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use vsr_core::NotificationLevel;

type Folders = Vec<(PathBuf, String)>;
type SavedFolders = Vec<(PathBuf, Value)>;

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

fn read(path: &Path) -> Result<(Folders, SavedFolders)> {
    let obj = vsr_config::parse_jsonc_value(&std::fs::read_to_string(path)?)?;
    let list =
        obj["folders"].as_array().ok_or_else(|| anyhow::anyhow!("Expected folders array"))?;
    ensure!(!list.is_empty(), "Workspace has no folders");
    let mut folders = Vec::new();
    for entry in list {
        let dir = entry["path"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Only local folder paths are supported"))?;
        add(
            &mut folders,
            &path.parent().unwrap_or(Path::new(".")).join(dir),
            entry["name"].as_str(),
        )?;
    }
    let originals =
        folders.iter().map(|(path, _)| path.clone()).zip(list.iter().cloned()).collect();
    Ok((folders, originals))
}

impl VsrAppState {
    pub(crate) fn roots(&self) -> Vec<PathBuf> {
        if self.folders.is_empty() {
            return self.workspace_root.iter().cloned().collect();
        }
        self.folders.iter().map(|(p, _)| p.clone()).collect()
    }
    pub(crate) fn workspace_id(&self) -> Option<&PathBuf> {
        self.workspace_file.as_ref().or(self.workspace_root.as_ref())
    }
    pub(crate) fn workspace_folders_changed(&self) -> bool {
        if self.workspace_file.is_none() {
            return self.folders.len() > 1;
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
    pub(crate) fn open_workspace(&mut self, path: &Path) {
        match read(path) {
            Ok((folders, originals)) => {
                let file = path.canonicalize().unwrap_or_else(|_| path.to_owned());
                self.activate_folders(folders, Some(file.clone()));
                if self.workspace_file.as_ref() == Some(&file) {
                    self.saved_folders = originals;
                }
            }
            Err(err) => self.toast(NotificationLevel::Error, format!("Open workspace: {err}")),
        }
    }
    fn save_workspace(&mut self, path: &Path) -> Result<()> {
        ensure!(!self.folders.is_empty(), "Open a folder first");
        use crate::tasks::variables::{command_path, relative};
        let base = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .canonicalize()?;
        let original = match &self.workspace_file {
            Some(file) => std::fs::read_to_string(file)?,
            None => "{}".to_owned(),
        };
        let same = self
            .workspace_file
            .as_ref()
            .is_some_and(|p| path.canonicalize().as_ref().is_ok_and(|v| p == v));
        if same {
            let document = vsr_config::parse_jsonc_value(&original)?;
            let saved = self.saved_folders.iter().map(|(_, v)| v);
            ensure!(
                document["folders"].as_array().is_some_and(|list| list.iter().eq(saved)),
                "Workspace folders changed on disk. Reopen the workspace or save a new copy."
            );
        }
        let mut folders = vec![];
        for (folder, label) in &self.folders {
            let previous = self.saved_folders.iter().find(|(root, _)| root == folder);
            let mut entry = previous.map(|(_, value)| value.clone()).unwrap_or_else(|| json!({}));
            if !same || previous.is_none() {
                let rel = relative(&base, folder);
                let display = command_path(&rel).map_err(anyhow::Error::msg)?;
                #[cfg(windows)]
                let display = display.replace('\\', "/");
                entry["path"] = json!(display);
            }
            let default_label = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy();
            if previous.is_none() || entry.get("name").is_some() || default_label.as_ref() != label
            {
                entry["name"] = json!(label);
            }
            folders.push(entry);
        }
        let text =
            crate::ui::settings_view::edit_folders(&original, Value::Array(folders.clone()))?;
        let expected = if same {
            original.into_bytes()
        } else {
            match std::fs::read(path) {
                Ok(bytes) => bytes,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(err) => return Err(err.into()),
            }
        };
        vsr_workspace::read_modify_write_locked(path, |bytes| {
            if bytes != expected {
                return Err(std::io::Error::other("Workspace changed on disk").into());
            }
            Ok(text.as_bytes().to_vec())
        })?;
        self.workspace_file = Some(path.canonicalize()?);
        self.saved_folders = self.roots().into_iter().zip(folders).collect();
        if let Some(tree) = &mut self.file_tree {
            tree.promote_to_workspace();
        }
        self.reload_workspace_settings();
        self.reload_launch_profiles();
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
        self.lsp_host.set_folders(&self.folders);
        for tab in &self.tabs {
            if let crate::state::TabContent::Editor(doc) = &tab.content {
                if doc.path.is_some() {
                    self.lsp_host.ensure_started(doc.language);
                }
            }
        }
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
        self.activate_folders(next, self.workspace_file.clone());
    }
}

pub(crate) fn command(state: &mut VsrAppState, id: &str) {
    let dialog = rfd::FileDialog::new().add_filter("Code Workspace", &["code-workspace"]);
    match id {
        "workbench.action.openWorkspace" => {
            if let Some(path) = dialog.pick_file() {
                state.open_workspace(&path)
            }
        }
        "workbench.action.addRootFolder" => {
            if let Some(path) = rfd::FileDialog::new().pick_folder() {
                let mut folders = state.folders.clone();
                match add(&mut folders, &path, None) {
                    Ok(()) => state.activate_folders(folders, state.workspace_file.clone()),
                    Err(err) => state.toast(NotificationLevel::Error, err.to_string()),
                }
            }
        }
        "workbench.action.saveWorkspace" if state.workspace_file.is_some() => {
            if let Some(path) = state.workspace_file.clone() {
                if let Err(err) = state.save_workspace(&path) {
                    state.toast(NotificationLevel::Error, err.to_string());
                }
            }
        }
        _ => {
            if let Some(mut path) = dialog.set_file_name("project.code-workspace").save_file() {
                if path.extension().is_none() {
                    path.set_extension("code-workspace");
                    if path.exists() {
                        state.toast(
                            NotificationLevel::Error,
                            "Choose the existing .code-workspace file explicitly to replace it.",
                        );
                        return;
                    }
                }
                if let Err(err) = state.save_workspace(&path) {
                    state.toast(NotificationLevel::Error, err.to_string())
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
        command(&mut state, "workbench.action.saveWorkspace");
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
