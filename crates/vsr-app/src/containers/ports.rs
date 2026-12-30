//! Read-only snapshots of published ports. Never infer a localhost address
//! from an all-interface binding or contact the application behind a port.
#[cfg(test)]
mod tests;

use super::{commands, inventory, language::transport, Config, Dialog, Intent};
use crate::state::VsrAppState;
use egui::{Context, Ui};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::process::Command;

const FORMAT: &str = r#"{"id":{{json .Id}},"status":{{json .State.Status}},"started":{{json .State.StartedAt}},"pid":{{json .State.Pid}},"folder":{{json (index .Config.Labels "devcontainer.local_folder")}},"config":{{json (index .Config.Labels "devcontainer.config_file")}},"ports":{{json .NetworkSettings.Ports}}}"#;
const MAX_BYTES: usize = 64 * 1024;
const LIMIT: usize = 32;
const TTL: Duration = Duration::from_secs(60);
const INVALID: &str = "Invalid Docker port information. Refresh the container list.";
const CHANGED: &str = "Container or published ports changed. Refresh and check again.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    #[serde(rename = "HostIp")]
    ip: IpAddr,
    #[serde(rename = "HostPort")]
    port: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspection {
    id: String,
    status: String,
    started: String,
    pid: u64,
    folder: String,
    config: String,
    ports: BTreeMap<String, Option<Vec<Binding>>>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Port {
    container: u16,
    protocol: String,
    host: SocketAddr,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    root: PathBuf,
    config_hash: [u8; 32],
    id: String,
    endpoint: String,
    socket: (u64, u64),
    started: String,
    pid: u64,
    pub(super) rows: Vec<Port>,
}

fn number(text: &str) -> Result<u16, String> {
    if text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(INVALID.into());
    }
    text.parse().map_err(|_| INVALID.into())
}

fn parse(raw: &[u8], root: &Path, file: &Path, id: &str) -> Result<Inspection, String> {
    if raw.len() > MAX_BYTES {
        return Err("Docker port information exceeds 64 KiB.".into());
    }
    let info: Inspection = serde_json::from_slice(raw).map_err(|_| INVALID)?;
    let matches = |path: &Path, label: &str| {
        inventory::labels(path).iter().any(|p| p.to_str() == Some(label))
    };
    if !commands::valid_id(id)
        || info.id != id
        || info.status != "running"
        || info.pid == 0
        || info.started.is_empty()
        || info.started.len() > 64
        || info.started.contains(char::is_control)
        || !matches(root, &info.folder)
        || !matches(file, &info.config)
    {
        return Err("Expected the selected running container with matching folder and configuration labels. Refresh Dev Containers.".into());
    }
    Ok(info)
}

impl Inspection {
    fn rows(self) -> Result<Vec<Port>, String> {
        let mut rows = Vec::new();
        for (spec, bindings) in self.ports {
            // Merely exposing a port (null or empty bindings) does not publish it.
            let Some(bindings) = bindings else { continue };
            let (port, protocol) = spec.split_once('/').ok_or(INVALID)?;
            let container = number(port)?;
            if !matches!(protocol, "tcp" | "udp" | "sctp") {
                return Err(INVALID.into());
            }
            for binding in bindings {
                let host = SocketAddr::new(binding.ip, number(&binding.port)?);
                if rows.len() == LIMIT {
                    return Err(format!(
                        "More than {LIMIT} published bindings. No partial list shown."
                    ));
                }
                rows.push(Port { container, protocol: protocol.to_owned(), host });
            }
        }
        rows.sort_unstable();
        if rows.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(INVALID.into());
        }
        Ok(rows)
    }
}

#[cfg(windows)]
pub(super) async fn local_endpoint(docker: &Path) -> Result<String, String> {
    let endpoint = transport::configured_host(docker).await?;
    match endpoint.as_str() {
        "npipe:////./pipe/docker_engine"
        | "npipe:////./pipe/dockerDesktopLinuxEngine"
        | "npipe:////./pipe/dockerDesktopWindowsEngine" => Ok(endpoint),
        _ => Err("Select a local Docker Engine or Docker Desktop pipe.".into()),
    }
}

#[cfg(not(windows))]
pub(super) use transport::endpoint as local_endpoint;

pub(super) async fn verify(
    root: &Path,
    config: &Config,
    endpoint: Option<&str>,
) -> Result<(u64, u64), String> {
    let root = root.to_owned();
    let config = config.clone();
    let endpoint = endpoint.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        config.verify(&root)?;
        inventory::check_cli(config.docker()?, &root)?;
        if let Some(endpoint) = endpoint.filter(|_| cfg!(unix)) {
            return transport::socket(&endpoint, &root);
        }
        Ok((0, 0))
    })
    .await
    .map_err(|_| "Failed to verify Docker settings.")?
}

pub(super) fn pinned(docker: &Path, endpoint: &str, id: &str) -> Result<Command, String> {
    if !commands::valid_id(id) || !docker.is_absolute() {
        return Err("Invalid Docker executable or container ID.".into());
    }
    let mut cmd = Command::new(docker);
    cmd.env_remove("DOCKER_HOST").env_remove("DOCKER_CONTEXT").args([
        "--host",
        endpoint,
        "container",
    ]);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    Ok(cmd)
}

fn command(docker: &Path, endpoint: &str, id: &str) -> Result<Command, String> {
    let mut cmd = pinned(docker, endpoint, id)?;
    cmd.args(["inspect", "--format", FORMAT, id]);
    Ok(cmd)
}

pub(super) async fn inspect(root: &Path, config: &Config, id: &str) -> Result<Snapshot, String> {
    let query = async {
        verify(root, config, None).await?;
        let docker = config.docker()?;
        let endpoint = local_endpoint(docker).await?;
        let socket = verify(root, config, Some(&endpoint)).await?;
        let raw = inventory::capture_limited(command(docker, &endpoint, id)?, MAX_BYTES as u64)
            .await
            .map_err(|_| "Could not inspect published ports. Refresh Dev Containers.")?;
        let info = parse(&raw, root, &config.path, id)?;
        if verify(root, config, Some(&endpoint)).await? != socket {
            return Err(CHANGED.to_owned());
        }
        Ok(Snapshot {
            root: root.to_owned(),
            config_hash: config.hash,
            id: id.to_owned(),
            endpoint,
            socket,
            started: info.started.clone(),
            pid: info.pid,
            rows: info.rows()?,
        })
    };
    tokio::time::timeout(Duration::from_secs(10), query)
        .await
        .map_err(|_| "Timed out checking published ports.")?
}

pub(super) struct Report {
    snapshot: Snapshot,
    checked: Instant,
    copy: Option<usize>,
}

impl Snapshot {
    fn address(&self, index: usize) -> Option<SocketAddr> {
        self.rows.get(index).map(|p| p.host).filter(|addr| addr.ip().is_loopback())
    }

    fn checked(
        self,
        previous: Option<Box<Report>>,
        copy: Option<usize>,
    ) -> Result<Box<Report>, String> {
        if let Some(index) = copy {
            let previous = previous.ok_or(CHANGED)?;
            if previous.checked.elapsed() >= TTL
                || previous.snapshot != self
                || self.address(index).is_none()
            {
                return Err(CHANGED.into());
            }
        }
        Ok(Box::new(Report { snapshot: self, checked: Instant::now(), copy }))
    }
}

impl Report {
    pub(super) fn controls(report: &mut Option<Box<Self>>, ui: &mut Ui, selected: &str) -> Intent {
        if report.as_ref().is_some_and(|p| p.snapshot.id != selected || p.checked.elapsed() >= TTL)
        {
            *report = None;
        }
        let Some(report) = report else {
            return if ui.button("Check Published Ports").clicked() {
                Intent::Ports(None)
            } else {
                Intent::None
            };
        };
        ui.ctx().request_repaint_after(TTL.saturating_sub(report.checked.elapsed()));
        let mut intent = Intent::None;
        ui.horizontal_wrapped(|ui| {
            ui.strong("Published ports");
            if ui.button("Refresh Ports").clicked() {
                intent = Intent::Ports(None);
            }
        });
        if report.snapshot.rows.is_empty() {
            ui.weak("No ports published by this container.");
            return intent;
        }
        ui.weak("Host → container · 60 s snapshot. Copy rechecks loopback addresses.");
        for (i, row) in report.snapshot.rows.iter().enumerate() {
            ui.push_id(i, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(row.host.to_string()).monospace())
                            .wrap(),
                    );
                    ui.label(format!("→ {}/{}", row.container, row.protocol));
                    if row.host.ip().is_loopback() {
                        if ui
                            .small_button("Copy")
                            .on_hover_text("Recheck and copy the host address")
                            .clicked()
                        {
                            intent = Intent::Ports(Some(i));
                        }
                    } else if row.host.ip().is_unspecified() {
                        ui.weak("All interfaces");
                    }
                });
            });
        }
        intent
    }
}

impl Dialog {
    fn port_target(&self, state: &VsrAppState, root: &Path) -> Option<&str> {
        let id = self.selected.as_deref()?;
        let cfg = self.config.as_ref()?;
        (self.trust
            && self.confirm.is_none()
            && state.active_root().is_some_and(|path| path == root)
            && !state.tabs.iter().any(|tab| tab.is_dirty() && tab.file_path() == Some(&cfg.path))
            && self.list.as_ref()?.iter().any(|entry| entry.id == id && entry.state == "running"))
        .then_some(id)
    }

    pub(super) fn inspect_ports(
        &mut self,
        state: &VsrAppState,
        ctx: &Context,
        root: &Path,
        copy: Option<usize>,
    ) {
        if self.job.is_some() {
            return;
        }
        let previous = self.ports.take();
        let Some(id) = self.port_target(state, root).map(str::to_owned) else {
            self.error =
                Some("Save changes to the configuration and refresh Dev Containers.".into());
            return;
        };
        let Some(config) = self.config.clone() else { return };
        self.error = None;
        self.language_review = None;
        let (mut tx, rx) = tokio::sync::oneshot::channel();
        self.job = Some(rx);
        let root = root.to_owned();
        let ctx = ctx.clone();
        state.runtime.spawn(async move {
            let check = async {
                let snapshot = inspect(&root, &config, &id).await?;
                Ok(super::Reply::Ports(snapshot.checked(previous, copy)?))
            };
            tokio::select! {
                _ = tx.closed() => (),
                result = check => if tx.send(result).is_ok() { ctx.request_repaint(); },
            }
        });
    }

    pub(super) fn receive_ports(
        &mut self,
        state: &mut VsrAppState,
        ctx: &Context,
        mut report: Box<Report>,
    ) {
        if self.port_target(state, &report.snapshot.root) != Some(report.snapshot.id.as_str())
            || self.config.as_ref().is_none_or(|cfg| cfg.hash != report.snapshot.config_hash)
            || report.checked.elapsed() >= TTL
        {
            self.reset();
            return;
        }
        if let Some(index) = report.copy.take() {
            if let Some(address) = report.snapshot.address(index) {
                ctx.copy_text(address.to_string());
                state.toast(vsr_core::NotificationLevel::Info, format!("Copied {address}"));
            }
        }
        self.ports = Some(report);
    }
}
