//! Folder and workspace launch configurations. Discovery never runs code.
//! F5 reviews the selected profile, then a single explicit approval can run it.

pub(crate) mod prelaunch;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};
use tokio::sync::oneshot;
use vsr_lsp::{DapLaunchConfig, DebugAdapterSpec, DEFAULT_DEBUG_ADAPTERS};

use crate::tasks::expand_variables;
use crate::VsrAppState;

const MAX_LAUNCH_BYTES: u64 = 1024 * 1024;
const PLATFORM: &str = if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "osx"
} else {
    "linux"
};
type Launch = (&'static DebugAdapterSpec, DapLaunchConfig);

pub(crate) enum Start {
    Manual,
    Pending,
    Approved(Launch),
}

#[derive(Debug)]
struct Resolved {
    launch: Launch,
    task: Option<prelaunch::Preview>,
}

// Environment overrides can change which code runs. Keep them visible before
// approval, with debug formatting so control characters cannot hide entries.
pub(crate) fn review_environment(ui: &mut egui::Ui, env: &[(String, String)]) {
    if !env.is_empty() {
        ui.strong(format!("Environment overrides ({})", env.len()));
        for (key, value) in env {
            ui.monospace(format!("{key:?} = {value:?}"));
        }
    }
}

// Identity is the file and unqualified name, never a UI label or list index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    path: Arc<PathBuf>,
    name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Selection {
    #[default]
    Automatic,
    Manual,
    Named(Target),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Project {
    folders: Vec<(PathBuf, String)>,
    workspace_file: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct Source {
    path: Arc<PathBuf>,
    folder: Option<usize>,
    names: Vec<String>,
    error: Option<String>,
}

impl Source {
    fn read(&mut self, budget: &mut u64) -> (Vec<Value>, String) {
        self.names.clear();
        self.error = None;
        match read_configs(&self.path, self.folder.is_none(), budget) {
            Ok((configs, text)) => {
                self.names = configs
                    .iter()
                    .filter_map(|config| config["name"].as_str().map(str::to_owned))
                    .collect();
                (configs, text)
            }
            Err(error) => {
                self.error = Some(format!("{}: {error}", self.path.display()));
                (Vec::new(), String::new())
            }
        }
    }
}

impl Project {
    fn discover(&self, cancelled: impl Fn() -> bool) -> Vec<Source> {
        let folders = self
            .folders
            .iter()
            .enumerate()
            .map(|(i, (root, _))| (Some(i), root.join(".vscode/launch.json")));
        let file = self.workspace_file.iter().map(|path| (None, path.clone()));
        let mut budget = 8 * MAX_LAUNCH_BYTES;
        let mut sources = Vec::new();
        for (folder, path) in folders.chain(file) {
            if cancelled() {
                break;
            }
            let mut source =
                Source { path: Arc::new(path), folder, names: Vec::new(), error: None };
            source.read(&mut budget);
            sources.push(source);
        }
        sources
    }

    fn suffix(&self, folder: Option<usize>) -> String {
        if self.folders.len() == 1 && self.workspace_file.is_none() {
            return String::new();
        }
        let Some(index) = folder else { return " (Workspace)".into() };
        let name = &self.folders[index].1;
        // Each profile copies its suffix. An oversized workspace alias must
        // not multiply by the number of short profiles in a launch file.
        if name.len() > 128 || name.contains(char::is_control) {
            return format!(" (Folder {})", index + 1);
        }
        if name == "Workspace" || self.folders.iter().filter(|(_, other)| other == name).count() > 1
        {
            format!(" ({name} · folder {})", index + 1)
        } else {
            format!(" ({name})")
        }
    }
}

#[derive(Clone, Debug)]
struct Review {
    target: Target,
    file: Option<PathBuf>,
    launch: Launch,
    task: Option<prelaunch::Preview>,
    approved: bool,
}

type Discovery = Arc<Mutex<oneshot::Receiver<Vec<Source>>>>;

#[derive(Debug, Clone, Default)]
pub(crate) struct LaunchProfiles {
    pub names: Vec<String>,
    pub selection: Selection,
    pub error: Option<String>,
    project: Arc<Project>,
    sources: Vec<Source>,
    pending: Option<Discovery>,
    review: Option<Review>,
}

impl VsrAppState {
    /// Reordering and Save As keep the same configurations. Rebind only the
    /// workspace file itself, never a similarly named profile in another root.
    /// Reloading still drops any review or approval tied to the old layout.
    pub(crate) fn reload_launch_after_workspace_edit(&mut self) {
        let profiles = &self.debug.launch;
        let mut selection = profiles.selection.clone();
        if let Selection::Named(target) = &mut selection {
            if profiles.project.workspace_file.as_ref() == Some(target.path.as_ref()) {
                if let Some(path) = &self.workspace_file {
                    target.path = Arc::new(path.clone());
                }
            }
        }
        self.reload_launch_profiles();
        self.debug.launch.selection = selection;
    }

    pub(crate) fn reload_launch_profiles(&mut self) {
        self.debug.container.cancel();
        let project = Arc::new(Project {
            folders: self.folders.clone(),
            workspace_file: self.workspace_file.clone(),
        });
        let profiles = &mut self.debug.launch;
        let selection = if profiles.project.workspace_file == project.workspace_file
            && profiles
                .project
                .folders
                .iter()
                .map(|p| &p.0)
                .eq(project.folders.iter().map(|p| &p.0))
        {
            profiles.selection.clone()
        } else {
            Selection::Automatic
        };
        *profiles = LaunchProfiles { project: project.clone(), selection, ..Default::default() };
        if project.folders.len() <= 1 && project.workspace_file.is_none() {
            // Keep the existing single-folder, immediate F5 path.
            profiles.install(project.discover(|| false));
            return;
        }
        let (tx, rx) = oneshot::channel();
        profiles.pending = Some(Arc::new(Mutex::new(rx)));
        let repaint = self.repaint_cb.clone();
        self.runtime.spawn_blocking(move || {
            let sources = project.discover(|| tx.is_closed());
            if tx.send(sources).is_ok() {
                if let Some(repaint) = repaint {
                    repaint();
                }
            }
        });
    }

    pub(crate) fn resolve_launch_profile(&mut self) -> Result<Start, String> {
        let file = self.active_doc().and_then(|doc| doc.path.clone());
        let profiles = &mut self.debug.launch;
        if profiles.project.folders != self.folders
            || profiles.project.workspace_file != self.workspace_file
        {
            self.reload_launch_profiles();
            return Err("Workspace changed. Select a configuration again.".into());
        }
        // The task owns its one-shot continuation. Never fall through to a
        // manual launch when approval is stale, consumed or still loading.
        if let Some(task) =
            profiles.review.take_if(|r| r.approved && r.task.is_some()).and_then(|r| r.task)
        {
            task.start(self)?;
            return Ok(Start::Pending);
        }
        let result = profiles.request(file.as_deref())?;
        if let Some(mut review) = profiles.review.take() {
            if let Some(task) = &mut review.task {
                task.prepare(self, &review.target, &review.launch)?;
            }
            self.debug.launch.review = Some(review);
            return Ok(Start::Pending);
        }
        Ok(result.map_or(Start::Manual, Start::Approved))
    }
}

impl LaunchProfiles {
    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }

    pub fn poll(&mut self) {
        if let Some(task) = self.review.as_mut().and_then(|r| r.task.as_mut()) {
            task.poll();
        }
        let Some(pending) = &self.pending else { return };
        let result = pending.lock().unwrap_or_else(|e| e.into_inner()).try_recv();
        match result {
            Ok(sources) => self.install(sources),
            Err(oneshot::error::TryRecvError::Empty) => {}
            Err(oneshot::error::TryRecvError::Closed) => {
                self.pending = None;
                self.error = Some("Could not load debug configurations".into());
            }
        }
    }

    fn install(&mut self, sources: Vec<Source>) {
        self.pending = None;
        self.sources = sources;
        self.refresh_names();
    }

    fn refresh_names(&mut self) {
        self.names.clear();
        self.error = None;
        for source in &self.sources {
            if self.error.is_none() {
                self.error.clone_from(&source.error);
            }
            if source.names.is_empty() {
                continue;
            }
            let suffix = self.project.suffix(source.folder);
            for name in &source.names {
                if self.selection == Selection::Automatic {
                    self.selection =
                        Selection::Named(Target { path: source.path.clone(), name: name.clone() });
                }
                self.names.push(format!("{name}{suffix}"));
            }
        }
    }

    pub fn choices(&self) -> impl Iterator<Item = (Selection, &str)> {
        self.sources
            .iter()
            .flat_map(|source| {
                source.names.iter().map(move |name| {
                    Selection::Named(Target { path: source.path.clone(), name: name.clone() })
                })
            })
            .zip(self.names.iter().map(String::as_str))
    }

    pub fn selected_name(&self) -> String {
        if self.loading() {
            return "Loading…".into();
        }
        let Selection::Named(target) = &self.selection else { return "Manual".into() };
        self.sources
            .iter()
            .find(|source| source.path == target.path && source.names.contains(&target.name))
            .map(|source| format!("{}{}", target.name, self.project.suffix(source.folder)))
            .unwrap_or_else(|| format!("{} (missing)", target.name))
    }

    pub fn reviewing(&self) -> bool {
        self.review.is_some()
    }

    pub fn review(&self) -> Option<(&Path, &DebugAdapterSpec, &DapLaunchConfig)> {
        self.review
            .as_ref()
            .map(|review| (review.target.path.as_path(), review.launch.0, &review.launch.1))
    }

    pub fn task_review(&self, ui: &mut egui::Ui) -> Option<bool> {
        self.review.as_ref()?.task.as_ref().map(|task| task.show(ui))
    }

    pub fn approve(&mut self) {
        if let Some(review) = &mut self.review {
            review.approved = true;
        }
    }

    pub fn cancel_review(&mut self) {
        self.review = None;
    }

    fn request(&mut self, file: Option<&Path>) -> Result<Option<Launch>, String> {
        let previous = self.review.take();
        self.poll();
        if self.loading() {
            return Err("Loading debug configurations. Try again when the list is ready.".into());
        }
        let Some(Resolved { launch, task }) = self.resolve(file)? else {
            if previous.is_some_and(|review| review.approved) {
                return Err("Launch selection changed. Review it again.".into());
            }
            return Ok(None);
        };
        let Selection::Named(target) = &self.selection else {
            return Err("Choose a configuration".into());
        };
        if let Some(old) = previous.filter(|review| review.approved) {
            if old.task.is_none()
                && task.is_none()
                && old.target == *target
                && old.file.as_deref() == file
                && old.launch == launch
            {
                return Ok(Some(launch));
            }
            return Err("Debug configuration or active file changed. Review it again.".into());
        }
        self.review = Some(Review {
            target: target.clone(),
            file: file.map(Path::to_owned),
            launch,
            task,
            approved: false,
        });
        Ok(None)
    }

    // Re-read just the selected source. Never fall back to a differently scoped
    // profile with an identical name if the selected entry has disappeared.
    fn resolve(&mut self, file: Option<&Path>) -> Result<Option<Resolved>, String> {
        if self.selection == Selection::Automatic
            && self.project.folders.len() == 1
            && self.project.workspace_file.is_none()
        {
            self.install(self.project.discover(|| false));
        }
        let target = match self.selection.clone() {
            Selection::Manual => return Ok(None),
            Selection::Automatic => return self.error.clone().map_or(Ok(None), Err),
            Selection::Named(target) => target,
        };
        let source = self
            .sources
            .iter_mut()
            .find(|source| source.path == target.path)
            .ok_or("Launch source is missing. Reload configurations.")?;
        let mut budget = MAX_LAUNCH_BYTES;
        let (configs, text) = source.read(&mut budget);
        let folder = source.folder;
        let error = source.error.clone();
        self.refresh_names();
        if let Some(error) = error {
            return Err(error);
        }
        let config = configs
            .iter()
            .find(|config| config["name"].as_str() == Some(&target.name))
            .ok_or_else(|| {
                format!(
                    "Launch configuration '{}' is missing. Select another configuration.",
                    target.name
                )
            })?;
        let folders = &self.project.folders;
        let (root, _) =
            folders.get(folder.unwrap_or(0)).ok_or("Open a folder to launch a program")?;
        let name = self.selected_name();
        let mut fields = platform_fields(config, PLATFORM)?;
        let task = fields
            .remove("preLaunchTask")
            .map(|value| prelaunch::Preview::new(value, folder, text))
            .transpose()?;
        let (spec, mut config) =
            resolve_fields(&fields, root, file, folders, folder.is_none(), None)
                .map_err(|error| format!("{name}: {error}"))?;
        config.name = name;
        Ok(Some(Resolved { launch: (spec, config), task }))
    }
}

fn read_configs(
    path: &Path,
    workspace: bool,
    budget: &mut u64,
) -> Result<(Vec<Value>, String), String> {
    if !workspace {
        let dir = path.parent().ok_or("Missing launch configuration directory")?;
        match dir.symlink_metadata() {
            Ok(meta) if !crate::file_access::regular(&meta, true) => {
                return Err("Expected a regular .vscode directory".into())
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(error.to_string())
            }
            _ => {}
        }
    }
    let file = match crate::file_access::open_regular(path) {
        Ok(file) => file,
        Err(error) if !workspace && error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Vec::new(), String::new()))
        }
        Err(error) => return Err(error.to_string()),
    };
    let size = file.metadata().map_err(|error| error.to_string())?.len();
    if size > MAX_LAUNCH_BYTES {
        return Err("Launch configuration exceeds 1 MiB".into());
    }
    let mut text = String::new();
    file.take(MAX_LAUNCH_BYTES + 1).read_to_string(&mut text).map_err(|error| error.to_string())?;
    let size = text.len() as u64;
    if size > MAX_LAUNCH_BYTES {
        return Err("Launch configuration exceeds 1 MiB".into());
    }
    *budget = budget.checked_sub(size).ok_or("Launch configurations exceed 8 MiB")?;
    let mut document = vsr_config::parse_jsonc_value(text.trim_start_matches('\u{feff}'))
        .map_err(|e| e.to_string())?;
    if workspace {
        let Some(launch) = document.get_mut("launch") else { return Ok((Vec::new(), text)) };
        document = launch.take();
    }
    let Some(Value::Array(configs)) = document.get_mut("configurations").map(Value::take) else {
        return Err("Expected a configurations array".into());
    };
    let mut names = std::collections::HashSet::new();
    for (index, config) in configs.iter().enumerate() {
        let name = config["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty() && !name.contains(char::is_control))
            .ok_or_else(|| format!("Configuration {} needs a name", index + 1))?;
        if !names.insert(name) {
            return Err(format!("Duplicate configuration name '{name}'"));
        }
    }
    Ok((configs, text))
}

pub(crate) fn adapter(id: &str) -> Result<&'static DebugAdapterSpec, String> {
    let id = match id {
        "python" | "debugpy-adapter" => "debugpy",
        "lldb" => "codelldb",
        "go" => "dlv",
        other => other,
    };
    let spec = DEFAULT_DEBUG_ADAPTERS
        .iter()
        .find(|spec| spec.id == id)
        .ok_or_else(|| format!("Unsupported debug adapter '{id}'"))?;
    if !spec.uses_stdio() {
        return Err(format!(
            "{} requires a TCP connection. This debugger supports stdio adapters.",
            spec.display_name
        ));
    }
    Ok(spec)
}

fn required<'a>(fields: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    fields
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("Expected a non-empty '{key}' string"))
}

// An OS layer may specialize the program and arguments but must never
// silently select a different adapter or launch a different kind of request.
fn platform_fields(value: &Value, platform: &str) -> Result<Map<String, Value>, String> {
    let mut fields = value.as_object().ok_or("Expected a launch configuration object")?.clone();
    for host in ["windows", "linux", "osx"] {
        let Some(layer) = fields.remove(host) else { continue };
        let Value::Object(layer) = layer else {
            return Err(format!("Expected an object for '{host}'"));
        };
        if layer.keys().any(|key| matches!(key.as_str(), "name" | "type" | "request")) {
            return Err(format!("'{host}' cannot override name, type or request"));
        }
        if host != platform {
            continue;
        }
        for (key, value) in layer {
            if key == "env" {
                let Value::Object(overrides) = value else {
                    return Err("Expected an object for 'env'".into());
                };
                let base = fields.entry(key).or_insert_with(|| Value::Object(Map::new()));
                base.as_object_mut().ok_or("Expected an object for 'env'")?.extend(overrides);
            } else {
                fields.insert(key, value);
            }
        }
    }
    Ok(fields)
}

/// The named source remains a host file. Expand data arguments one token at a
/// time using container paths, while program and cwd still require bind checks.
pub(crate) fn container_profile(
    target: &Target,
    folder: &(PathBuf, String),
    file: Option<&Path>,
    mount: &str,
) -> Result<DapLaunchConfig, String> {
    let path = folder.0.join(".vscode/launch.json");
    if target.path.as_ref() != &path || path.canonicalize().ok().as_ref() != Some(&path) {
        return Err("Select a regular .vscode/launch.json inside the mounted folder.".into());
    }
    let mut budget = MAX_LAUNCH_BYTES;
    let (configs, _) = read_configs(&path, false, &mut budget)?;
    let value = configs
        .iter()
        .find(|v| v["name"].as_str() == Some(&target.name))
        .ok_or("The selected launch configuration is missing. Reload and review it again.")?;
    let fields = platform_fields(value, PLATFORM)?;
    let (adapter, config) =
        resolve_fields(&fields, &folder.0, file, std::slice::from_ref(folder), false, Some(mount))?;
    if adapter.id != "debugpy" {
        return Err("Dev Container debugging supports Python launch configurations only.".into());
    }
    Ok(config)
}

fn resolve_fields(
    fields: &Map<String, Value>,
    root: &Path,
    file: Option<&Path>,
    folders: &[(PathBuf, String)],
    workspace_level: bool,
    mount: Option<&str>,
) -> Result<Launch, String> {
    let request = required(fields, "request")?;
    if request != "launch" {
        return Err(format!("Unsupported request '{request}'. Use 'launch'."));
    }
    let spec = adapter(required(fields, "type")?)?;
    for key in fields.keys() {
        if !matches!(
            key.as_str(),
            "name"
                | "type"
                | "request"
                | "program"
                | "cwd"
                | "args"
                | "env"
                | "stopOnEntry"
                | "console"
        ) {
            return Err(format!("Unsupported launch option '{key}'"));
        }
    }
    if fields.get("console").is_some_and(|console| console != "internalConsole") {
        return Err("Only 'internalConsole' is supported".to_owned());
    }
    let scoped = workspace_level && folders.len() > 1;
    let mut remaining = MAX_LAUNCH_BYTES as usize;
    let mut expand = |text: &str, container: Option<&str>| -> Result<String, String> {
        if scoped
            && [
                "${workspaceFolder}",
                "${workspaceRoot}",
                "${workspaceFolderBasename}",
                "${relativeFile}",
                "${relativeFileDirname}",
                "${cwd}",
            ]
            .iter()
            .any(|token| text.contains(token))
        {
            return Err("Use a named folder such as ${workspaceFolder:Client} in a workspace launch configuration".into());
        }
        let value = crate::tasks::variables::expand_for(text, root, file, folders, container)?;
        remaining =
            remaining.checked_sub(value.len()).ok_or("Expanded configuration exceeds 1 MiB")?;
        Ok(value)
    };
    let tool_root =
        |root: &Path| expand_variables("${workspaceFolder}", root, None, &[]).map(PathBuf::from);
    let base = tool_root(root)?;
    let path = |value: String| -> Result<PathBuf, String> {
        if value.trim().is_empty() {
            return Err("Empty launch path".to_owned());
        }
        if scoped && !Path::new(&value).is_absolute() {
            return Err(
                "Workspace launch paths need an absolute path or a named workspace folder".into()
            );
        }
        let path = base.join(value);
        if !path.is_absolute() {
            return Err("Expected an absolute UTF-8 launch path".to_owned());
        }
        Ok(path)
    };
    let program = path(expand(required(fields, "program")?, None)?)?;
    let cwd = match fields.get("cwd") {
        Some(_) => path(expand(required(fields, "cwd")?, None)?)?,
        None if scoped => folders
            .iter()
            .filter_map(|(folder, _)| tool_root(folder).ok())
            .find(|folder| program.starts_with(folder))
            .or_else(|| program.parent().map(Path::to_owned))
            .ok_or("Provide a working directory for this launch")?,
        None => base,
    };
    let mut args = Vec::new();
    if let Some(values) = fields.get("args") {
        for arg in values.as_array().ok_or("Expected an array of strings for 'args'")? {
            args.push(expand(arg.as_str().ok_or("Expected a string in 'args'")?, mount)?);
        }
    }
    let mut env = Vec::new();
    if let Some(values) = fields.get("env") {
        for (key, value) in values.as_object().ok_or("Expected an object for 'env'")? {
            if key.is_empty() || key.contains(['=', '\0']) || key.contains("${") {
                return Err("Invalid environment variable name".to_owned());
            }
            env.push((
                key.clone(),
                expand(value.as_str().ok_or("Expected a string in 'env'")?, mount)?,
            ));
        }
    }
    let stop_on_entry = match fields.get("stopOnEntry") {
        None => false,
        Some(value) => value.as_bool().ok_or("Expected a boolean for 'stopOnEntry'")?,
    };
    Ok((
        spec,
        DapLaunchConfig {
            name: required(fields, "name")?.to_owned(),
            program,
            args,
            cwd: Some(cwd),
            stop_on_entry,
            env,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn environment_overrides_are_visible_before_interaction() {
        let ctx = egui::Context::default();
        let env = vec![("PATH".into(), "tools".into()), ("LABEL".into(), "a\nb".into())];
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| review_environment(ui, &env));
        });
        for expected in [r#""PATH" = "tools""#, r#""LABEL" = "a\nb""#] {
            assert!(
                output.shapes.iter().any(|s| {
                    matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == expected)
                }),
                "Missing override: {expected}"
            );
        }
    }

    fn workspace(contents: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("workspace");
        std::fs::create_dir(root.path().join(".vscode")).expect("settings folder");
        std::fs::write(root.path().join(".vscode/launch.json"), contents).expect("launch settings");
        root
    }

    fn load_project(project: Project) -> LaunchProfiles {
        let sources = project.discover(|| false);
        let mut profiles = LaunchProfiles { project: Arc::new(project), ..Default::default() };
        profiles.install(sources);
        profiles
    }

    fn single(root: &Path) -> LaunchProfiles {
        load_project(Project {
            folders: vec![(root.to_owned(), "Root".into())],
            workspace_file: None,
        })
    }

    #[test]
    fn launch_read_enforces_per_file_and_aggregate_limits_on_utf8_bytes() {
        let mut text = r#"{"configurations":[{"name":"Δ"}]}"#.to_owned();
        text.push_str(&" ".repeat(MAX_LAUNCH_BYTES as usize - text.len()));
        let root = workspace(&text);
        let path = root.path().join(".vscode/launch.json");
        let mut budget = 8 * MAX_LAUNCH_BYTES;
        for remaining in (0..8).rev() {
            let (entries, loaded) = read_configs(&path, false, &mut budget).unwrap();
            assert_eq!(entries[0]["name"], "Δ");
            assert_eq!(loaded.len() as u64, MAX_LAUNCH_BYTES);
            assert_eq!(budget, remaining * MAX_LAUNCH_BYTES);
        }
        assert!(read_configs(&path, false, &mut budget).unwrap_err().contains("8 MiB"));
        assert_eq!(budget, 0);
        std::fs::write(&path, format!("{text} ")).unwrap();
        budget = 8 * MAX_LAUNCH_BYTES;
        for workspace in [false, true] {
            assert!(read_configs(&path, workspace, &mut budget).unwrap_err().contains("1 MiB"));
            assert_eq!(budget, 8 * MAX_LAUNCH_BYTES);
        }
    }

    #[cfg(windows)]
    #[test]
    fn launch_read_rejects_reparse_points_when_link_creation_is_available() {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let source = workspace(r#"{"configurations":[]}"#);
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(".vscode");
        let path = dir.join("launch.json");
        let mut budget = MAX_LAUNCH_BYTES;
        if let Err(e) = symlink_dir(source.path().join(".vscode"), &dir) {
            // Windows without developer mode may require SeCreateSymbolicLinkPrivilege.
            if e.raw_os_error() == Some(1314) {
                return;
            }
            panic!("Cannot create a test link: {e}");
        }
        assert!(read_configs(&path, false, &mut budget).is_err());
        std::fs::remove_dir(&dir).unwrap();
        std::fs::create_dir(&dir).unwrap();
        symlink_file(source.path().join(".vscode/launch.json"), &path).unwrap();
        for workspace in [false, true] {
            assert!(read_configs(&path, workspace, &mut budget).is_err());
        }
        assert_eq!(budget, MAX_LAUNCH_BYTES);
    }

    #[test]
    fn missing_launch_file_is_optional_only_for_folder_discovery() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join(".vscode/launch.json");
        let mut budget = MAX_LAUNCH_BYTES;
        assert_eq!(read_configs(&file, false, &mut budget).unwrap(), (Vec::new(), String::new()));
        assert!(read_configs(&file, true, &mut budget).is_err());
        assert_eq!(budget, MAX_LAUNCH_BYTES);
    }

    #[cfg(unix)]
    #[test]
    fn discovery_refuses_linked_launch_file_directory_and_fifo() {
        use std::os::unix::fs::symlink;
        let source = workspace(r#"{"configurations":[{"name":"outside"}]}"#);
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(".vscode");
        let file = dir.join("launch.json");
        let mut budget = MAX_LAUNCH_BYTES;
        symlink(source.path().join(".vscode"), &dir).unwrap();
        assert!(read_configs(&file, false, &mut budget).is_err());
        std::fs::remove_file(&dir).unwrap();
        std::fs::create_dir(&dir).unwrap();
        symlink(source.path().join(".vscode/launch.json"), &file).unwrap();
        assert!(read_configs(&file, false, &mut budget).is_err());
        assert!(read_configs(&file, true, &mut budget).is_err());
        std::fs::remove_file(&file).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, &file, rustix::fs::Mode::RUSR).unwrap();
        assert!(read_configs(&file, false, &mut budget).is_err());
        assert_eq!(budget, MAX_LAUNCH_BYTES);
    }

    #[test]
    fn jsonc_profiles_resolve_only_the_selection_and_preserve_arguments() {
        let dir = workspace(
            r#"{
            // The first profile can be unsupported without blocking a second one.
            "configurations": [
                {"name":"Attach","request":"attach","type":"lldb-dap"},
                {"name":"Run","request":"launch","type":"lldb-dap",
                 "program":"${workspaceFolder}/target/my app",
                 "cwd":"${fileDirname}",
                 "args":["hello world", "", "${file}", "${fileBasenameNoExtension}${fileExtname}", "https://example.test",],
                 "env":{"INPUT":"${relativeFile}", "VALUE":"a=b"},
                 "stopOnEntry":true, "console":"internalConsole",},
            ],
        }"#,
        );
        let root = dir.path();
        let file = root.join("src/main.rs");
        let mut profiles = single(root);
        assert_eq!(profiles.names, ["Attach", "Run"]);
        assert!(profiles.resolve(Some(&file)).expect_err("attach").contains("attach"));
        let (run, _) = profiles.choices().nth(1).expect("run entry");
        profiles.selection = run;
        let (adapter, config) =
            profiles.resolve(Some(&file)).expect("resolve").expect("profile").launch;
        assert_eq!(adapter.command, "lldb-dap");
        assert_eq!(config.program, root.join("target/my app"));
        assert_eq!(config.cwd, Some(root.join("src")));
        assert_eq!(
            config.args,
            ["hello world", "", file.to_str().expect("path"), "main.rs", "https://example.test"]
        );
        assert!(config
            .env
            .contains(&("INPUT".into(), Path::new("src/main.rs").display().to_string())));
        assert!(config.env.contains(&("VALUE".into(), "a=b".into())));
        assert!(config.stop_on_entry);
        profiles.selection = Selection::Manual;
        profiles.install(profiles.project.discover(|| false));
        assert!(profiles.resolve(None).expect("manual").is_none());
    }

    #[test]
    fn renamed_or_invalid_file_cannot_launch_stale_data() {
        let dir = workspace(
            r#"{"configurations":[{"name":"First","type":"debugpy","request":"launch","program":"main.py"}]}"#,
        );
        let root = dir.path();
        let path = root.join(".vscode/launch.json");
        let mut profiles = single(root);
        let (adapter, config) = profiles.resolve(None).expect("resolve").expect("profile").launch;
        assert_eq!(adapter.command, "debugpy-adapter");
        assert_eq!(config.program, root.join("main.py"));
        assert_eq!(config.cwd, Some(root.to_path_buf()));
        std::fs::write(&path, r#"{"configurations":[{"name":"Next"}]}"#).expect("update");
        assert!(profiles.resolve(None).expect_err("stale").contains("First"));
        assert_eq!(profiles.names, ["Next"]);
        for invalid in ["{", "{}", r#"{"configurations":[{"name":"x"},{"name":"x"}]}"#] {
            std::fs::write(&path, invalid).expect("update");
            assert!(profiles.resolve(None).is_err());
            assert!(profiles.names.is_empty());
            assert!(profiles.error.is_some());
        }
        std::fs::remove_file(&path).expect("delete");
        assert!(profiles.resolve(None).is_err());
    }

    #[test]
    fn invalid_options_and_unsupported_adapters_fail_closed() {
        let dir = tempfile::tempdir().expect("workspace");
        let config = json!({"name":"run", "type":"lldb-dap", "request":"launch", "program":"app"});
        for (field, invalid) in [
            ("type", json!("cppdbg")),
            ("type", json!("lldb")),
            ("type", json!("go")),
            ("request", json!("attach")),
            ("program", json!("")),
            ("cwd", json!(false)),
            ("args", json!("--shell")),
            ("args", json!([2])),
            ("stopOnEntry", json!("yes")),
            ("env", json!({"A":null})),
            ("env", json!({"A=B":"bad"})),
            ("console", json!("integratedTerminal")),
            ("debugServer", json!(1234)),
            ("windows", json!({"type":"debugpy"})),
            ("linux", json!(false)),
        ] {
            let mut invalid_config = config.clone();
            invalid_config[field] = invalid;
            assert!(
                platform_fields(&invalid_config, PLATFORM)
                    .and_then(|fields| resolve_fields(&fields, dir.path(), None, &[], false, None))
                    .is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn expansion_is_literal_and_never_runs_commands() {
        let dir = tempfile::tempdir().expect("workspace");
        let root = dir.path();
        let file = root.join("${command:bad}.rs");
        assert_eq!(
            expand_variables("${fileBasename}", root, Some(&file), &[]).expect("literal"),
            "${command:bad}.rs"
        );
        for text in [
            "${command:pickProcess}",
            "${input:arg}",
            "${env:PATH}",
            "${file}",
            "${unknown}",
            "${",
            "bad\0arg",
        ] {
            assert!(expand_variables(text, root, None, &[]).is_err(), "{text}");
        }
        let other = tempfile::tempdir().expect("other workspace");
        assert!(expand_variables(
            "${relativeFile}",
            root,
            Some(&other.path().join("main.rs")),
            &[]
        )
        .is_err());
    }

    #[test]
    fn multi_root_qualified_launch_and_workspace_scoping() {
        let base = tempfile::tempdir().unwrap();
        let server = base.path().join("server side");
        let client = base.path().join("client");
        let workspace = base.path().join("team.code-workspace");
        for (root, program) in [(&server, "server.py"), (&client, "browser.py")] {
            std::fs::create_dir_all(root.join(".vscode")).unwrap();
            std::fs::write(
                root.join(".vscode/launch.json"),
                json!({"configurations":[{
                    "name":"Run","type":"debugpy","request":"launch","program":program,
                    "args":["${workspaceFolder}", "${workspaceFolder:Server}", "${relativeFile}"],
                    "env":{"FILE_PROJECT":"${fileWorkspaceFolder}"}
                }]})
                .to_string(),
            )
            .unwrap();
        }
        std::fs::write(
            &workspace,
            r#"{
            // A workspace-level profile may point into any named folder.
            "launch":{"configurations":[
                {"name":"Run","type":"debugpy","request":"launch",
                 "program":"${workspaceFolder:Client}/src/test.py",
                 "args":["${relativeFile:Client}"]},
                {"name":"Ambiguous","type":"debugpy","request":"launch",
                 "program":"${workspaceFolder}/test.py"},
            ]}
        }"#,
        )
        .unwrap();
        let mut profiles = load_project(Project {
            folders: vec![(server.clone(), "Server".into()), (client.clone(), "Client".into())],
            workspace_file: Some(workspace),
        });
        let file = client.join("src/main.py");
        assert_eq!(
            profiles.names,
            ["Run (Server)", "Run (Client)", "Run (Workspace)", "Ambiguous (Workspace)"]
        );
        let first = profiles.resolve(Some(&file)).unwrap().unwrap().launch.1;
        assert_eq!(first.cwd, Some(server.clone()));
        assert_eq!(first.program, server.join("server.py"));
        assert_eq!(Path::new(&first.args[2]), Path::new("../client/src/main.py"));
        assert_eq!(first.env[0].1, client.to_str().unwrap());
        let choices = profiles.choices().map(|(choice, _)| choice).collect::<Vec<_>>();
        profiles.selection = choices[1].clone();
        let second = profiles.resolve(Some(&file)).unwrap().unwrap().launch.1;
        assert_eq!(second.program, client.join("browser.py"));
        assert_eq!(second.args[0], client.to_str().unwrap());
        assert_eq!(second.args[1], server.to_str().unwrap());
        assert_eq!(Path::new(&second.args[2]), Path::new("src/main.py"));
        profiles.selection = choices[2].clone();
        let shared = profiles.resolve(Some(&file)).unwrap().unwrap().launch.1;
        assert_eq!(shared.cwd.as_deref(), Some(client.as_path()));
        assert_eq!(shared.program, client.join("src/test.py"));
        assert_eq!(Path::new(&shared.args[0]), Path::new("src/main.py"));
        profiles.selection = choices[3].clone();
        assert!(profiles.resolve(Some(&file)).unwrap_err().contains("named folder"));
        profiles.selection = choices[1].clone();
        std::fs::remove_file(client.join(".vscode/launch.json")).unwrap();
        assert!(profiles.resolve(Some(&file)).unwrap_err().contains("missing"));
    }

    #[test]
    fn launch_review_is_explicit_one_shot_and_rechecks_inputs() {
        let root = workspace(
            r#"{"configurations":[{"name":"Run","type":"debugpy","request":"launch","program":"${file}"}]}"#,
        );
        let mut profiles = single(root.path());
        let file = root.path().join("entry.py");
        assert!(profiles.request(Some(&file)).unwrap().is_none());
        assert!(profiles.reviewing());
        assert_eq!(profiles.review().unwrap().2.program, file);
        // F5 while reviewing cannot act as confirmation.
        assert!(profiles.request(Some(&file)).unwrap().is_none());
        profiles.approve();
        let (_, launch) = profiles.request(Some(&file)).unwrap().unwrap();
        assert_eq!(launch.program, file);
        assert!(!profiles.reviewing());
        assert!(profiles.request(Some(&file)).unwrap().is_none());
        profiles.approve();
        assert!(profiles.request(Some(&root.path().join("new.py"))).is_err());
        assert!(!profiles.reviewing());
        profiles.request(Some(&file)).unwrap();
        profiles.approve();
        std::fs::write(root.path().join(".vscode/launch.json"), r#"{"configurations":[{"name":"Run","type":"debugpy","request":"launch","program":"different.py"}]}"#).unwrap();
        assert!(profiles.request(Some(&file)).unwrap_err().contains("changed"));
        assert!(!profiles.reviewing());
        profiles.request(Some(&file)).unwrap();
        profiles.cancel_review();
        assert!(!profiles.reviewing());
    }

    #[test]
    fn platform_commands_merge_environment_but_never_override_adapter() {
        let data = json!({
            "name":"Run","type":"debugpy","request":"launch","program":"app.py",
            "args":["default"],"env":{"SHARED":"keep","A":"default"},
            "windows":{"args":["windows"],"env":{"A":"win"}},
            "osx":{"program":"mac.py"},"linux":{"args":[]}
        });
        let win = platform_fields(&data, "windows").unwrap();
        assert_eq!(win["args"], json!(["windows"]));
        assert_eq!(win["env"], json!({"SHARED":"keep","A":"win"}));
        assert_eq!(platform_fields(&data, "linux").unwrap()["args"], json!([]));
        assert_eq!(platform_fields(&data, "osx").unwrap()["program"], "mac.py");
        let mut invalid = data;
        invalid["windows"]["type"] = json!("lldb-dap");
        assert!(platform_fields(&invalid, "windows").is_err());
    }

    #[test]
    fn reloading_discards_pending_workspace_discovery_and_resets_approval() {
        let first = workspace(
            r#"{"configurations":[{"name":"Old","type":"debugpy","request":"launch","program":"old.py"}]}"#,
        );
        let second = workspace(
            r#"{"configurations":[{"name":"New","type":"debugpy","request":"launch","program":"new.py"}]}"#,
        );
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        state.folders =
            vec![(first.path().to_owned(), "Old".into()), (second.path().to_owned(), "New".into())];
        state.reload_launch_profiles();
        assert!(state.debug.launch.loading());
        state.folders.remove(0);
        state.reload_launch_profiles();
        state.debug.launch.poll();
        assert_eq!(state.debug.launch.names, ["New"]);
        assert!(matches!(state.resolve_launch_profile(), Ok(Start::Pending)));
        assert!(state.debug.launch.reviewing());
        state.folders[0].1 = "Renamed".into();
        assert!(state.resolve_launch_profile().is_err());
        assert!(!state.debug.launch.reviewing());
        assert!(state.terminal_manager.is_empty());
    }

    #[test]
    fn live_debugpy_launches_the_selected_folder_when_requested() {
        use crate::dap_host::{DapHost, DapHostMessage};
        use std::time::Duration;

        if std::env::var("VSRUSTIUM_TEST_DEBUGPY").as_deref() != Ok("1") {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let server = temp.path().join("server");
        let client = temp.path().join("client app");
        for folder in [&server, &client] {
            std::fs::create_dir_all(folder.join(".vscode")).unwrap();
            std::fs::write(
                folder.join(".vscode/launch.json"),
                r#"{"configurations":[{
                "name":"Run","type":"debugpy","request":"launch","program":"main.py",
                "args":["hello world","${workspaceFolder:Server}"],
                "env":{"PROJECT":"${workspaceFolder}"},"stopOnEntry":true
            }]}"#,
            )
            .unwrap();
        }
        std::fs::write(
            client.join("main.py"),
            r#"import os, sys
from pathlib import Path
assert Path.cwd() == Path(os.environ["PROJECT"]) == Path(__file__).parent
assert sys.argv[1] == "hello world" and Path(sys.argv[2]) == Path.cwd().parent / "server"
Path("finished.txt").write_text("client", encoding="utf-8")
"#,
        )
        .unwrap();
        let mut profiles = load_project(Project {
            folders: vec![(server.clone(), "Server".into()), (client.clone(), "Client".into())],
            workspace_file: None,
        });
        let (choice, _) = profiles.choices().find(|(_, name)| *name == "Run (Client)").unwrap();
        profiles.selection = choice;
        assert!(profiles.request(None).unwrap().is_none());
        profiles.approve();
        let (spec, config) = profiles.request(None).unwrap().unwrap();
        let runtime =
            Arc::new(tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut host = DapHost::new(runtime.clone(), tx);
        host.start_session(spec, config);
        runtime.block_on(async {
            let session = host.session().expect("debugpy-adapter must be on PATH");
            let mut resumed = false;
            tokio::time::timeout(Duration::from_secs(30), async {
                while let Some(message) = rx.recv().await {
                    match message {
                        DapHostMessage::Event { event, .. } if event.event == "stopped" => {
                            host.request_stack_trace(event.body["threadId"].as_i64().unwrap());
                        }
                        DapHostMessage::StackTraceReady { frames, thread_id, .. } => {
                            let path = frames[0].source_path.as_ref().unwrap();
                            assert_eq!(
                                path.canonicalize().unwrap(),
                                client.join("main.py").canonicalize().unwrap()
                            );
                            host.continue_exec(thread_id);
                            resumed = true;
                        }
                        DapHostMessage::LaunchFailed { message, .. }
                        | DapHostMessage::Error { message, .. } => panic!("{message}"),
                        DapHostMessage::Terminated { .. } => break,
                        _ => {}
                    }
                }
            })
            .await
            .expect("debugpy timeout");
            assert!(resumed);
            session.shutdown().await.expect("debugpy shutdown");
        });
        assert_eq!(std::fs::read_to_string(client.join("finished.txt")).unwrap(), "client");
        assert!(!server.join("finished.txt").exists());
    }
}
