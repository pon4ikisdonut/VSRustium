//! Explicit, folder-qualified workspace tasks. The preview and terminal share
//! one immutable plan. Opening the picker never executes project code.

#[cfg(test)]
mod container_tests;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use container_tests::check_live_tasks;
mod background;
#[cfg(test)]
mod dependencies;
#[cfg(test)]
mod execution;
#[cfg(test)]
mod groups;
mod picker;
mod plan;
pub(crate) mod prelaunch;
pub(crate) mod problems;
mod runner;
pub(crate) mod variables;

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use vsr_terminal::TerminalSpawnOptions;

use crate::containers::{Route, TaskFolder};
use crate::state::VsrAppState;

pub(crate) use picker::{is_open, open, rerun, show};
use plan::Plan;
pub(crate) use runner::{poll, reset, terminate, Runner};
pub(crate) use variables::expand_variables;

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_CATALOG_BYTES: usize = 8 * MAX_BYTES as usize;

struct Workspace {
    folders: Vec<(PathBuf, String)>,
    workspace_file: Option<PathBuf>,
    file: Option<PathBuf>,
    route: Option<Route>,
}

impl Workspace {
    fn snapshot(state: &VsrAppState) -> Option<Self> {
        let root = state.workspace_root.as_ref()?;
        let folders = if state.folders.is_empty() {
            let name = root.file_name().unwrap_or(root.as_os_str()).to_string_lossy();
            vec![(root.clone(), name.into_owned())]
        } else {
            state.folders.clone()
        };
        Some(Self {
            folders,
            workspace_file: state.workspace_file.clone(),
            file: state.active_doc().and_then(|doc| doc.path.clone()),
            route: state.container_shell.clone(),
        })
    }

    fn is_current(&self, state: &VsrAppState) -> bool {
        self.same_project(state)
            && state.active_doc().and_then(|doc| doc.path.as_ref()) == self.file.as_ref()
    }

    // A group shortcut must never guess another folder's default task.
    fn test_folder(&self) -> Result<usize, String> {
        let Some(file) = &self.file else {
            return (self.folders.len() == 1)
                .then_some(0)
                .ok_or_else(|| "Open a file in the folder whose tests you want to run.".into());
        };
        let mut owners =
            self.folders.iter().enumerate().filter(|(_, (root, _))| file.starts_with(root));
        let (index, _) = owners.next().ok_or("The active file is outside the workspace.")?;
        if owners.next().is_some() {
            return Err("The file belongs to multiple folders. Use Run Task to choose one.".into());
        }
        Ok(index)
    }

    fn same_project(&self, state: &VsrAppState) -> bool {
        state.workspace_root.as_ref() == Some(&self.folders[0].0)
            && state.workspace_file == self.workspace_file
            && state.container_shell == self.route
            && (state.folders == self.folders
                || (state.folders.is_empty() && self.folders.len() == 1))
    }
}

// One copy of the input and defaults per source. Recheck the input before
// starting a command so an edited/deleted definition invalidates the preview.
struct Source {
    scope: Group,
    path: PathBuf,
    canonical_path: PathBuf,
    canonical_root: PathBuf,
    text: String,
    folder: Option<usize>,
    name: String,
    defaults: Value,
    // Group filtering only changes the picker. Dependencies can be
    // ordinary tasks, and a label never resolves in a different source file.
    definitions: HashMap<String, Arc<Value>>,
}

struct Entry {
    source: Arc<Source>,
    task: Arc<Value>,
}

impl Source {
    fn title(&self, label: &str) -> String {
        if self.name.is_empty() {
            label.to_owned()
        } else {
            format!("{} ({})", label, self.name)
        }
    }
}

impl Entry {
    fn label(&self) -> &str {
        self.task["label"].as_str().unwrap_or_default()
    }

    fn title(&self) -> String {
        self.source.title(self.label())
    }

    fn root<'a>(&self, workspace: &'a Workspace) -> &'a (PathBuf, String) {
        // Workspace-level tasks default to the first folder, never the active
        // editor or the directory containing the .code-workspace file.
        &workspace.folders[self.source.folder.unwrap_or(0)]
    }

    fn resolve(&self, workspace: &Workspace, target: &Destination) -> Result<Arc<Plan>, String> {
        let root = &self.root(workspace).0;
        let container = if target.on_host() {
            None
        } else {
            let route = workspace
                .route
                .as_ref()
                .filter(|route| &route.root == root)
                .ok_or("Connect this folder in Dev Containers or explicitly choose Host")?;
            match target {
                Destination::Ready(folder) if &folder.route == route => Some(folder.clone()),
                Destination::Probing(_) => return Err("Reading the container folder…".into()),
                Destination::Failed(error) => return Err(error.clone()),
                Destination::Probe => {
                    return Err("Read the container folder to preview this task.".into())
                }
                _ => return Err("Container changed. Reopen Run Task.".into()),
            }
        };
        Plan::resolve(self, workspace, container, false)
    }

    // Only the manual picker may offer a managed background prerequisite.
    // Pre-launch resolution and all container targets stay foreground-only.
    fn preview(&self, workspace: &Workspace, target: &Destination) -> Result<Arc<Plan>, String> {
        if target.on_host() {
            Plan::resolve(self, workspace, None, true)
        } else {
            self.resolve(workspace, target)
        }
    }
}

enum Destination {
    Host,
    Probe,
    Probing(tokio::sync::oneshot::Receiver<Result<TaskFolder, String>>),
    Failed(String),
    Ready(Arc<TaskFolder>),
}

impl Destination {
    fn on_host(&self) -> bool {
        matches!(self, Self::Host)
    }

    fn platform(&self) -> &'static str {
        if self.on_host() {
            PLATFORM
        } else {
            "linux"
        }
    }
}

struct Picker {
    tasks: Vec<Entry>,
    warnings: Vec<String>,
    selected: Option<usize>,
    preview: Result<Arc<Plan>, String>,
    visible: Vec<usize>,
    filter: String,
    trusted: bool,
    focus_filter: bool,
    reveal: bool,
    scope: Group,
    target: Destination,
}

struct Task {
    label: String,
    executable: String,
    args: Vec<String>,
    cwd: PathBuf,
    env: Vec<(String, String)>,
    container: Option<Arc<TaskFolder>>,
    background: Option<background::Matcher>,
    matcher: Result<Option<vsr_workspace::task_matcher::Matchers>, String>,
}

const PLATFORM: &str = if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "osx"
} else {
    "linux"
};

// Resolve only the selected graph. Duplicating global options for every task
// could turn a small tasks.json into a very large allocation.
fn task_config(defaults: &Value, task: &Value, platform: &str) -> Result<Value, String> {
    let mut result = serde_json::json!({});
    for source in [defaults, task] {
        for layer in std::iter::once(source).chain(source.get(platform)) {
            if !layer.is_object() {
                return Err(format!("Expected task and {platform} settings to be objects"));
            }
            for key in [
                "type",
                "command",
                "args",
                "dependsOn",
                "dependsOrder",
                "isBackground",
                "isWatching",
                "problemMatcher",
            ] {
                if let Some(value) = layer.get(key) {
                    result[key] = value.clone();
                }
            }
            if let Some(options) = layer.get("options") {
                for (key, value) in options.as_object().ok_or("Expected an options object")? {
                    if key == "env" {
                        for (name, entry) in value.as_object().ok_or("Expected an env object")? {
                            result["options"]["env"][name] = entry.clone();
                        }
                    } else {
                        result["options"][key] = value.clone();
                    }
                }
            }
        }
    }
    result["label"] = task["label"].clone();
    Ok(result)
}

fn read_text(path: &Path, scope: Group) -> Result<Option<String>, String> {
    // Test shortcuts read exactly the active root's direct configuration.
    // Repeat these checks in validate() before each step.
    let direct = scope == Group::Test;
    let metadata = if direct {
        let directory = path.parent().ok_or("Missing task directory")?;
        match directory.symlink_metadata() {
            Ok(meta) if crate::file_access::regular(&meta, true) => path.symlink_metadata(),
            Ok(_) => return Err("Expected a direct .vscode directory".into()),
            Err(error) => Err(error),
        }
    } else {
        path.metadata()
    };
    let metadata = match metadata {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if !metadata.is_file() {
        return Err("Expected a regular file".into());
    }
    let file = if direct {
        // Workspace roots are canonical when opened. Refuse a redirected
        // folder even if its replacement also contains a valid tasks.json.
        if path.canonicalize().map_err(|e| e.to_string())? != path {
            return Err("The task folder changed. Reopen the workspace.".into());
        }
        crate::file_access::open_regular(path)
    } else {
        std::fs::File::open(path)
    }
    .map_err(|error| error.to_string())?;
    let mut text = String::new();
    (&file).take(MAX_BYTES + 1).read_to_string(&mut text).map_err(|error| error.to_string())?;
    if text.len() as u64 > MAX_BYTES {
        return Err("Task configuration exceeds 1 MiB".into());
    }
    if direct {
        crate::file_access::verify_file(path, &metadata, &file).map_err(|e| e.to_string())?;
    }
    Ok(Some(text))
}

fn read_tasks(text: &str, workspace: bool) -> Result<(Value, Vec<Value>), String> {
    let mut document = vsr_config::parse_jsonc_value(text.trim_start_matches('\u{feff}'))
        .map_err(|error| error.to_string())?;
    if workspace {
        let Some(section) = document.get_mut("tasks") else {
            return Ok((Value::Null, Vec::new()));
        };
        document = section.take();
    }
    if (!workspace || document.get("version").is_some()) && document["version"] != "2.0.0" {
        return Err("Expected task configuration version 2.0.0".into());
    }
    let Some(Value::Array(tasks)) = document.get_mut("tasks").map(Value::take) else {
        return Err("Expected a tasks array".into());
    };
    let mut labels = HashSet::new();
    for task in &tasks {
        let label = task["label"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && !s.contains(char::is_control))
            .ok_or("Each task needs a non-empty label without control characters")?;
        if !labels.insert(label) {
            return Err(format!("Duplicate task label {label:?}"));
        }
    }
    Ok((document, tasks))
}

fn group<'a>(task: &'a Value, platform: &str) -> &'a Value {
    task[platform].get("group").unwrap_or(&task["group"])
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Group {
    All,
    Build,
    Test,
}

impl Group {
    fn matches(self, task: &Value, platform: &str) -> bool {
        let kind = match self {
            Self::All => return true,
            Self::Build => "build",
            Self::Test => "test",
        };
        let group = group(task, platform);
        group == kind || group["kind"] == kind
    }
}

fn load_source(
    path: &Path,
    folder: Option<usize>,
    workspace: &Workspace,
    scope: Group,
    remaining: &mut usize,
    entries: &mut Vec<Entry>,
) -> Result<(), String> {
    let Some(text) = read_text(path, scope)? else {
        if folder.is_none() {
            return Err("Workspace file is missing".into());
        }
        return Ok(());
    };
    *remaining = remaining.checked_sub(text.len()).ok_or("Task catalog exceeds 8 MiB")?;
    let (defaults, tasks) = read_tasks(&text, folder.is_none())?;
    let mut tasks: Vec<_> = tasks.into_iter().map(Arc::new).collect();
    let definitions = tasks
        .iter()
        .map(|task| (task["label"].as_str().unwrap_or_default().to_owned(), task.clone()))
        .collect();
    if scope != Group::All {
        let connected = workspace
            .route
            .as_ref()
            .is_some_and(|r| r.root == workspace.folders[folder.unwrap_or(0)].0);
        tasks.retain(|task| {
            scope.matches(task, PLATFORM) || (connected && scope.matches(task, "linux"))
        });
    }
    if tasks.is_empty() {
        return Ok(());
    }
    let name = match folder {
        None => "Workspace".into(),
        Some(_) if workspace.workspace_file.is_none() && workspace.folders.len() == 1 => {
            String::new()
        }
        Some(i) => {
            let (root, name) = &workspace.folders[i];
            if name == "Workspace"
                || workspace.folders.iter().filter(|(_, other)| other == name).count() > 1
            {
                format!("{} · {}", name, root.display())
            } else {
                name.clone()
            }
        }
    };
    let source = Arc::new(Source {
        scope,
        path: path.to_owned(),
        canonical_path: path.canonicalize().map_err(|e| e.to_string())?,
        canonical_root: workspace.folders[folder.unwrap_or(0)]
            .0
            .canonicalize()
            .map_err(|e| e.to_string())?,
        folder,
        name,
        defaults,
        text,
        definitions,
    });
    entries.extend(tasks.into_iter().map(|task| Entry { source: source.clone(), task }));
    Ok(())
}

impl Picker {
    fn load(
        workspace: &Workspace,
        scope: Group,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, String> {
        let only = (scope == Group::Test).then(|| workspace.test_folder()).transpose()?;
        let folders = workspace
            .folders
            .iter()
            .enumerate()
            .map(|(i, (root, _))| (Some(i), root.join(".vscode/tasks.json")));
        let file = workspace.workspace_file.iter().map(|path| (None, path.clone()));
        let mut tasks = Vec::new();
        let mut warnings = Vec::new();
        let mut remaining = MAX_CATALOG_BYTES;
        for (folder, path) in folders.chain(file) {
            if cancelled() {
                return Err("Cancelled".into());
            }
            if only.is_some() && folder != only {
                continue;
            }
            if let Err(error) =
                load_source(&path, folder, workspace, scope, &mut remaining, &mut tasks)
            {
                warnings.push(format!("{}: {error}", path.display()));
            }
        }
        if tasks.is_empty() {
            return Err(warnings.into_iter().next().unwrap_or_else(|| match scope {
                Group::All => "No tasks in this workspace".into(),
                Group::Build => "No build tasks in this workspace".into(),
                Group::Test => "No test tasks in the active folder's .vscode/tasks.json".into(),
            }));
        }
        let mut picker = Self {
            visible: Vec::new(),
            tasks,
            warnings,
            selected: None,
            preview: Err("Choose a task to review.".into()),
            filter: String::new(),
            trusted: false,
            focus_filter: true,
            reveal: true,
            scope,
            target: Destination::Host,
        };
        picker.refresh(workspace, true, true);
        Ok(picker)
    }

    fn set_target(&mut self, workspace: &Workspace, target: Destination) {
        let changed = self.scope == Group::Test && self.target.on_host() != target.on_host();
        self.target = target;
        self.refresh(workspace, changed, true);
    }

    fn preferred(&self, workspace: &Workspace) -> Option<usize> {
        let default =
            |i: usize| group(&self.tasks[i].task, self.target.platform())["isDefault"] == true;
        if self.scope == Group::Test {
            if let [only] = self.visible.as_slice() {
                return Some(*only);
            }
            let mut defaults = self.visible.iter().copied().filter(|&i| default(i));
            let first = defaults.next()?;
            return defaults.next().is_none().then_some(first);
        }
        let active = workspace
            .file
            .as_ref()
            .and_then(|file| workspace.folders.iter().position(|(root, _)| file.starts_with(root)))
            .unwrap_or(0);
        self.visible
            .iter()
            .copied()
            .min_by_key(|&i| (!default(i), self.tasks[i].source.folder != Some(active)))
    }

    fn select(&mut self, workspace: &Workspace, index: usize) {
        if self.selected != Some(index) {
            self.trusted = false;
            self.selected = Some(index);
            self.preview = self.tasks[index].preview(workspace, &self.target);
        }
    }

    fn filter_tasks(&mut self, workspace: &Workspace) {
        self.refresh(workspace, false, false);
    }

    fn refresh(&mut self, workspace: &Workspace, choose_default: bool, target_changed: bool) {
        self.trusted = false;
        self.reveal = true;
        let needle = self.filter.trim().to_lowercase();
        self.visible = self
            .tasks
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| {
                if !self.scope.matches(&entry.task, self.target.platform()) {
                    return None;
                }
                (needle.is_empty()
                    || entry.label().to_lowercase().contains(&needle)
                    || entry.source.name.to_lowercase().contains(&needle))
                .then_some(i)
            })
            .collect();
        let selected = if choose_default && needle.is_empty() {
            self.preferred(workspace)
        } else if !choose_default
            && (self.selected.is_some_and(|i| self.visible.contains(&i))
                || (self.scope != Group::Test && self.visible.is_empty()))
        {
            self.selected
        } else if self.scope == Group::Test {
            None
        } else {
            self.visible.first().copied()
        };
        if !target_changed && self.selected == selected {
            return;
        }
        self.selected = selected;
        self.preview = match selected {
            Some(index) => self.tasks[index].preview(workspace, &self.target),
            None => Err("Choose a task to review.".into()),
        };
    }

    fn approved(&self) -> Option<Arc<Plan>> {
        if !self.trusted || !self.visible.contains(&self.selected?) {
            return None;
        }
        self.preview.as_ref().ok().cloned()
    }
}

/// Quote a single literal argument for PowerShell `-Command`.
/// PowerShell treats Unicode typographic single quotes (U+2018..=U+201B) as
/// single-quoted string delimiters alongside ASCII `'`, so double all five.
fn quote_powershell_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for ch in arg.chars() {
        match ch {
            '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' => {
                out.push(ch);
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out.push('\'');
    out
}

fn powershell_executable() -> String {
    #[cfg(windows)]
    {
        if let Some(root) = std::env::var_os("SystemRoot") {
            let candidate =
                PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    "powershell.exe".into()
}

impl Task {
    fn resolve(
        task: &Value,
        root: &Path,
        file: Option<&Path>,
        folders: &[(PathBuf, String)],
        container: Option<Arc<TaskFolder>>,
    ) -> Result<Self, String> {
        if container.as_ref().is_some_and(|folder| folder.route.root != root) {
            return Err("The chosen Dev Container belongs to another folder".into());
        }
        let platform = if container.is_some() { "linux" } else { PLATFORM };
        let mut remaining = MAX_BYTES as usize;
        let mut expand = |value: &Value| {
            let text = value.as_str().ok_or("Expected a string")?;
            let expanded = variables::expand_for(
                text,
                root,
                file,
                folders,
                container.as_ref().map(|c| c.path.as_str()),
            )?;
            remaining =
                remaining.checked_sub(expanded.len()).ok_or("Expanded task exceeds 1 MiB")?;
            Ok::<_, String>(expanded)
        };
        let command = expand(&task["command"])?;
        if command.trim().is_empty() {
            return Err("Expected a non-empty command".into());
        }
        let args = match task.get("args") {
            None => Vec::new(),
            Some(Value::Array(args)) => {
                args.iter().map(&mut expand).collect::<Result<Vec<_>, _>>()?
            }
            _ => return Err("Expected an array of arguments".into()),
        };
        let options = &task["options"];
        if task.get("options").is_some() && !options.is_object() {
            return Err("Expected an options object".into());
        }
        if options.get("shell").is_some() {
            return Err("Custom task shells are unsupported".into());
        }
        let directory = options.get("cwd").map(&mut expand).transpose()?;
        let cwd = if let Some(folder) = &container {
            variables::container_cwd(&folder.path, directory.as_deref().unwrap_or("."))?
        } else {
            let base = PathBuf::from(variables::command_path(root)?.as_ref());
            let cwd = if let Some(dir) = directory { base.join(dir) } else { base };
            if !cwd.is_absolute() {
                return Err("Task directory must resolve to an absolute path".into());
            }
            cwd
        };
        let mut env = Vec::new();
        if let Some(value) = options.get("env") {
            for (key, value) in value.as_object().ok_or("Expected an env object")? {
                if key.is_empty() || key.contains(['=', '\0']) || key.contains("${") {
                    return Err("Invalid task environment variable name".into());
                }
                if container.is_some()
                    && (key == "__proto__"
                        || !key.bytes().enumerate().all(|(i, b)| {
                            b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit())
                        }))
                {
                    return Err(
                        "Expected a POSIX environment variable name for this container task".into(),
                    );
                }
                env.push((key.clone(), expand(value)?));
            }
        }
        let (executable, args) = match task["type"].as_str() {
            Some("process") => (command, args),
            Some("shell") if platform == "windows" => {
                let mut script = command;
                for arg in args {
                    script.push(' ');
                    script.push_str(&quote_powershell_arg(&arg));
                }
                (powershell_executable(), vec!["-NoProfile".into(), "-Command".into(), script])
            }
            Some("shell") => {
                let mut script = command;
                for arg in args {
                    script.push_str(" '");
                    script.push_str(&arg.replace('\'', "'\\''"));
                    script.push('\'');
                }
                ("/bin/sh".into(), vec!["-c".into(), script])
            }
            _ => return Err("Expected task type shell or process".into()),
        };
        if let Some(folder) = &container {
            // Check for unsafe CLI option names before enabling Run.
            folder.check_command(&executable, cwd.to_str().ok_or("Expected a UTF-8 directory")?)?;
        }
        let background = (task["isBackground"] == true)
            .then(|| background::Matcher::parse(&task["problemMatcher"]))
            .transpose()?;
        let matcher = match task.get("problemMatcher") {
            _ if background.is_some() => Ok(None),
            None => Ok(None),
            Some(Value::Array(items)) if items.is_empty() => Ok(None),
            Some(_) if container.is_some() => Err("Unsupported for Dev Container tasks".into()),
            Some(value) => vsr_workspace::task_matcher::Matchers::parse(value),
        };
        Ok(Self {
            label: task["label"].as_str().ok_or("Missing task label")?.to_owned(),
            executable,
            args,
            cwd,
            env,
            container,
            background,
            matcher,
        })
    }

    fn validate(&self, source: &Source) -> Result<(), String> {
        let canonical = source.path.canonicalize().map_err(|e| e.to_string())?;
        if canonical != source.canonical_path {
            return Err("Task source moved. Reopen Run Task to review it.".into());
        }
        if let Some(folder) = &self.container {
            if source.folder.is_some() && !canonical.starts_with(&folder.route.root) {
                return Err("The task source is outside the selected container folder".into());
            }
        }
        if read_text(&source.path, source.scope)?.as_ref() != Some(&source.text) {
            return Err(format!(
                "{} changed. Reopen Run Task to review it.",
                source.path.display()
            ));
        }
        if self.container.is_none() && !self.cwd.is_dir() {
            return Err(format!("Task directory does not exist: {}", self.cwd.display()));
        }
        Ok(())
    }

    fn terminal_options(&self, active: Option<&Route>) -> Result<TerminalSpawnOptions, String> {
        if let Some(folder) = &self.container {
            if active != Some(&folder.route) {
                return Err("The selected container changed. Reopen Run Task.".into());
            }
            return folder.terminal(
                &self.executable,
                &self.args,
                self.cwd.to_str().ok_or("Expected a UTF-8 directory")?,
                &self.env,
            );
        }
        let mut options = TerminalSpawnOptions::default()
            .with_shell(self.executable.clone())
            .with_args(self.args.clone())
            .with_cwd(self.cwd.clone());
        options.env.clone_from(&self.env);
        Ok(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Context;
    use serde_json::json;
    #[cfg(unix)]
    use std::time::{Duration, Instant};

    fn workspace(contents: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let settings = root.path().join(".vscode");
        std::fs::create_dir(&settings).unwrap();
        std::fs::write(settings.join("tasks.json"), contents).unwrap();
        root
    }

    fn single(root: &Path, file: Option<PathBuf>) -> Workspace {
        Workspace {
            folders: vec![(root.to_owned(), "Root".into())],
            workspace_file: None,
            file,
            route: None,
        }
    }

    #[test]
    fn build_picker_filters_and_preselects_default_with_literal_process_arguments() {
        let root = workspace(
            r#"{
            "version": "2.0.0",
            "tasks": [
                // Other groups are excluded.
                {"label":"Test","group":"test"},
                {"label":"Clean","group":"build","type":"shell","command":"make clean"},
                {"label":"Build","group":{"kind":"build","isDefault":true},
                 "type":"process","command":"cargo","args":["build","${relativeFile}",""],
                 "options":{"cwd":".vscode","env":{"ROOT":"${workspaceFolder}"}}},
            ],
        }"#,
        );
        let file = root.path().join("src/my file.rs");
        let picker =
            Picker::load(&single(root.path(), Some(file)), Group::Build, || false).unwrap();
        assert_eq!(picker.tasks.len(), 2);
        let plan = picker.preview.unwrap();
        let task = &plan.steps[0];
        assert_eq!(task.label, "Build");
        assert_eq!(task.args.len(), 3);
        assert_eq!(task.args[0], "build");
        assert_eq!(std::path::Path::new(&task.args[1]), std::path::Path::new("src/my file.rs"));
        assert!(task.args[2].is_empty());
        assert_eq!(task.cwd, root.path().join(".vscode"));
        assert_eq!(task.env[0].1, root.path().to_str().unwrap());
    }

    #[test]
    fn resolves_platform_defaults_and_task_overrides_for_all_hosts() {
        let defaults = json!({
            "type":"process","command":"default","args":["one"],
            "options":{"cwd":".vscode","env":{"A":"keep","B":"replace"}},
            "linux":{"command":"linux","options":{"env":{"B":"linux"}}},
            "windows":{"command":"windows"},
            "osx":{"command":"osx"}
        });
        let task = json!({"label":"Build","args":["two"],"options":{"env":{"C":"task"}},
            "windows":{"args":[],"command":"custom.exe","options":{"env":{"B":"win"}}}});
        let linux = task_config(&defaults, &task, "linux").unwrap();
        assert_eq!(linux["options"]["env"], json!({"A":"keep","B":"linux","C":"task"}));
        assert_eq!(linux["args"], json!(["two"]));
        assert_eq!(linux["command"], "linux");
        let windows = task_config(&defaults, &task, "windows").unwrap();
        assert_eq!(windows["args"], json!([]));
        assert_eq!(windows["command"], "custom.exe");
        assert_eq!(windows["options"]["cwd"], ".vscode");
        assert_eq!(windows["options"]["env"]["B"], "win");
        assert_eq!(task_config(&defaults, &task, "osx").unwrap()["command"], "osx");
        assert!(task_config(&defaults, &json!({"linux":true}), "linux").is_err());
    }

    #[test]
    fn picker_expands_inherited_command_environment_and_cwd() {
        let root = workspace(
            r#"{"version":"2.0.0","type":"process","command":"cargo",
            "options":{"cwd":".vscode","env":{"ROOT":"${workspaceFolder}"}},
            "tasks":[{"label":"Check","args":["check"]}]}"#,
        );
        let picker = Picker::load(&single(root.path(), None), Group::All, || false).unwrap();
        let plan = picker.preview.unwrap();
        let task = &plan.steps[0];
        assert_eq!(task.executable, "cargo");
        assert_eq!(task.args, ["check"]);
        assert_eq!(task.cwd, root.path().join(".vscode"));
        assert_eq!(task.env[0].1, root.path().to_str().unwrap());
    }

    #[test]
    fn rejects_invalid_and_unsupported_tasks() {
        let root = workspace(r#"{"version":"2.0.0","tasks":[{"label":"A"},{"label":"A"}]}"#);
        assert!(Picker::load(&single(root.path(), None), Group::All, || false).is_err());
        for malformed in [r#"{"tasks":"x"}"#, r#"{"tasks":true}"#, r#"{"tasks":{"version":"1"}}"#] {
            assert!(read_tasks(malformed, true).is_err());
        }
        for task in [
            json!({"label":"A","type":"process","command":"echo","args":[false]}),
            json!({"label":"A","type":"shell","command":"${file}"}),
            json!({"label":"A","type":"shell","command":"${command:other}"}),
        ] {
            assert!(Task::resolve(&task, root.path(), None, &[], None).is_err());
        }
    }

    #[test]
    fn picker_never_starts_a_task_on_open_or_workspace_change() {
        let root = workspace(
            r#"{"version":"2.0.0","tasks":[{"label":"A","type":"shell","command":"echo hello"}]}"#,
        );
        let ctx = Context::default();
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        state.workspace_root = Some(root.path().to_owned());
        open(&mut state, &ctx, Group::All);
        assert!(is_open(&ctx));
        let _ = ctx.run(Default::default(), |ctx| show(&mut state, ctx));
        assert!(state.terminal_manager.is_empty());
        state.workspace_root = None;
        let _ = ctx.run(Default::default(), |ctx| show(&mut state, ctx));
        assert!(!is_open(&ctx));
        assert!(state.terminal_manager.is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn terminal_runs_shell_and_process_with_literal_arguments() {
        let root = tempfile::tempdir().unwrap();
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        for kind in ["shell", "process"] {
            let argument = "a b'$(echo unsafe)";
            let task = Task::resolve(
                &json!({
                    "label": "Print", "type": kind, "command": "/usr/bin/printf",
                    "args": ["%s", argument]
                }),
                root.path(),
                None,
                &[],
                None,
            )
            .unwrap();
            let options = task.terminal_options(None).unwrap();
            state.try_start_terminal(options, Some(task.label), true).unwrap();
            let session = &state.terminal_manager.active().unwrap().session;
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline && !session.plain_text().contains(argument) {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(session.plain_text().contains(argument));
        }
        state.terminal_manager.close_all();
    }

    #[test]
    fn named_folders_and_workspace_tasks_have_separate_settings_and_trust() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let api = base.join("api backend");
        let web = base.join("web");
        let config = base.join("team.code-workspace");
        for (root, command) in [(&api, "server"), (&web, "client")] {
            std::fs::create_dir_all(root.join(".vscode")).unwrap();
            std::fs::write(root.join(".vscode/tasks.json"), json!({
                "version":"2.0.0", "type":"process", "command":command,
                "options":{"env":{"PROJECT":"${workspaceFolder}"}},
                "tasks":[{"label":"Build","group":{"kind":"build","isDefault":true},
                    "args":["${workspaceFolder:API}", "${relativeFile}", "${fileWorkspaceFolder}"]},
                    {"label":"Test","group":"test"}]
            }).to_string()).unwrap();
        }
        std::fs::write(&config, r#"{
            // The workspace file lives outside both folders.
            "folders":[{"path":"api backend","name":"API"},{"path":"web","name":"Client"}],
            "tasks":{"version":"2.0.0","tasks":[
                {"label":"Build","type":"process","command":"bundle","group":"build",
                 "args":["${workspaceFolder}", "${relativeFile:Client}", "${file}"],
                 "options":{"cwd":"${workspaceFolder:Client}","env":{"API":"${workspaceFolder:API}"}}},
                {"label":"Root","type":"process","command":"verify","group":"build"},
            ]}
        }"#).unwrap();
        let file = web.join("main.ts");
        let workspace = Workspace {
            folders: vec![(api.clone(), "API".into()), (web.clone(), "Client".into())],
            workspace_file: Some(config),
            file: Some(file.clone()),
            route: None,
        };
        let mut picker = Picker::load(&workspace, Group::Build, || false).unwrap();
        assert_eq!(picker.tasks.len(), 4);
        assert!(picker.warnings.is_empty());
        assert_eq!(picker.selected, Some(1));
        assert!(picker.approved().is_none());
        let client = &picker.preview.as_ref().unwrap().steps[0];
        assert_eq!(client.label, "Build (Client)");
        assert_eq!(client.executable, "client");
        assert_eq!(client.cwd, web);
        assert_eq!(client.args[1], "main.ts");
        assert_eq!(client.env[0].1, web.to_str().unwrap());
        picker.trusted = true;
        let plan = picker.approved().unwrap();
        let source = &plan.source;
        let task = &plan.steps[0];
        task.validate(source).unwrap();
        picker.select(&workspace, 0);
        assert!(picker.approved().is_none());
        let server = &picker.preview.as_ref().unwrap().steps[0];
        assert_eq!(server.label, "Build (API)");
        assert_eq!(server.executable, "server");
        assert_eq!(server.cwd, api);
        assert_eq!(Path::new(&server.args[1]), Path::new("../web/main.ts"));
        assert_eq!(server.args[2], web.to_str().unwrap());
        picker.filter = "WORKSPACE".into();
        picker.filter_tasks(&workspace);
        assert_eq!(picker.visible, [2, 3]);
        let bundle = &picker.preview.as_ref().unwrap().steps[0];
        assert_eq!(bundle.label, "Build (Workspace)");
        assert_eq!(bundle.executable, "bundle");
        assert_eq!(bundle.cwd, web);
        assert_eq!(bundle.args, [api.to_str().unwrap(), "main.ts", file.to_str().unwrap()]);
        assert_eq!(bundle.env[0].1, api.to_str().unwrap());
        picker.select(&workspace, 3);
        assert_eq!(picker.preview.as_ref().unwrap().steps[0].cwd, api);
        picker.trusted = true;
        picker.filter = "nothing".into();
        picker.filter_tasks(&workspace);
        assert!(picker.visible.is_empty());
        assert!(!picker.trusted);
        std::fs::write(&source.path, "{}").unwrap();
        assert!(task.validate(source).is_err());
        std::fs::remove_file(&source.path).unwrap();
        assert!(task.validate(source).is_err());
    }

    #[test]
    fn invalid_source_does_not_hide_sibling_and_missing_cwd_cannot_start() {
        let temp = tempfile::tempdir().unwrap();
        let mut folders = Vec::new();
        for name in ["empty", "broken", "tools"] {
            let path = temp.path().join(name);
            std::fs::create_dir_all(path.join(".vscode")).unwrap();
            folders.push((path, name.to_owned()));
        }
        std::fs::write(folders[1].0.join(".vscode/tasks.json"), "invalid json").unwrap();
        std::fs::write(
            folders[2].0.join(".vscode/tasks.json"),
            r#"{
            "version":"2.0.0","tasks":[{"label":"Run","type":"process",
            "command":"tool","options":{"cwd":"missing"}}]
        }"#,
        )
        .unwrap();
        let scope = Workspace { folders, workspace_file: None, file: None, route: None };
        let picker = Picker::load(&scope, Group::All, || false).unwrap();
        assert_eq!(picker.tasks.len(), 1);
        assert_eq!(picker.warnings.len(), 1);
        assert!(picker.warnings[0].contains("broken"));
        assert!(picker.preview.unwrap().steps[0].validate(&picker.tasks[0].source).is_err());
        assert!(Picker::load(&scope, Group::All, || true).is_err());
    }

    #[test]
    fn changed_alias_or_workspace_file_invalidates_the_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        state.workspace_root = Some(root.path().to_owned());
        state.folders = vec![(root.path().to_owned(), "API".into())];
        let snapshot = Workspace::snapshot(&state).unwrap();
        assert!(snapshot.is_current(&state));
        state.folders[0].1 = "Backend".into();
        assert!(!snapshot.is_current(&state));
        let renamed = Workspace::snapshot(&state).unwrap();
        state.workspace_file = Some(root.path().join("other.code-workspace"));
        assert!(!renamed.is_current(&state));
    }

    #[cfg(windows)]
    #[test]
    fn powershell_runs_with_literal_arguments_and_named_working_directory() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("server app");
        std::fs::create_dir(&dir).unwrap();
        let folders = [(dir.canonicalize().unwrap(), "Server".into())];
        let literal = "a b'$(Get-Date)";
        let task = Task::resolve(
            &json!({
                "label":"Print","type":"shell","command":"Write-Output",
                "args":[literal], "options":{"cwd":"${workspaceFolder:Server}"}
            }),
            root.path(),
            None,
            &folders,
            None,
        )
        .unwrap();
        // Hosted Windows runners often expose TEMP with an 8.3 alias. Check
        // the actual directory as well as the non-device spelling used by PowerShell.
        assert_eq!(task.cwd.canonicalize().unwrap(), folders[0].0);
        assert!(!task.cwd.to_string_lossy().starts_with(r"\\?\"));
        let result = std::process::Command::new(task.executable)
            .args(task.args)
            .current_dir(task.cwd)
            .output()
            .unwrap();
        assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
        assert_eq!(String::from_utf8_lossy(&result.stdout).trim_end(), literal);
    }

    #[test]
    fn quote_powershell_arg_doubles_ascii_and_unicode_single_quotes() {
        let input = "a'b\u{2018}c\u{2019}d\u{201a}e\u{201b}f$(Calc)";
        assert_eq!(
            quote_powershell_arg(input),
            "'a''b\u{2018}\u{2018}c\u{2019}\u{2019}d\u{201a}\u{201a}e\u{201b}\u{201b}f$(Calc)'"
        );
    }
}
