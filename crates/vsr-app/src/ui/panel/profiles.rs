//! Explicit local shell selection. Opening the menu only inspects files.
use super::terminal::{self, Command};
use crate::state::{Overlay, VsrAppState};
use crate::ui::settings_view::{
    drafts,
    sync::{Snapshot, PROFILE_LIMIT},
};
use egui::{Response, Ui};
use serde_json::Value;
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

#[cfg(target_os = "macos")]
const DEFAULT_PROFILE: &str = "terminal.integrated.defaultProfile.osx";
#[cfg(windows)]
const DEFAULT_PROFILE: &str = "terminal.integrated.defaultProfile.windows";
#[cfg(not(any(windows, target_os = "macos")))]
const DEFAULT_PROFILE: &str = "terminal.integrated.defaultProfile.linux";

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
    // An explicit User declaration owns its name even when disabled, invalid
    // or beyond the supported list. Never silently run a namesake built-in.
    let entries = state.settings.extra.get(PROFILES).and_then(Value::as_object);
    let reserved = |name: &str| entries.is_some_and(|map| map.contains_key(name));
    if let Some(shell) = state
        .settings
        .terminal_integrated_shell
        .as_deref()
        .filter(|_| !reserved("Configured Shell"))
    {
        profiles.extend(profile(state, "Configured Shell", Path::new(shell), Vec::new()));
    }
    if let Some(entries) = entries {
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
        if !reserved(name) {
            profiles.extend(profile(state, name, Path::new(path), Vec::new()));
        }
    }
    #[cfg(windows)]
    for (name, root, relative) in [
        ("PowerShell 7", "ProgramFiles", r"PowerShell\7\pwsh.exe"),
        ("Windows PowerShell", "SystemRoot", r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        ("Command Prompt", "SystemRoot", r"System32\cmd.exe"),
        ("Git Bash", "ProgramFiles", r"Git\bin\bash.exe"),
    ] {
        if let Some(base) = std::env::var_os(root).filter(|_| !reserved(name)) {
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
    start(state, choice);
}

fn start(state: &mut VsrAppState, choice: Profile) {
    let mut options =
        TerminalSpawnOptions::default().with_shell(choice.path).with_args(choice.args);
    if let Some(root) = choice.cwd {
        options = options.with_cwd(root);
    }
    start_shell(state, options, Some(choice.name));
}

fn start_shell(state: &mut VsrAppState, mut opts: TerminalSpawnOptions, title: Option<String>) {
    // Neither a terminal's title nor its output establishes a local cwd.
    // Keep commands, SSH, container routes and arbitrary profile arguments out.
    if local(state) && opts.cwd.is_some() && opts.args.is_empty() {
        let shell = opts.shell.get_or_insert_with(vsr_terminal::default_shell);
        opts.local_file_links =
            Path::new(shell).file_stem().and_then(|s| s.to_str()).is_some_and(|s| {
                matches!(
                    s.to_ascii_lowercase().as_str(),
                    "sh" | "bash"
                        | "dash"
                        | "zsh"
                        | "ksh"
                        | "fish"
                        | "nu"
                        | "pwsh"
                        | "powershell"
                        | "cmd"
                )
            });
    }
    state.start_terminal(opts, title);
}

fn preference(state: &VsrAppState) -> Option<&Value> {
    state.settings.extra.get(DEFAULT_PROFILE).filter(|value| !value.is_null())
}

impl VsrAppState {
    /// The container route has already been checked. A named profile is an
    /// explicit choice: if it cannot be used, do not start a different shell.
    pub(crate) fn spawn_local_terminal(&mut self) {
        if let Some(value) = preference(self) {
            if !local(self) {
                self.toast(
                    NotificationLevel::Warning,
                    "Local terminal profiles are unavailable in this workspace.",
                );
                return;
            }
            let selected =
                value.as_str().and_then(|name| discover(self).into_iter().find(|p| p.name == name));
            if let Some(choice) = selected {
                start(self, choice);
            } else {
                self.toast(NotificationLevel::Error, format!(
                    "Default terminal profile is unavailable. Choose a profile in the terminal menu or check {DEFAULT_PROFILE} in User settings."
                ));
            }
            return;
        }
        let mut opts = TerminalSpawnOptions::default();
        if let Some(shell) =
            self.settings.terminal_integrated_shell.as_deref().filter(|s| !s.trim().is_empty())
        {
            opts = opts.with_shell(shell);
        }
        if let Some(root) = self.active_root() {
            opts = opts.with_cwd(root.clone());
        }
        start_shell(self, opts, None);
    }
}

struct Menu {
    profiles: Vec<Profile>,
    file: Result<Snapshot, String>,
}

pub(super) struct Change {
    ctx: egui::Context,
    file: Snapshot,
    choice: Option<Profile>,
}

impl Change {
    pub(super) fn apply(&self, state: &mut VsrAppState) {
        if !local(state)
            || state.overlay != Overlay::None
            || self.choice.as_ref().is_some_and(|p| !discover(state).contains(p))
        {
            state.toast(
                NotificationLevel::Warning,
                "Terminal profile or workspace changed. Open the menu again.",
            );
            return;
        }
        let name = self.choice.as_ref().map(|p| p.name.as_str());
        match drafts::set_terminal_profile(
            state,
            &self.ctx,
            &self.file,
            PROFILES,
            DEFAULT_PROFILE,
            name,
        ) {
            Ok(()) => state.toast(
                NotificationLevel::Info,
                format!("Default terminal: {}", default_label(state)),
            ),
            Err(error) => state.toast(
                NotificationLevel::Error,
                format!("Could not change the default terminal: {error}"),
            ),
        }
    }
}

fn default_label(state: &VsrAppState) -> &str {
    if let Some(value) = preference(state) {
        return value
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 96 && !s.chars().any(char::is_control))
            .unwrap_or("Invalid profile");
    }
    if state.settings.terminal_integrated_shell.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        "Configured Shell"
    } else {
        "System shell"
    }
}

impl Menu {
    fn change(&self, ui: &mut Ui, choice: Option<&Profile>, command: &mut Option<Command>) {
        let label = if choice.is_some() { "Set default" } else { "Reset" };
        let result = ui.add_enabled(self.file.is_ok(), egui::Button::new(label).small());
        match &self.file {
            Ok(file) => {
                let info =
                    choice.map_or("Use the configured shell or the system shell", |p| &p.path);
                if result.on_hover_text(info).clicked() {
                    *command = Some(Command::DefaultProfile(Box::new(Change {
                        ctx: ui.ctx().clone(),
                        file: file.clone(),
                        choice: choice.cloned(),
                    })));
                }
            }
            Err(error) => {
                result.on_disabled_hover_text(error);
            }
        }
    }
}

pub(super) fn menu(state: &VsrAppState, ui: &Ui, button: &Response, command: &mut Option<Command>) {
    let id = button.id.with("profiles");
    if button.clicked() {
        let choices = local(state).then(|| {
            Arc::new(Menu {
                profiles: discover(state),
                file: Snapshot::read(&state.paths.settings_path(), PROFILE_LIMIT)
                    .map(|(file, _)| file)
                    .map_err(|e| e.to_string()),
            })
        });
        ui.data_mut(|d| d.insert_temp(id, choices));
    }
    super::menu(ui, button, |ui| {
        ui.set_width(270.);
        ui.strong("New Terminal With Profile…");
        let choices =
            ui.data(|d| d.get_temp::<Option<Arc<Menu>>>(id)).flatten().filter(|_| local(state));
        if let Some(choices) = &choices {
            ui.horizontal(|ui| {
                if preference(state).is_some() {
                    choices.change(ui, None, command);
                }
                let label = format!("Default · {}", default_label(state));
                ui.add(egui::Label::new(&label).truncate()).on_hover_text(label);
            });
        }
        egui::ScrollArea::vertical().max_height(164.).show(ui, |ui| {
            if let Some(choices) = choices {
                if choices.profiles.is_empty() {
                    ui.weak("No local shells found.");
                }
                for choice in &choices.profiles {
                    ui.horizontal(|ui| {
                        let active =
                            preference(state).and_then(Value::as_str) == Some(&choice.name);
                        let button = egui::Button::new(&choice.name)
                            .frame(false)
                            .truncate()
                            .selected(active);
                        if ui.add_sized([168., 20.], button).on_hover_text(&choice.path).clicked() {
                            *command = Some(Command::Profile(choice.clone()));
                        }
                        if active {
                            ui.weak("Default");
                        } else {
                            choices.change(ui, Some(choice), command);
                        }
                    });
                }
            } else {
                ui.weak("Local profiles are unavailable in this workspace.");
            }
            ui.separator();
            if let Some(action) = terminal::list(state, ui) {
                *command = Some(action);
            }
        });
    });
    if !ui.memory(|m| m.is_popup_open(button.id.with("popup"))) {
        ui.data_mut(|d| d.remove::<Option<Arc<Menu>>>(id));
    }
}
