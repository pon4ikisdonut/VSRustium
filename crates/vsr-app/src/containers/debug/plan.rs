//! No process is launched by resolving the workspace configuration. Only the
//! previously chosen Docker CLI can inspect the selected local container.
use super::{Config, Input, Mount, Route, VsrAppState};
use crate::containers::language::transport::{endpoint, Instance};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tokio::process::Command;
use vsr_lsp::{client::workspace::WorkspaceMap, DapLaunchConfig};
use vsr_workspace::FileSnapshot;

const CHANGED: &str =
    "The launch, source, Docker endpoint or container changed. Review the target again.";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    path: PathBuf,
    size: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn file(path: &Path) -> Result<Self, String> {
        let meta = fs::symlink_metadata(path).map_err(|_| CHANGED)?;
        if !meta.is_file() || path.canonicalize().ok().as_deref() != Some(path) {
            return Err(
                "Expected an existing regular file without links inside the project.".into()
            );
        }
        Ok(Self {
            path: path.to_owned(),
            size: meta.len(),
            modified: meta.modified().map_err(|_| CHANGED)?,
            #[cfg(unix)]
            identity: {
                use std::os::unix::fs::MetadataExt;
                (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
            },
        })
    }
}

#[cfg(unix)]
fn socket(endpoint: &str, root: &Path) -> Result<(u64, u64), String> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let path =
        Path::new(endpoint.strip_prefix("unix://").ok_or("A local Docker socket is required.")?);
    let path = path.canonicalize().map_err(|_| "Docker socket not found.")?;
    let meta = fs::metadata(&path).map_err(|_| "Cannot inspect the local Docker socket.")?;
    if path.starts_with(root) || !meta.file_type().is_socket() {
        return Err("Select a local Docker socket outside the workspace.".into());
    }
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn socket(_: &str, _: &Path) -> Result<(u64, u64), String> {
    Err("Dev Container debugging requires Linux.".into())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Local {
    pub mount: Mount,
    pub config: DapLaunchConfig,
    pub program: PathBuf,
    pub cwd: PathBuf,
    files: Vec<Stamp>,
    source: FileSnapshot,
}

impl Local {
    pub(super) fn resolve(input: &Input, config: &Config) -> Result<Self, String> {
        let route = &input.route;
        if Route::connect(&route.root, &route.id, config)? != *route {
            return Err(
                "The terminal binding, configuration or CLI changed. Reconnect in Dev Containers."
                    .into(),
            );
        }
        let mount = config.language.clone()?;
        let docker = route.docker.canonicalize().map_err(|_| "Docker CLI is missing.")?;
        if !route.docker.is_absolute()
            || docker.starts_with(&route.root)
            || route.docker.starts_with(&route.root)
        {
            return Err("Docker must be installed outside the mounted project.".into());
        }
        let mut files = vec![
            Stamp::file(&docker)?,
            Stamp::file(&route.config_path)?,
            Stamp::file(&route.root.join(".vscode/launch.json"))?,
        ];
        let owner = Arc::new(());
        let map = WorkspaceMap::new(&route.root, &mount.folder, Arc::downgrade(&owner))
            .map_err(|e| e.to_string())?;
        // Even a basename expansion must not accidentally select a different
        // file when the active editor is outside this bind or has become a link.
        let active = input.file.as_deref().filter(|path| map.outgoing_file(path).is_ok());
        let mut config = crate::launch::container_profile(
            &input.target,
            &(route.root.clone(), input.label.clone()),
            active,
            &mount.folder,
        )?;
        // Accept conventional ./script.py without resolving a parent traversal.
        for path in std::iter::once(&mut config.program).chain(config.cwd.iter_mut()) {
            if path.components().any(|c| c == Component::ParentDir) {
                return Err("Program and cwd cannot contain parent traversal.".into());
            }
            *path = path.components().collect();
        }
        if config.program.extension().is_none_or(|ext| ext != "py") {
            return Err(
                "Choose a Python launch with an existing .py program in the mounted project."
                    .into(),
            );
        }
        let program = map.outgoing_file(&config.program).map_err(|e| e.to_string())?;
        let cwd = map
            .outgoing_directory(config.cwd.as_deref().ok_or("Expected a local cwd.")?)
            .map_err(|e| e.to_string())?;
        files.push(Stamp::file(&config.program)?);
        // Use the same bounded hashing policy as an open editor, off the UI
        // thread. The watcher might not have delivered an external edit yet.
        let source = FileSnapshot::capture(&config.program).map_err(|_| CHANGED)?;
        Ok(Self { mount, config, program, cwd, files, source })
    }

    fn verify(&self, route: &Route) -> Result<(), String> {
        if route.docker.canonicalize().ok().as_ref() != Some(&self.files[0].path)
            || self.files.iter().any(|old| Stamp::file(&old.path).as_ref().ok() != Some(old))
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

fn unsaved(state: &VsrAppState, path: &Path) -> bool {
    state.conflict_states.contains_key(path)
        || state.tabs.iter().any(|tab| tab.file_path() == Some(path) && tab.is_dirty())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub input: Input,
    pub local: Local,
    pub endpoint: String,
    pub instance: Instance,
    pub(super) socket: (u64, u64),
}

impl Input {
    pub(super) async fn inspect(self, expected: Option<&Plan>) -> Result<Plan, String> {
        let input = self.clone();
        let local = tokio::task::spawn_blocking(move || {
            let config = Config::read(&input.route.root, false)
                .map_err(|e| e.to_string())?
                .ok_or("Missing devcontainer.json. Reconnect in Dev Containers.")?;
            Local::resolve(&input, &config)
        })
        .await
        .map_err(|e| e.to_string())??;
        if expected.is_some_and(|plan| plan.input != self || plan.local != local) {
            return Err(CHANGED.into());
        }
        let endpoint = endpoint(&self.route.docker).await?;
        let socket = socket(&endpoint, &self.route.root)?;
        if expected.is_some_and(|plan| plan.endpoint != endpoint || plan.socket != socket) {
            return Err(CHANGED.into());
        }
        let instance = self.route.inspect_mount(&endpoint, &local.mount).await?;
        let plan = Plan { input: self, local, endpoint, instance, socket };
        if expected.is_some_and(|old| old != &plan) {
            return Err(CHANGED.into());
        }
        Ok(plan)
    }
}

impl Plan {
    pub(super) fn command(&self) -> Result<Command, String> {
        let route = &self.input.route;
        let mut cmd = route.docker_command(&self.endpoint)?;
        cmd.args([
            "exec",
            "-i",
            "--user",
            &self.local.mount.user,
            "--workdir",
            &self.local.mount.folder,
            &route.id,
            "debugpy-adapter",
        ]);
        Ok(cmd)
    }

    pub(super) fn verify(&self, state: &VsrAppState) -> Result<(), String> {
        if !self.input.current(state)
            || socket(&self.endpoint, &self.input.route.root)? != self.socket
        {
            return Err(CHANGED.into());
        }
        self.local.verify(&self.input.route)?;
        if self.local.files.iter().any(|stamp| unsaved(state, &stamp.path)) {
            return Err("Save the program and both configurations and resolve file conflicts before debugging.".into());
        }
        if let Some(saved) = state.file_snapshots.get(&self.local.config.program) {
            let disk = self.local.source;
            if *saved != disk
                && (saved.size != disk.size
                    || disk.fnv1a_hash == 0
                    || saved.fnv1a_hash != disk.fnv1a_hash)
            {
                return Err("The open Python program differs from disk. Reload it or save your changes before debugging.".into());
            }
        }
        Ok(())
    }

    pub(super) fn start(self, state: &mut VsrAppState) -> Result<(), String> {
        self.verify(state)?;
        let route = &self.input.route;
        let owner = Arc::new(());
        let map = WorkspaceMap::new(&route.root, &self.local.mount.folder, Arc::downgrade(&owner))
            .map_err(|e| e.to_string())?;
        let label = format!("debugpy-adapter in Dev Container {}", &route.id[..12]);
        let points = state.prepare_debug_target(&self.local.config, &label, false);
        for path in points.keys() {
            if map.outgoing_file(path).is_err() || unsaved(state, path) {
                return Err("Save all breakpoint files and remove breakpoints outside the mounted project before starting.".into());
            }
        }
        // Collecting and validating breakpoints in closed files can take time.
        self.verify(state)?;
        state.dap_host.start_container(self.command()?, map, self.local.config, points)?;
        state.debug.container.running = Some((self.input.route, owner));
        Ok(())
    }
}
