//! Explicit project-scoped Dev Container operations. Workspace files stay on the host.
mod commands;
pub(crate) mod debug;
mod git_status;
mod inventory;
pub(crate) mod language;
#[cfg(all(test, target_os = "linux"))]
mod live;
mod ports;
mod startup;
mod tasks;
#[cfg(test)]
mod tests;

use crate::state::{Overlay, VsrAppState};
use commands::Cli;
use egui::{Context, Id, Ui};
use inventory::Container;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
pub(crate) use tasks::TaskFolder;
use tokio::sync::oneshot;
use vsr_core::NotificationLevel;
use vsr_terminal::{TerminalId, TerminalSpawnOptions};

const DEFAULT_CONFIG: &str = r#"{
  "name": "Development",
  "image": "mcr.microsoft.com/devcontainers/base:ubuntu"
}
"#;

fn redirected(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Includes junctions as well as symlinks.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn config(root: &Path, create: bool) -> io::Result<Option<PathBuf>> {
    let dir = root.join(".devcontainer");
    match fs::symlink_metadata(&dir) {
        Ok(meta) if !meta.is_dir() || redirected(&meta) => {
            return Err(io::Error::other("Expected a regular .devcontainer directory"))
        }
        Ok(_) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let nested = dir.join("devcontainer.json");
    for path in [&nested, &root.join(".devcontainer.json")] {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && !redirected(&meta) => return Ok(Some(path.clone())),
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct Config {
    path: PathBuf,
    hash: [u8; 32],
    docker: Option<PathBuf>,
    cli: Option<Cli>,
    language: Result<language::Mount, String>,
}

impl Config {
    fn read(root: &Path, create: bool) -> io::Result<Option<Self>> {
        let Some(path) = config(root, create)? else { return Ok(None) };
        let mut bytes = Vec::new();
        const LIMIT: u64 = 2 * 1024 * 1024;
        fs::File::open(&path)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(io::Error::other("Container configuration exceeds 2 MiB"));
        }
        Ok(Some(Self {
            path,
            hash: Sha256::digest(&bytes).into(),
            docker: commands::docker(),
            cli: Cli::discover(),
            language: language::Mount::parse(root, &bytes),
        }))
    }

    fn verify(&self, root: &Path) -> Result<(), String> {
        if Self::read(root, false).map_err(|e| e.to_string())?.as_ref() != Some(self) {
            return Err("The configuration or CLI path changed. Reload and review it again.".into());
        }
        Ok(())
    }

    fn docker(&self) -> Result<&Path, String> {
        self.docker.as_deref().ok_or_else(|| "Docker CLI not found on PATH".into())
    }
}

/// A chosen route never silently falls back to a host shell or another container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    pub root: PathBuf,
    pub id: String,
    cli: Cli,
    docker: PathBuf,
    config_path: PathBuf,
    config_hash: [u8; 32],
}

impl Route {
    fn connect(root: &Path, id: &str, config: &Config) -> Result<Self, String> {
        if !commands::valid_id(id) {
            return Err("Invalid Dev Container identity".into());
        }
        Ok(Self {
            root: root.to_owned(),
            id: id.to_owned(),
            docker: config.docker()?.to_owned(),
            cli: config.cli.clone().ok_or("Missing Dev Container CLI")?,
            config_path: config.path.clone(),
            config_hash: config.hash,
        })
    }

    pub(crate) fn shell(&self) -> Result<TerminalSpawnOptions, String> {
        commands::terminal(Action::Shell, &self.root, &self.docker, Some(&self.cli), Some(&self.id))
    }
}

#[cfg(test)]
pub(crate) fn fixture_route(root: &Path) -> Route {
    Route {
        root: root.to_owned(),
        id: "a".repeat(64),
        cli: Cli { program: "node".into(), script: Some("CLI with spaces/devcontainer.js".into()) },
        docker: "Docker with spaces/docker".into(),
        config_path: root.join(".devcontainer/devcontainer.json"),
        config_hash: [0; 32],
    }
}

/// Build argv against real absolute files without invoking any CLI.
#[cfg(test)]
pub(crate) fn fixture_runner_route(base: &tempfile::TempDir, name: &str) -> Route {
    let root = base.path().join(name);
    fs::create_dir(&root).unwrap();
    let mut route = fixture_route(&root);
    let script = base.path().join("CLI with spaces/devcontainer.js");
    fs::create_dir(script.parent().unwrap()).unwrap();
    fs::write(&script, b"fixture only").unwrap();
    route.cli = Cli { program: std::env::current_exe().unwrap(), script: Some(script) };
    route.docker = route.cli.program.clone();
    route
}

/// Only used after Test Explorer's independent trust and container opt-in.
pub(crate) fn exec(
    root: &Path,
    route: Option<&Route>,
    program: &str,
) -> std::io::Result<tokio::process::Command> {
    commands::command(root, route, program)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Up,
    Rebuild,
    Shell,
    Lifecycle,
    Route,
    Start,
    Stop,
}
impl Action {
    fn title(self) -> &'static str {
        match self {
            Self::Up => "Start Container",
            Self::Rebuild => "Rebuild Container",
            Self::Shell => "Open Container Terminal",
            Self::Lifecycle => "Run Lifecycle Commands",
            Self::Route => "Use for New Terminals",
            Self::Start => "Start Existing Container",
            Self::Stop => "Stop Container",
        }
    }
    fn allowed(self, list: &[Container], selected: Option<&str>) -> bool {
        if self == Self::Up {
            return list.is_empty();
        }
        let Some(entry) = list.iter().find(|c| Some(c.id.as_str()) == selected) else {
            return false;
        };
        let stopped = matches!(entry.state.as_str(), "exited" | "created");
        let running = entry.state == "running";
        match self {
            Self::Rebuild => list.len() == 1 && (stopped || running),
            Self::Start => stopped,
            _ => running,
        }
    }
}

enum Reply {
    Config(Option<Config>),
    Listed(Vec<Container>, Option<Action>),
    Ports(Box<ports::Report>),
    Startup(Box<startup::Panel>),
    Git(Box<git_status::Panel>),
}
type ResultRx = oneshot::Receiver<Result<Reply, String>>;

#[derive(Default)]
struct Dialog {
    config: Option<Config>,
    job: Option<ResultRx>,
    trust: bool,
    list: Option<Vec<Container>>,
    ports: Option<Box<ports::Report>>,
    startup: Option<Box<startup::Panel>>,
    git: Option<Box<git_status::Panel>>,
    selected: Option<String>,
    confirm: Option<Action>,
    language_review: Option<language::Launch>,
    error: Option<String>,
    last: Option<(Action, TerminalId)>,
}

impl Dialog {
    fn reset(&mut self) {
        self.startup = None;
        self.git = None;
        self.language_review = None;
        self.trust = false;
        self.job = None;
        self.list = None;
        self.ports = None;
        self.confirm = None;
        self.error = None;
    }

    fn scan(&mut self, state: &VsrAppState, ctx: &Context, root: PathBuf, create: bool) {
        self.reset();
        self.config = None;
        let (tx, rx) = oneshot::channel();
        self.job = Some(rx);
        let ctx = ctx.clone();
        state.runtime.spawn_blocking(move || {
            let result = Config::read(&root, create).map(Reply::Config).map_err(|e| e.to_string());
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    fn inspect(&mut self, state: &VsrAppState, ctx: &Context, root: &Path, action: Option<Action>) {
        if !self.trust || self.job.is_some() {
            return;
        }
        let Some(config) = self.config.clone() else {
            return;
        };
        self.confirm = None;
        self.ports = None;
        self.startup = None;
        self.git = None;
        self.language_review = None;
        self.error = None;
        let (mut tx, rx) = oneshot::channel();
        self.job = Some(rx);
        let root = root.to_owned();
        let ctx = ctx.clone();
        state.runtime.spawn(async move {
            let check = async {
                let list = inventory::list(config.docker()?, &root, &config.path).await?;
                tokio::task::spawn_blocking(move || config.verify(&root))
                    .await
                    .map_err(|e| e.to_string())??;
                Ok(Reply::Listed(list, action))
            };
            tokio::select! {
                _ = tx.closed() => (),
                result = check => if tx.send(result).is_ok() {ctx.request_repaint();},
            }
        });
    }

    fn set_list(&mut self, list: Vec<Container>, preferred: Option<&Route>) {
        if self.selected.is_none() {
            self.selected = preferred.map(|r| r.id.clone()).or_else(|| {
                if list.len() == 1 {
                    Some(list[0].id.clone())
                } else {
                    None
                }
            });
        }
        if self.selected.as_ref().is_some_and(|id| !list.iter().any(|c| c.id == *id)) {
            self.error = Some(
                "The previous container is no longer available. Review the refreshed list.".into(),
            );
            self.selected = None;
        }
        self.ports = None;
        self.startup = None;
        self.git = None;
        self.list = Some(list);
    }

    // Consume a result only after the current frame's close and trust controls.
    // Dropping the receiver invalidates a late reply even for the same folder.
    fn poll(&mut self, state: &mut VsrAppState, ctx: &Context, root: &Path) -> bool {
        let Some(rx) = self.job.as_mut() else { return false };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return false,
            Err(oneshot::error::TryRecvError::Closed) => Err("Container worker stopped".into()),
        };
        self.job = None;
        match result {
            Err(error) => {
                self.reset();
                self.error = Some(error);
            }
            Ok(Reply::Config(config)) => self.config = config,
            Ok(Reply::Ports(report)) => self.receive_ports(state, ctx, report),
            Ok(Reply::Startup(panel)) => self.receive_startup(state, root, panel),
            Ok(Reply::Git(panel)) => self.receive_git(state, root, panel),
            Ok(Reply::Listed(list, action))
                if self.trust && state.active_root().is_some_and(|r| r == root) =>
            {
                // Never retarget a user action to the new default after a refresh.
                let allowed = action.is_some_and(|a| a.allowed(&list, self.selected.as_deref()));
                self.set_list(list, state.container_shell.as_ref().filter(|r| r.root == root));
                if let Some(action) = action {
                    if !allowed {
                        self.error =
                            Some("Container selection or state changed. Review it again.".into());
                    } else {
                        match self.apply(state, root, action) {
                            Ok(()) => return true,
                            Err(error) => self.error = Some(error),
                        }
                    }
                }
            }
            _ => self.reset(),
        }
        false
    }

    fn apply(
        &mut self,
        state: &mut VsrAppState,
        root: &Path,
        action: Action,
    ) -> Result<(), String> {
        let config = self.config.as_ref().ok_or("Missing container configuration")?;
        let docker = config.docker()?;
        if action == Action::Route {
            let id = self.selected.clone().ok_or("Select a container")?;
            let route = Route::connect(root, &id, config)?;
            if state.container_shell.as_ref() != Some(&route) {
                state.stop_container_debug();
                state.stop_container_language();
            }
            state.container_shell = Some(route);
            state.toast(
                NotificationLevel::Info,
                format!("New terminals in this folder use container {}", &id[..12]),
            );
            return Ok(());
        }
        let opts = commands::terminal(
            action,
            root,
            docker,
            config.cli.as_ref(),
            self.selected.as_deref(),
        )?;
        let old = state.terminal_manager.active_id();
        state.start_terminal(opts, Some(format!("Dev Containers: {}", action.title())));
        let id = state
            .terminal_manager
            .active_id()
            .filter(|id| Some(*id) != old)
            .ok_or("Could not start the terminal. Check the CLI and try again.")?;
        self.last = Some((action, id));
        if matches!(action, Action::Stop | Action::Rebuild)
            && state
                .container_shell
                .as_ref()
                .is_some_and(|r| r.root == root && Some(&r.id) == self.selected.as_ref())
        {
            state.stop_container_debug();
            state.stop_container_language();
        }
        if action == Action::Rebuild {
            self.selected = None;
        }
        Ok(())
    }

    fn busy(&self, state: &VsrAppState, ui: &mut Ui) -> bool {
        let Some((action, id)) = self.last else {
            return false;
        };
        let Some(tab) = state.terminal_manager.get(id) else {
            return false;
        };
        let status = tab.session.exit_status();
        let text = match &status {
            Some(exit) if exit.success() => "completed".into(),
            Some(exit) => format!("failed (exit {})", exit.exit_code),
            None => "running".into(),
        };
        ui.weak(format!("{} — {text}. See the terminal for output.", action.title()));
        let busy = status.is_none() && action != Action::Shell;
        if busy {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        }
        busy
    }
}

enum Intent {
    None,
    Close,
    Create,
    Edit(PathBuf),
    Reload,
    Refresh,
    Ports(Option<usize>),
    Startup(startup::Step),
    Git(git_status::Step),
    Local,
    HostLanguage,
    Language(Box<language::Launch>),
    Run(Action),
}

impl Dialog {
    fn controls(&mut self, ui: &mut Ui, state: &VsrAppState, root: &Path) -> Intent {
        let mut intent = Intent::None;
        let route = state.container_shell.as_ref().filter(|r| r.root == root);
        let path =
            crate::ui::review::text(&commands::native(root).display().to_string()).into_owned();
        ui.add(egui::Label::new(&path).truncate()).on_hover_text(&path);
        if self.language_status(ui, state, root) {
            return Intent::HostLanguage;
        }
        if let Some(route) = route {
            ui.horizontal_wrapped(|ui| {
                ui.weak(format!("New terminals → {}", &route.id[..12]));
                if ui.button("Use Local Terminals").clicked() {
                    intent = Intent::Local;
                }
            });
            ui.weak("Run Task and Test Explorer have separate controls to use this container.");
        }
        let busy = self.busy(state, ui);
        ui.separator();
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if self.job.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if self.config.is_none() {
                    "Reading configuration…"
                } else {
                    "Checking container status…"
                });
            });
        }
        let Some(config) = self.config.as_ref() else {
            if self.job.is_none() {
                if self.error.is_some() {
                    if ui.button("Reload").clicked() {
                        return Intent::Reload;
                    }
                } else {
                    ui.label("Create .devcontainer/devcontainer.json with the Ubuntu base image.");
                    if ui.button("Create Configuration").clicked() {
                        return Intent::Create;
                    }
                }
            }
            return intent;
        };
        let cli_available = config.cli.is_some();
        let docker_available = config.docker.is_some();
        ui.horizontal_wrapped(|ui| {
            let label =
                config.path.strip_prefix(root).unwrap_or(&config.path).display().to_string();
            if ui.link(label).on_hover_text("Review the configuration in the editor").clicked() {
                intent = Intent::Edit(config.path.clone());
            }
            if ui.button("Reload").clicked() {
                intent = Intent::Reload;
            }
        });
        if !cli_available {
            ui.label("Install @devcontainers/cli on PATH to build a container or open a shell.");
        }
        if !docker_available {
            ui.label("Docker CLI not found. Add Docker to PATH and reload.");
            return intent;
        }
        ui.label("Files stay local. Container configuration and lifecycle scripts can run code on this computer.");
        if ui.checkbox(&mut self.trust, "I trust this folder and its configuration").changed() {
            if self.trust {
                return Intent::Refresh;
            }
            self.reset();
            return Intent::None;
        }
        if !self.trust || !matches!(intent, Intent::None) {
            return intent;
        }
        ui.separator();
        let intent = self.choices(ui, route, cli_available, busy);
        if !busy && matches!(intent, Intent::None) {
            let startup = self.startup_controls(ui, state, root);
            if self.startup.is_some() || !matches!(startup, Intent::None) {
                self.git = None;
                self.language_review = None;
                return startup;
            }
            let git = self.git_controls(ui, state, root);
            if matches!(git, Intent::None) && self.git.is_none() {
                self.language_controls(ui, state, root)
            } else {
                self.language_review = None;
                git
            }
        } else {
            self.startup = None;
            self.git = None;
            self.language_review = None;
            intent
        }
    }

    fn choices(
        &mut self,
        ui: &mut Ui,
        route: Option<&Route>,
        cli_available: bool,
        busy: bool,
    ) -> Intent {
        let mut intent = Intent::None;
        ui.add_enabled_ui(!busy && self.job.is_none(), |ui| {
            ui.horizontal(|ui| {
                ui.strong("Project containers");
                if ui.button("Refresh").clicked() {
                    intent = Intent::Refresh;
                }
            });
            let Some(list) = self.list.as_ref() else {
                return;
            };
            if list.is_empty() {
                ui.weak("No container for this folder and configuration.");
                if ui.add_enabled(cli_available, egui::Button::new(Action::Up.title())).clicked() {
                    intent = Intent::Run(Action::Up);
                }
                return;
            }
            let selected = self.selected.as_deref().and_then(|id| list.iter().find(|c| c.id == id));
            egui::ComboBox::from_id_salt("project-container")
                .selected_text(
                    selected.map(Container::label).unwrap_or_else(|| "Select a container".into()),
                )
                .width(ui.available_width())
                .truncate()
                .show_ui(ui, |ui| {
                    for entry in list {
                        let chosen = self.selected.as_ref() == Some(&entry.id);
                        if ui
                            .selectable_label(chosen, entry.label())
                            .on_hover_text(&entry.id)
                            .clicked()
                        {
                            self.ports = None;
                            self.startup = None;
                            self.git = None;
                            self.selected = Some(entry.id.clone());
                            self.confirm = None;
                            self.language_review = None;
                            self.error = None;
                        }
                    }
                });
            let Some(entry) = list.iter().find(|c| Some(&c.id) == self.selected.as_ref()) else {
                return;
            };
            ui.label(format!("{} · {}", entry.image, entry.status));
            if let Some(action) = self.confirm {
                let warning = if action == Action::Stop {
                    "Stopping interrupts processes and open terminals. The container is kept."
                } else {
                    "Rebuilding removes the previous container. Unsaved data inside it may be lost."
                };
                ui.label(format!("{} — {}", entry.label(), warning));
                ui.horizontal_wrapped(|ui| {
                    if ui.button(format!("Confirm {}", action.title())).clicked() {
                        intent = Intent::Run(action);
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm = None;
                    }
                });
                return;
            }
            ui.horizontal_wrapped(|ui| {
                for action in [
                    Action::Shell,
                    Action::Start,
                    Action::Route,
                    Action::Lifecycle,
                    Action::Stop,
                    Action::Rebuild,
                ] {
                    if !action.allowed(list, Some(&entry.id))
                        || (action == Action::Route && route.is_some_and(|r| r.id == entry.id))
                        || (!cli_available && !matches!(action, Action::Start | Action::Stop))
                    {
                        continue;
                    }
                    if matches!(action, Action::Stop | Action::Rebuild) {
                        if ui.button(format!("{}…", action.title())).clicked() {
                            self.ports = None;
                            self.git = None;
                            self.confirm = Some(action);
                        }
                    } else if ui.button(action.title()).clicked() {
                        intent = Intent::Run(action);
                    }
                }
            });
            if entry.state == "running" && self.confirm.is_none() && matches!(intent, Intent::None)
            {
                intent = ports::Report::controls(&mut self.ports, ui, &entry.id);
            }
            if list.len() > 1 {
                ui.weak("Rebuild is disabled when multiple containers share this configuration.");
            }
            if entry.state == "running" && cli_available {
                ui.weak(
                    "Open a new container terminal to reconnect. Existing terminals are unchanged.",
                );
            } else if Action::Start.allowed(list, Some(&entry.id)) {
                ui.weak("Start this container, then reopen Dev Containers to connect.");
            } else if entry.state != "running" {
                ui.weak("The container is not ready. Check Docker and refresh.");
            }
        });
        intent
    }
}

// A different overlay may replace this one without passing through Close.
pub(crate) fn dismiss(ctx: &Context) {
    let active = Id::new("active-dev-container");
    let stored = ctx.data_mut(|d| {
        let id = d.get_temp::<Option<Id>>(active).flatten()?;
        d.remove::<Option<Id>>(active);
        d.get_temp::<Arc<Mutex<Dialog>>>(id)
    });
    if let Some(dialog) = stored {
        dialog.lock().unwrap_or_else(|e| e.into_inner()).reset();
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    let root = state.active_root().cloned();
    let id = Id::new(("dev_container", &root));
    // A folder switch must also drop pending copy requests for the old root.
    let previous = ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Option<Id>>(Id::new("active-dev-container")).replace(id)
    });
    let changed = previous.is_some_and(|old| old != id);
    if let Some(old) = previous.filter(|old| *old != id) {
        if let Some(dialog) = ctx.data(|d| d.get_temp::<Arc<Mutex<Dialog>>>(old)) {
            dialog.lock().unwrap_or_else(|e| e.into_inner()).reset();
        }
    }
    let stored = ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<Dialog>>>(id).clone());
    let mut dialog = stored.lock().unwrap_or_else(|e| e.into_inner());
    if std::mem::take(&mut state.overlay_focus_requested) || changed {
        if let Some(path) = &root {
            dialog.scan(state, ctx, path.clone(), false);
        }
    }
    let modal = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 72.).clamp(200., 516.));
        ui.set_max_height((ctx.screen_rect().height() - 48.).max(176.));
        ui.heading("Dev Containers");
        let intent = egui::ScrollArea::vertical()
            .id_salt("container-actions")
            .max_height((ctx.screen_rect().height() - 138.).max(112.))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if let Some(path) = &root {
                    dialog.controls(ui, state, path)
                } else {
                    ui.label("Open a local project folder first.");
                    Intent::None
                }
            })
            .inner;
        ui.separator();
        if ui.button("Close").clicked() {
            Intent::Close
        } else {
            intent
        }
    });
    let mut close = modal.should_close() || matches!(modal.inner, Intent::Close);
    if !close {
        if let Some(root) = root {
            match modal.inner {
                Intent::Local => {
                    // Closing also cancels a pending check for "Use for New Terminals".
                    state.stop_container_debug();
                    state.stop_container_language();
                    state.container_shell = None;
                    state.toast(NotificationLevel::Info, "New terminals use the local shell");
                    close = true;
                }
                Intent::HostLanguage => {
                    state.use_host_language(&root);
                    close = true;
                }
                Intent::Language(plan) => match state.start_container_language(*plan) {
                    Ok(()) => close = true,
                    Err(reason) => dialog.error = Some(reason),
                },
                Intent::Create | Intent::Reload => {
                    dialog.scan(state, ctx, root.clone(), matches!(modal.inner, Intent::Create))
                }
                Intent::Edit(path) => {
                    state.open_file(&path);
                    close = true;
                }
                Intent::Refresh => dialog.inspect(state, ctx, &root, None),
                Intent::Ports(copy) => dialog.inspect_ports(state, ctx, &root, copy),
                Intent::Startup(step) => dialog.inspect_startup(state, ctx, &root, step),
                Intent::Git(step) => dialog.inspect_git(state, ctx, &root, step),
                Intent::Run(action) => dialog.inspect(state, ctx, &root, Some(action)),
                _ => (),
            }
            if !close && dialog.job.is_some() {
                close = dialog.poll(state, ctx, &root);
                if dialog.job.is_none() {
                    ctx.request_repaint();
                }
            }
        }
    }
    if close {
        dialog.reset();
        state.overlay = Overlay::None;
    }
}
