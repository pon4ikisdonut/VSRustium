//! Inspect the selected container on a local Docker socket, then pin that same
//! socket and full ID for the whole stdio session. No tty or host shell.

use super::{Launch, Mount};
use crate::containers::{commands, inventory, Config, Route};
use serde::Deserialize;
use std::path::Path;
use std::sync::Weak;
use std::time::Duration;
use tokio::process::Command;
use vsr_lsp::{client::workspace::WorkspaceMap, default_server_for_language, LspClient};

// Never request a complete inspect dump: environment variables and unrelated labels
// can contain credentials. The mount check also excludes overlays below the root.
const INSPECT: &str = r#"{"id":{{json .Id}},"status":{{json .State.Status}},"os":{{json .Platform}},"started":{{json .State.StartedAt}},"pid":{{json .State.Pid}},"root":{{json (index .Config.Labels "devcontainer.local_folder")}},"config":{{json (index .Config.Labels "devcontainer.config_file")}},"mounts":[{{range $i, $m := .Mounts}}{{if $i}},{{end}}[{{json $m.Type}},{{json $m.Source}},{{json $m.Destination}}]{{end}}]}"#;

/// A restart can retain the container ID and labels.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(in crate::containers) struct Instance {
    pub started: String,
    pub pid: u64,
}

#[derive(Deserialize)]
struct Inspection {
    #[serde(flatten)]
    instance: Instance,
    id: String,
    status: String,
    os: String,
    root: String,
    config: String,
    mounts: Vec<[String; 3]>,
}

fn local_socket(endpoint: &str) -> Result<&str, String> {
    let path = endpoint.strip_prefix("unix://").unwrap_or_default();
    if !path.starts_with('/')
        || path.contains(char::is_control)
        || path[1..].split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err("Container tools require Docker on a local Unix socket.".into());
    }
    Ok(endpoint)
}

#[cfg(unix)]
pub(in crate::containers) fn socket(endpoint: &str, root: &Path) -> Result<(u64, u64), String> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let path =
        Path::new(endpoint.strip_prefix("unix://").ok_or("A local Docker socket is required.")?);
    if path.starts_with(root) {
        return Err("Select a local Docker socket outside the workspace.".into());
    }
    let path = path.canonicalize().map_err(|_| "Docker socket not found.")?;
    let meta =
        std::fs::symlink_metadata(&path).map_err(|_| "Cannot inspect the local Docker socket.")?;
    if path.starts_with(root) || !meta.file_type().is_socket() {
        return Err("Select a local Docker socket outside the workspace.".into());
    }
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
pub(in crate::containers) fn socket(_: &str, _: &Path) -> Result<(u64, u64), String> {
    Err("Dev Container tools require Linux.".into())
}

async fn query(command: Command) -> Result<Vec<u8>, String> {
    tokio::time::timeout(Duration::from_secs(10), inventory::capture(command))
        .await
        .map_err(|_| "Docker did not respond within 10 seconds.")?
        .map_err(|_| {
            "Docker could not verify the selected context or container. Refresh Dev Containers."
                .into()
        })
}

pub(in crate::containers) async fn endpoint(docker: &Path) -> Result<String, String> {
    let host = configured_host(docker).await?;
    local_socket(&host)?;
    Ok(host)
}

/// Read the context only. Each caller must restrict transports before use.
pub(in crate::containers) async fn configured_host(docker: &Path) -> Result<String, String> {
    if let Some(host) = std::env::var_os("DOCKER_HOST").filter(|v| !v.is_empty()) {
        if std::env::var_os("DOCKER_CONTEXT").is_some_and(|v| !v.is_empty()) {
            return Err(
                "Both DOCKER_CONTEXT and DOCKER_HOST are set. Select one local Docker endpoint."
                    .into(),
            );
        }
        return host.into_string().map_err(|_| "Invalid Docker endpoint".into());
    }
    let mut command = Command::new(docker);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command.args(["context", "inspect", "--format", r#"{{(index .Endpoints "docker").Host}}"#]);
    let output = query(command).await?;
    let text = std::str::from_utf8(&output).map_err(|_| "Invalid Docker endpoint")?;
    Ok(text.trim_end_matches(['\r', '\n']).to_owned())
}

impl Route {
    pub(in crate::containers) fn docker_command(&self, endpoint: &str) -> Result<Command, String> {
        if !commands::valid_id(&self.id) || !self.docker.is_absolute() {
            return Err("Invalid Docker executable or container ID.".into());
        }
        let mut command = Command::new(&self.docker);
        command.env_remove("DOCKER_HOST").env_remove("DOCKER_CONTEXT");
        command.args(["--host", local_socket(endpoint)?]);
        Ok(command)
    }

    pub(in crate::containers) async fn inspect_mount(
        &self,
        endpoint: &str,
        mount: &Mount,
    ) -> Result<Instance, String> {
        let mut inspect = self.docker_command(endpoint)?;
        inspect.args(["container", "inspect", "--format", INSPECT, &self.id]);
        self.check_mount(mount, &query(inspect).await?)
    }

    pub(in crate::containers) fn check_mount(
        &self,
        mount: &Mount,
        raw: &[u8],
    ) -> Result<Instance, String> {
        let info: Inspection =
            serde_json::from_slice(raw).map_err(|_| "Invalid Docker inspection response.")?;
        if !commands::valid_id(&info.id)
            || info.id != self.id
            || info.status != "running"
            || info.instance.pid == 0
            || info.instance.started.is_empty()
            || info.instance.started.contains(char::is_control)
            || info.os != "linux"
            || self.root.to_str() != Some(info.root.as_str())
            || self.config_path.to_str() != Some(info.config.as_str())
        {
            return Err("The running Linux container, folder label or configuration label changed. Reconnect and review the project.".into());
        }
        let target = Path::new(&mount.folder);
        let mut exact = false;
        for [kind, source, destination] in info.mounts {
            let path = Path::new(&destination);
            if !destination.starts_with('/')
                || destination.split('/').any(|s| matches!(s, "." | ".."))
            {
                return Err("Invalid Docker mount destination.".into());
            }
            if destination == mount.folder && !exact {
                if kind != "bind" || source != info.root {
                    return Err(format!(
                        "Docker must bind the open project itself at {}. Check the source and type in workspaceMount and rebuild.",
                        mount.folder
                    ));
                }
                exact = true;
            } else if path.starts_with(target) || target.starts_with(path) {
                return Err("The project mount is ambiguous or shadowed by another mount.".into());
            }
        }
        if !exact {
            return Err(format!(
                "No direct project bind at {}. If the CLI mounted a parent repository, set workspaceFolder and workspaceMount explicitly and rebuild.",
                mount.folder
            ));
        }
        Ok(info.instance)
    }
}

impl Launch {
    pub(super) fn command(&self, endpoint: &str) -> Result<Command, String> {
        let spec =
            default_server_for_language(self.language).ok_or("Unsupported server command")?;
        let mut command = self.route.docker_command(endpoint)?;
        command
            .args([
                "exec",
                "--interactive",
                "--user",
                &self.mount.user,
                "--workdir",
                &self.mount.folder,
                &self.route.id,
                spec.command,
            ])
            .args(spec.args);
        Ok(command)
    }

    async fn verify(&self, session: &Weak<()>) -> Result<WorkspaceMap, String> {
        let plan = self.clone();
        let session = session.clone();
        tokio::task::spawn_blocking(move || {
            let route = &plan.route;
            let config = Config::read(&route.root, false)
                .map_err(|e| e.to_string())?
                .ok_or("Missing devcontainer.json. Reconnect in Dev Containers.")?;
            if Route::connect(&route.root, &route.id, &config)? != *route
                || config.language? != plan.mount
            {
                return Err(
                    "Container configuration or CLI changed. Reconnect and review it again.".into(),
                );
            }
            let map = WorkspaceMap::new(&route.root, &plan.mount.folder, session)
                .map_err(|e| e.to_string())?;
            if !map.contains(&plan.file)
                || !plan.file.is_file()
                || plan.file.canonicalize().ok().as_ref() != Some(&plan.file)
            {
                return Err(
                    "Select a regular UTF-8 source path without links inside the project.".into()
                );
            }
            Ok(map)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    /// A session that lost its route while Docker was answering cannot launch a server.
    pub(crate) async fn spawn(&self, session: &Weak<()>) -> Result<LspClient, String> {
        if !cfg!(target_os = "linux") || session.strong_count() == 0 {
            return Err("No active Linux container language session.".into());
        }
        self.verify(session).await?;
        let endpoint = endpoint(&self.route.docker).await?;
        let identity = socket(&endpoint, &self.route.root)?;
        self.route.inspect_mount(&endpoint, &self.mount).await?;
        let workspace = self.verify(session).await?;
        let command = self.command(&endpoint)?;
        if session.strong_count() == 0 {
            return Err("The language server request was cancelled.".into());
        }
        if socket(&endpoint, &self.route.root)? != identity {
            return Err("The Docker socket changed. Reconnect and review the container.".into());
        }
        LspClient::spawn_mapped(self.label(), command, workspace).map_err(|e| e.to_string())
    }
}
