//! A one-time inspection, then a separate request for a bounded log window.
//! Never read the environment, health-check output or daemon error text.
mod logs;
#[cfg(test)]
mod tests;

use super::{commands, inventory, ports, Config, Dialog, Intent, Reply};
use crate::state::{Overlay, VsrAppState};
use chrono::{DateTime, FixedOffset};
use egui::{Context, Ui};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    sync::Weak,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

// Docker CLI evaluates .Id against raw JSON with missingkey=error. A container
// without a health check omits Health entirely, so look it up with index.
const FORMAT: &str = r#"{"id":{{json .Id}},"folder":{{json (index .Config.Labels "devcontainer.local_folder")}},"config":{{json (index .Config.Labels "devcontainer.config_file")}},"state":{{json .State.Status}},"pid":{{json .State.Pid}},"started":{{json .State.StartedAt}},"finished":{{json .State.FinishedAt}},"exit":{{json .State.ExitCode}},"oom":{{json .State.OOMKilled}},"health":{{with index .State "Health"}}{{json .Status}}{{else}}"none"{{end}},"error":{{if .State.Error}}true{{else}}false{{end}},"restarts":{{json .RestartCount}}}"#;
const TTL: Duration = Duration::from_secs(60);
const MAX_BYTES: usize = 16 * 1024;
const STALE: &str = "Startup check expired or the selection changed. Refresh and check again.";
const INVALID: &str = "Could not verify the selected container and its two project labels.";

pub(super) enum Step {
    Inspect,
    Logs,
    Earlier,
}

#[derive(Clone, PartialEq, Eq)]
struct Target {
    root: PathBuf,
    config: Config,
    id: String,
    listed: String,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Inspection {
    id: String,
    folder: String,
    config: String,
    state: String,
    pid: u64,
    started: String,
    finished: String,
    exit: i32,
    oom: bool,
    health: String,
    error: bool,
    restarts: u64,
}

#[derive(PartialEq, Eq)]
struct Snapshot {
    endpoint: String,
    socket: (u64, u64),
    info: Inspection,
}

pub(super) struct Panel {
    target: Target,
    session: Weak<()>,
    snapshot: Snapshot,
    checked: Instant,
    logs: Option<Result<Vec<String>, &'static str>>,
}

fn timestamp(value: &str) -> Option<DateTime<FixedOffset>> {
    if !(20..=30).contains(&value.len()) || !value.ends_with('Z') || value.as_bytes()[10] != b'T' {
        return None;
    }
    DateTime::parse_from_rfc3339(value).ok()
}

impl Inspection {
    fn started(&self) -> bool {
        timestamp(&self.started).is_some_and(|t| t.timestamp() > 0)
    }

    fn can_read(&self) -> bool {
        self.started() && matches!(self.state.as_str(), "running" | "exited" | "dead")
    }
}

impl Target {
    fn parse(&self, raw: &[u8]) -> Result<Inspection, String> {
        if raw.len() > MAX_BYTES {
            return Err(INVALID.into());
        }
        let info: Inspection = serde_json::from_slice(raw).map_err(|_| INVALID)?;
        let matches = |path: &Path, label: &str| {
            inventory::labels(path).iter().any(|p| p.to_str() == Some(label))
        };
        if !commands::valid_id(&self.id)
            || info.id != self.id
            || !matches(&self.root, &info.folder)
            || !matches(&self.config.path, &info.config)
            || timestamp(&info.started).is_none()
            || timestamp(&info.finished).is_none()
            || !matches!(info.health.as_str(), "none" | "starting" | "healthy" | "unhealthy")
        {
            return Err(INVALID.into());
        }
        let valid = match info.state.as_str() {
            "running" => info.pid > 0 && info.started(),
            "created" | "dead" | "exited" => info.pid == 0,
            _ => false,
        };
        if !valid || info.state != self.listed {
            return Err(STALE.into());
        }
        Ok(info)
    }

    async fn inspect(&self) -> Result<Snapshot, String> {
        ports::verify(&self.root, &self.config, None).await?;
        let docker = self.config.docker()?;
        let endpoint = ports::local_endpoint(docker).await?;
        let socket = ports::verify(&self.root, &self.config, Some(&endpoint)).await?;
        let mut command = ports::pinned(docker, &endpoint, &self.id)?;
        command.args(["inspect", "--format", FORMAT, &self.id]);
        let raw = inventory::capture_strict(command, MAX_BYTES as u64)
            .await
            .map_err(|_| "Docker could not verify startup. Refresh Dev Containers.")?;
        let info = self.parse(&raw)?;
        if ports::verify(&self.root, &self.config, Some(&endpoint)).await? != socket {
            return Err(STALE.into());
        }
        Ok(Snapshot { endpoint, socket, info })
    }
}

impl Panel {
    fn matches(&self, state: &VsrAppState, target: &Target) -> bool {
        self.target == *target && state.git.valid(&self.session) && self.checked.elapsed() < TTL
    }

    fn verify(&self, current: &Snapshot) -> Result<(), String> {
        if self.checked.elapsed() >= TTL
            || self.session.strong_count() == 0
            || self.snapshot != *current
            || !current.info.can_read()
        {
            return Err(STALE.into());
        }
        Ok(())
    }

    async fn fetch(&mut self, earlier: bool) -> Result<(), String> {
        self.logs = None;
        self.verify(&self.target.inspect().await?)?;
        let cmd = logs::command(self.target.config.docker()?, &self.snapshot, earlier)?;
        let result = match inventory::capture_logs(cmd, logs::LIMIT).await {
            Ok((out, err)) => logs::parse(&self.snapshot.info.started, earlier, &out, &err),
            Err(error) => Err(error),
        };
        self.verify(&self.target.inspect().await?)?;
        self.logs = Some(result);
        self.checked = Instant::now();
        Ok(())
    }

    fn show(&self, ui: &mut Ui) -> Option<Intent> {
        ui.ctx().request_repaint_after(TTL.saturating_sub(self.checked.elapsed()));
        let info = &self.snapshot.info;
        let mut intent = Some(Intent::None);
        ui.horizontal_wrapped(|ui| {
            ui.strong("Startup snapshot");
            if ui.button("Refresh State").clicked() {
                intent = Some(Intent::Startup(Step::Inspect));
            }
            if ui.button("Dismiss").clicked() {
                intent = None;
            }
        });
        ui.add(
            egui::Label::new(format!(
                "{} · {} · {} restarts",
                &info.id[..12],
                info.state,
                info.restarts
            ))
            .wrap(),
        )
        .on_hover_text(&info.id);
        if !info.started() {
            ui.label("No recorded start time. Logs are unavailable.");
        } else {
            ui.label(format!("Started  {}", info.started));
        }
        if info.state == "running" {
            ui.label(format!("PID {} · Health {}", info.pid, info.health));
        } else {
            if timestamp(&info.finished).is_some_and(|t| t.timestamp() > 0) {
                ui.label(format!("Finished  {}", info.finished));
            }
            if info.state != "created" {
                ui.label(format!(
                    "Exit code {} · OOM killed {} · Health {}",
                    info.exit,
                    if info.oom { "yes" } else { "no" },
                    info.health
                ));
            }
        }
        if info.error {
            ui.strong("Docker reported a startup or runtime error. Details are private.");
        }
        ui.weak("Local snapshot · hidden after 60 seconds.");
        if info.can_read() {
            ui.label("Logs may reveal secrets on screen. Show up to 80 lines since the recorded start. The editor does not save or send them.");
            let label =
                if self.logs.is_some() { "Refresh Recent Logs" } else { "Show Recent Logs" };
            if ui.button(label).clicked() {
                intent = Some(Intent::Startup(Step::Logs));
            }
            if let Some(result) = &self.logs {
                logs::show(ui, result);
                if result.is_ok() {
                    ui.weak("Docker can timestamp initial output before startup. Earlier lines may belong to a previous run.");
                    if ui.button("Include 1 Second Before Start").clicked() {
                        intent = Some(Intent::Startup(Step::Earlier));
                    }
                }
            }
        }
        intent
    }
}

impl Dialog {
    fn startup_target(&self, state: &VsrAppState, root: &Path) -> Result<Target, String> {
        let config = self.config.as_ref().ok_or(STALE)?;
        let id = self.selected.as_deref().ok_or(STALE)?;
        let entry =
            self.list.as_ref().and_then(|list| list.iter().find(|c| c.id == id)).ok_or(STALE)?;
        if !self.trust
            || self.confirm.is_some()
            || !commands::valid_id(id)
            || state.overlay != Overlay::Containers
            || state.should_quit
            || state.active_root().is_none_or(|path| path != root)
            || state.remote.is_mounted()
        {
            return Err(STALE.into());
        }
        if !matches!(entry.state.as_str(), "running" | "created" | "exited" | "dead") {
            return Err("Wait for a stable container state and refresh.".into());
        }
        if state.conflict_states.contains_key(&config.path)
            || state.tabs.iter().any(|t| t.is_dirty() && t.file_path() == Some(&config.path))
        {
            return Err("Save the configuration and reload Dev Containers.".into());
        }
        Ok(Target {
            root: root.to_owned(),
            config: config.clone(),
            id: id.into(),
            listed: entry.state.clone(),
        })
    }

    pub(super) fn startup_controls(
        &mut self,
        ui: &mut Ui,
        state: &VsrAppState,
        root: &Path,
    ) -> Intent {
        if self.job.is_some()
            || self.confirm.is_some()
            || self.selected.is_none()
            || self.list.is_none()
        {
            self.startup = None;
            return Intent::None;
        }
        let target = self.startup_target(state, root);
        if let Some(panel) = &self.startup {
            if target.as_ref().is_ok_and(|t| panel.matches(state, t)) {
                if let Some(intent) = panel.show(ui) {
                    return intent;
                }
                self.startup = None;
                return Intent::None;
            }
            self.startup = None;
            self.error = Some(STALE.into());
        }
        let response = ui.add_enabled(target.is_ok(), egui::Button::new("Check Startup"));
        if let Err(reason) = target {
            response.on_disabled_hover_text(reason);
        } else if response
            .on_hover_text("Inspect state, exit code, OOM and health without reading logs.")
            .clicked()
        {
            return Intent::Startup(Step::Inspect);
        }
        Intent::None
    }

    pub(super) fn inspect_startup(
        &mut self,
        state: &VsrAppState,
        ctx: &Context,
        root: &Path,
        step: Step,
    ) {
        if self.job.is_some() {
            return;
        }
        let previous = self.startup.take();
        let target = match self.startup_target(state, root) {
            Ok(target) => target,
            Err(reason) => {
                self.error = Some(reason);
                return;
            }
        };
        let approved = match step {
            Step::Inspect => None,
            Step::Logs | Step::Earlier => {
                let earlier = matches!(step, Step::Earlier);
                let Some(panel) = previous.filter(|p| {
                    p.matches(state, &target)
                        && p.snapshot.info.can_read()
                        && (!earlier || matches!(&p.logs, Some(Ok(_))))
                }) else {
                    self.error = Some(STALE.into());
                    return;
                };
                Some((panel, earlier))
            }
        };
        self.error = None;
        self.ports = None;
        self.git = None;
        self.language_review = None;
        let session = state.git.session();
        let (mut tx, rx) = oneshot::channel();
        self.job = Some(rx);
        let ctx = ctx.clone();
        state.runtime.spawn(async move {
            let work = async {
                let panel = if let Some((mut panel, earlier)) = approved {
                    panel.fetch(earlier).await?;
                    panel
                } else {
                    let snapshot = target.inspect().await?;
                    Box::new(Panel { target, session, snapshot, checked: Instant::now(), logs: None })
                };
                Ok(Reply::Startup(panel))
            };
            tokio::select! {
                biased;
                _ = tx.closed() => (),
                result = tokio::time::timeout(Duration::from_secs(15), work) => {
                    let reply = result.unwrap_or_else(|_| Err("Docker startup check timed out.".into()));
                    if tx.send(reply).is_ok() { ctx.request_repaint(); }
                }
            }
        });
    }

    pub(super) fn receive_startup(&mut self, state: &VsrAppState, root: &Path, panel: Box<Panel>) {
        if self.startup_target(state, root).is_ok_and(|target| panel.matches(state, &target)) {
            self.startup = Some(panel);
        } else {
            self.startup = None;
            self.error = Some(STALE.into());
        }
    }
}
