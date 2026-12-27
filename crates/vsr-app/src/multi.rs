//! Named local workspace folders with a dedicated recovery identity.
use crate::VsrAppState;
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use vsr_core::NotificationLevel;

type Folders = Vec<(PathBuf, String)>;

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

fn read(path: &Path) -> Result<Folders> {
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
    Ok(folders)
}

impl VsrAppState {
    pub(crate) fn workspace_settings(&self) -> Result<vsr_config::Settings> {
        let mut settings = vsr_config::Settings::load_from_file(&self.paths.settings_path())?;
        if let Some(file) = &self.workspace_file {
            let value = vsr_config::parse_jsonc_value(&std::fs::read_to_string(file)?)?;
            if let Some(layer) = value.get("settings").filter(|v| v.is_object()) {
                settings.apply_patch(vsr_config::SettingsPatch::from_jsonc(&layer.to_string())?)?;
            }
        }
        if let Some(root) = &self.workspace_root {
            settings.merge_from_file(&root.join(".vscode/settings.json"))?;
        }
        Ok(settings)
    }

    pub(crate) fn roots(&self) -> Vec<PathBuf> {
        if self.folders.is_empty() {
            return self.workspace_root.iter().cloned().collect();
        }
        self.folders.iter().map(|(p, _)| p.clone()).collect()
    }
    pub(crate) fn workspace_id(&self) -> Option<&PathBuf> {
        self.workspace_file.as_ref().or(self.workspace_root.as_ref())
    }
    pub(crate) fn open_workspace(&mut self, path: &Path) {
        match read(path) {
            Ok(folders) => self.activate_folders(
                folders,
                Some(path.canonicalize().unwrap_or_else(|_| path.to_owned())),
            ),
            Err(err) => self.toast(NotificationLevel::Error, format!("Open workspace: {err}")),
        }
    }
    fn save_workspace(&mut self, path: &Path) -> Result<()> {
        ensure!(!self.folders.is_empty(), "Open a folder first");
        let base = path.parent().unwrap_or(Path::new(".")).canonicalize()?;
        let folders: Vec<_> = self
            .folders
            .iter()
            .map(|(p, name)| {
                let relative = p.strip_prefix(&base).unwrap_or(p);
                let dir = if relative.as_os_str().is_empty() { Path::new(".") } else { relative };
                json!({"name":name,"path":dir})
            })
            .collect();
        let original = match &self.workspace_file {
            Some(file) => std::fs::read_to_string(file)?,
            None => "{}".to_owned(),
        };
        let text = crate::ui::settings_view::edit_folders(&original, Value::Array(folders))?;
        let same = self
            .workspace_file
            .as_ref()
            .is_some_and(|p| path.canonicalize().as_ref().is_ok_and(|v| p == v));
        vsr_workspace::read_modify_write_locked(path, |bytes| {
            if same && bytes != original.as_bytes() {
                return Err(std::io::Error::other("Workspace changed on disk").into());
            }
            Ok(text.as_bytes().to_vec())
        })?;
        self.workspace_file = Some(path.canonicalize()?);
        self.reload_launch_profiles();
        self.record_workspace();
        self.toast(NotificationLevel::Info, format!("Saved {}", path.display()));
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
        _ => {
            if let Some(mut path) = dialog.set_file_name("project.code-workspace").save_file() {
                if path.extension().is_none() {
                    path.set_extension("code-workspace");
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
        let mut state = VsrAppState::new(None, crate::LogBuffer::default())?;
        state.paths = vsr_core::AppPaths::from_root_dirs(
            base.join("config"),
            base.join("data"),
            base.join("cache"),
        );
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
        assert_eq!(read(&file)?.len(), 1);
        let text = std::fs::read_to_string(&file)?;
        assert!(text.contains("keep this comment") && text.contains("editor.fontSize"));
        assert!(base.join("frontend/main.txt").exists());
        let copy = base.join("copy.code-workspace");
        state.save_workspace(&copy)?;
        assert_eq!(state.recent_workspaces.entries()[0].path, copy.canonicalize()?);
        Ok(())
    }
}
