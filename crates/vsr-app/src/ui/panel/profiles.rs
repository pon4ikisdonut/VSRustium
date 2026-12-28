//! Explicit local shell selection. Opening the menu only inspects files.
use super::terminal::{self, Command};
use crate::state::{Overlay, VsrAppState};
use egui::{Response, Ui};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use vsr_core::NotificationLevel;
use vsr_terminal::TerminalSpawnOptions;

#[cfg(test)]
mod tests;

#[cfg(target_os = "macos")]
const PROFILES: &str = "terminal.integrated.profiles.osx";
#[cfg(windows)]
const PROFILES: &str = "terminal.integrated.profiles.windows";
#[cfg(not(any(windows, target_os = "macos")))]
const PROFILES: &str = "terminal.integrated.profiles.linux";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Profile {
    name: String,
    path: String,
    target: PathBuf,
    size: u64,
    modified: Option<std::time::SystemTime>,
    args: Vec<String>,
    cwd: Option<PathBuf>,
}

fn local(state: &VsrAppState) -> bool {
    state.container_shell.is_none() && !state.remote.is_mounted()
}

fn profile(state: &VsrAppState, name: &str, path: &Path, args: Vec<String>) -> Option<Profile> {
    let program = path.to_str()?;
    if !path.is_absolute()
        || program.len() > 4096
        || program.chars().any(char::is_control)
        || name.trim().is_empty()
        || name.len() > 96
        || name.chars().any(char::is_control)
        || args.len() > 32
        || args.iter().any(|a| a.len() > 2048 || a.contains('\0'))
    {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            || !path.extension().is_some_and(|s| s.eq_ignore_ascii_case("exe"))
            || program[2..].contains(':')
        {
            return None;
        }
    }
    let target = path.canonicalize().ok()?;
    let inside = |root: &PathBuf| path.starts_with(root) || target.starts_with(root);
    if state.workspace_root.as_ref().is_some_and(inside)
        || state.folders.iter().any(|(root, _)| inside(root))
    {
        return None;
    }
    let meta = target.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    Some(Profile {
        name: name.into(),
        // Keep the original absolute path: sh and bash can share a target
        // while using different startup behavior based on argv[0].
        path: program.into(),
        target,
        size: meta.len(),
        modified: meta.modified().ok(),
        args,
        cwd: state.active_root().cloned(),
    })
}

fn discover(state: &VsrAppState) -> Vec<Profile> {
    let mut profiles = Vec::new();
    if !local(state) {
        return profiles;
    }
    // Project scopes have an explicit allowlist. Only User settings can
    // provide these keys. Do not interpret command lines, PATH or variables.
    if let Some(shell) = state.settings.terminal_integrated_shell.as_deref() {
        profiles.extend(profile(state, "Configured Shell", Path::new(shell), Vec::new()));
    }
    if let Some(entries) = state.settings.extra.get(PROFILES).and_then(|v| v.as_object()) {
        for (name, value) in entries.iter().take(32) {
            let Some(obj) = value.as_object() else { continue };
            if obj.keys().any(|key| !matches!(key.as_str(), "path" | "args")) {
                continue;
            }
            let Some(path) = value["path"].as_str() else { continue };
            let args = match obj.get("args") {
                None => Vec::new(),
                Some(serde_json::Value::Array(a)) if a.len() <= 32 => {
                    let Some(args) = a
                        .iter()
                        .map(|arg| arg.as_str().filter(|s| s.len() <= 2048).map(str::to_owned))
                        .collect::<Option<Vec<_>>>()
                    else {
                        continue;
                    };
                    args
                }
                _ => continue,
            };
            profiles.extend(profile(state, name, Path::new(path), args));
        }
    }
    #[cfg(unix)]
    for (name, path) in
        [("Bash", "/bin/bash"), ("Zsh", "/bin/zsh"), ("sh", "/bin/sh"), ("Fish", "/usr/bin/fish")]
    {
        profiles.extend(profile(state, name, Path::new(path), Vec::new()));
    }
    #[cfg(windows)]
    for (name, root, relative) in [
        ("PowerShell 7", "ProgramFiles", r"PowerShell\7\pwsh.exe"),
        ("Windows PowerShell", "SystemRoot", r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        ("Command Prompt", "SystemRoot", r"System32\cmd.exe"),
        ("Git Bash", "ProgramFiles", r"Git\bin\bash.exe"),
    ] {
        if let Some(base) = std::env::var_os(root) {
            profiles.extend(profile(state, name, &PathBuf::from(base).join(relative), Vec::new()));
        }
    }
    profiles
}

pub(super) fn launch(state: &mut VsrAppState, choice: Profile) {
    if state.overlay != Overlay::None || !discover(state).contains(&choice) {
        state.toast(
            NotificationLevel::Warning,
            "Terminal profile or workspace changed. Choose a profile again.",
        );
        return;
    }
    let mut options =
        TerminalSpawnOptions::default().with_shell(choice.path).with_args(choice.args);
    if let Some(root) = choice.cwd {
        options = options.with_cwd(root);
    }
    state.start_terminal(options, Some(choice.name));
}

pub(super) fn menu(state: &VsrAppState, ui: &Ui, button: &Response, command: &mut Option<Command>) {
    let id = button.id.with("profiles");
    if button.clicked() {
        let profiles = Arc::new(discover(state));
        ui.data_mut(|d| d.insert_temp(id, profiles));
    }
    super::menu(ui, button, |ui| {
        ui.set_width(230.);
        ui.strong("New Terminal With Profile…");
        let choices = ui.data(|d| d.get_temp::<Arc<Vec<Profile>>>(id)).unwrap_or_default();
        egui::ScrollArea::vertical().max_height(142.).show(ui, |ui| {
            if !local(state) {
                ui.weak("Local profiles are unavailable in this workspace.");
            } else if choices.is_empty() {
                ui.weak("No local shells found.");
            } else {
                for choice in choices.iter() {
                    if ui
                        .selectable_label(false, &choice.name)
                        .on_hover_text(&choice.path)
                        .clicked()
                    {
                        *command = Some(Command::Profile(choice.clone()));
                    }
                }
            }
            ui.separator();
            if let Some(action) = terminal::list(state, ui) {
                *command = Some(action);
            }
        });
    });
    if !ui.memory(|m| m.is_popup_open(button.id.with("popup"))) {
        ui.data_mut(|d| d.remove::<Arc<Vec<Profile>>>(id));
    }
}
