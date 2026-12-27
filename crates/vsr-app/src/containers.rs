//! Explicit Dev Container CLI operations. Workspace files stay on the host.
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::state::{Overlay, VsrAppState};
use egui::{Context, Id};
use vsr_terminal::{TerminalId, TerminalSpawnOptions};

const DEFAULT_CONFIG: &str = r#"{
  "name": "Development",
  "image": "mcr.microsoft.com/devcontainers/base:ubuntu"
}
"#;

fn config(root: &Path, create: bool) -> io::Result<Option<PathBuf>> {
    let dir = root.join(".devcontainer");
    if dir.is_symlink() {
        return Err(io::Error::other("Refusing to follow a .devcontainer symlink"));
    }
    let nested = dir.join("devcontainer.json");
    for path in [&nested, &root.join(".devcontainer.json")] {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => return Ok(Some(path.clone())),
            Ok(_) => return Err(io::Error::other("Expected a regular devcontainer.json file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    if !create {
        return Ok(None);
    }
    if !dir.is_dir() {
        fs::create_dir(dir)?;
    }
    fs::File::create_new(&nested)?.write_all(DEFAULT_CONFIG.as_bytes())?;
    Ok(Some(nested))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Up,
    Rebuild,
    Shell,
    Lifecycle,
    Status,
}

impl Action {
    fn title(self) -> &'static str {
        match self {
            Self::Up => "Start Container",
            Self::Rebuild => "Rebuild Container",
            Self::Shell => "Open Container Terminal",
            Self::Lifecycle => "Run Lifecycle Commands",
            Self::Status => "Docker Status",
        }
    }
    fn options(self, root: &Path) -> Option<TerminalSpawnOptions> {
        let folder = root.to_str()?;
        let options = TerminalSpawnOptions::default().with_cwd(root);
        let args = match self {
            Self::Up => vec!["up", "--workspace-folder", folder],
            Self::Rebuild => {
                vec!["up", "--workspace-folder", folder, "--remove-existing-container"]
            }
            Self::Shell => vec!["exec", "--workspace-folder", folder, "/bin/sh"],
            Self::Lifecycle => vec!["run-user-commands", "--workspace-folder", folder],
            Self::Status => {
                return Some(options.with_shell("docker").with_args([
                    "ps",
                    "--all",
                    "--filter",
                    &format!("label=devcontainer.local_folder={folder}"),
                ]))
            }
        };
        Some(options.with_shell("devcontainer").with_args(args))
    }
}

#[derive(Clone, Default)]
struct Dialog {
    discovery: Arc<OnceLock<Result<Option<PathBuf>, String>>>,
    trust: bool,
    rebuild: bool,
    last: Option<(Action, TerminalId)>,
}

impl Dialog {
    fn scan(&mut self, state: &VsrAppState, ctx: &Context, root: PathBuf, create: bool) {
        self.trust = false;
        self.rebuild = false;
        self.discovery = Arc::default();
        let reply = self.discovery.clone();
        let ctx = ctx.clone();
        state.runtime.spawn_blocking(move || {
            let _ = reply.set(config(&root, create).map_err(|e| e.to_string()));
            ctx.request_repaint();
        });
    }
}

pub(crate) fn shell(root: &Path) -> Option<TerminalSpawnOptions> {
    Action::Shell.options(root)
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    let root = state.active_root().cloned();
    let id = Id::new(("dev_container", &root));
    let mut dialog = ctx.data(|d| d.get_temp::<Dialog>(id)).unwrap_or_default();
    if std::mem::take(&mut state.overlay_focus_requested) {
        if let Some(path) = &root {
            dialog.scan(state, ctx, path.clone(), false);
        }
    }
    let mut action = None;
    let mut edit = None;
    let mut create = false;
    let modal = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 70.).clamp(170., 460.));
        ui.heading("Dev Containers");
        let Some(root) = &root else {
            ui.label("Open a local project folder first.");
            return ui.button("Close").clicked();
        };
        ui.label(root.display().to_string());
        ui.label("Requires the Dev Container CLI and Docker. Files stay local.");
        if state.container_shell.as_ref() == Some(root)
            && ui.button("Use local terminals again").clicked()
        {
            state.container_shell = None;
        }
        let mut busy = false;
        if let Some((last, terminal)) = dialog.last {
            if let Some(tab) = state.terminal_manager.get(terminal) {
                let status = match tab.session.exit_status() {
                    Some(exit) if exit.success() => "completed".to_string(),
                    Some(exit) => format!("failed (exit {})", exit.exit_code),
                    None => {
                        busy = matches!(last, Action::Up | Action::Rebuild | Action::Lifecycle);
                        ctx.request_repaint_after(std::time::Duration::from_secs(1));
                        "running".into()
                    }
                };
                ui.label(format!("{} — {status}. See the terminal for output.", last.title()));
            }
        }
        ui.separator();
        match dialog.discovery.get() {
            None => {
                ui.spinner();
            }
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            Some(Ok(None)) => {
                ui.label("Create .devcontainer/devcontainer.json with the Ubuntu base image.");
                create = ui.button("Create Configuration").clicked();
            }
            Some(Ok(Some(path))) => {
                if ui.link(path.display().to_string()).clicked() {
                    edit = Some(path.clone());
                }
                ui.label("Configuration and lifecycle scripts can execute code on this computer.");
                ui.checkbox(
                    &mut dialog.trust,
                    "I trust this project and its container configuration",
                );
                ui.add_enabled_ui(dialog.trust && !busy && root.to_str().is_some(), |ui| {
                    if state.container_shell.as_ref() != Some(root)
                        && ui.button("Use container for new terminals in this folder").clicked()
                    {
                        state.container_shell = Some(root.clone());
                    }
                    ui.horizontal_wrapped(|ui| {
                        for item in [Action::Up, Action::Shell, Action::Status, Action::Lifecycle] {
                            if ui.button(item.title()).clicked() {
                                action = Some(item);
                            }
                        }
                    });
                    ui.checkbox(
                        &mut dialog.rebuild,
                        "Allow removal of the existing container and its unsaved data",
                    );
                    if ui
                        .add_enabled(dialog.rebuild, egui::Button::new(Action::Rebuild.title()))
                        .clicked()
                    {
                        action = Some(Action::Rebuild);
                    }
                });
            }
        }
        ui.button("Close").clicked()
    });
    let close = modal.should_close() || modal.inner;
    let mut dismiss = close;
    if !close {
        if let Some(root) = root {
            if create {
                dialog.scan(state, ctx, root.clone(), true);
            }
            if let Some(path) = edit {
                state.open_file(&path);
                dismiss = true;
            }
            if let Some(item) = action {
                if let Some(opts) = item.options(&root) {
                    let old = state.terminal_manager.active_id();
                    state.start_terminal(opts, Some(format!("Dev Containers: {}", item.title())));
                    if state.terminal_manager.active_id() != old {
                        dialog.last = state.terminal_manager.active_id().map(|id| (item, id));
                        dismiss = true;
                    }
                }
            }
        }
    }
    if dismiss {
        dialog.trust = false;
        dialog.rebuild = false;
        state.overlay = Overlay::None;
    }
    ctx.data_mut(|d| d.insert_temp(id, dialog));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_creation_is_explicit_and_never_replaces_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(config(root, false).unwrap(), None);
        assert!(!root.join(".devcontainer").exists());
        let path = config(root, true).unwrap().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), DEFAULT_CONFIG);
        fs::write(&path, "custom").unwrap();
        fs::write(root.join(".devcontainer.json"), "fallback").unwrap();
        assert_eq!(config(root, true).unwrap().unwrap(), path);
        assert_eq!(fs::read_to_string(&path).unwrap(), "custom");
        fs::remove_file(path).unwrap();
        assert_eq!(config(root, false).unwrap(), Some(root.join(".devcontainer.json")));
    }

    #[cfg(unix)]
    #[test]
    fn refuses_redirected_config_writes() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join(".devcontainer")).unwrap();
        assert!(config(root.path(), true).is_err());
        assert!(!outside.path().join("devcontainer.json").exists());
    }

    #[test]
    fn cli_actions_use_literal_workspace_and_opt_in_rebuild() {
        let dir = "/a folder; echo test";
        let root = Path::new(dir);
        let start = Action::Up.options(root).unwrap();
        assert_eq!(start.shell.as_deref(), Some("devcontainer"));
        assert_eq!(start.args, ["up", "--workspace-folder", dir]);
        assert_eq!(
            Action::Rebuild.options(root).unwrap().args,
            ["up", "--workspace-folder", dir, "--remove-existing-container"]
        );
        assert_eq!(
            Action::Shell.options(root).unwrap().args,
            ["exec", "--workspace-folder", dir, "/bin/sh"]
        );
        assert_eq!(
            Action::Lifecycle.options(root).unwrap().args,
            ["run-user-commands", "--workspace-folder", dir]
        );
        assert_eq!(Action::Status.options(root).unwrap().shell.as_deref(), Some("docker"));
    }
}
