//! Compile a single source's dependency graph into the exact commands shown
//! for approval. No lookups by display name or fallback to a sibling project.

use super::{task_config, Entry, Source, Task, TaskFolder, Workspace, MAX_BYTES, PLATFORM};
use serde_json::Value;
use std::{
    collections::HashSet,
    mem::size_of,
    path::{Path, PathBuf},
    sync::Arc,
};

// Also bounds recursive depth, work spent merging inherited defaults and the
// number of PTYs a single approval can create.
const MAX_NODES: usize = 64;
const MAX_PLAN_BYTES: usize = 4 * MAX_BYTES as usize;
const MAX_PARALLEL: usize = 4;

pub(super) struct Plan {
    pub source: Arc<Source>,
    pub root: PathBuf,
    pub label: String,
    pub steps: Vec<Task>,
    // Zero for a sequential plan. Otherwise the first N commands are
    // independent leaves, optionally followed by the root command.
    pub parallel: usize,
}

impl Plan {
    pub(super) fn resolve(
        entry: &Entry,
        workspace: &Workspace,
        container: Option<Arc<TaskFolder>>,
    ) -> Result<Arc<Self>, String> {
        let root = &entry.root(workspace).0;
        let mut graph = Graph {
            source: &entry.source,
            workspace,
            root,
            container,
            visiting: HashSet::new(),
            done: HashSet::new(),
            steps: Vec::new(),
            parallel: 0,
            remaining: MAX_PLAN_BYTES,
        };
        graph.visit(&entry.task)?;
        if graph.steps.is_empty() {
            return Err("This task has no commands to run".into());
        }
        Ok(Arc::new(Self {
            source: entry.source.clone(),
            root: root.clone(),
            label: entry.label().to_owned(),
            steps: graph.steps,
            parallel: graph.parallel,
        }))
    }

    pub(super) fn check_step(&self, step: usize) -> Result<(), String> {
        if self.root.canonicalize().map_err(|e| e.to_string())? != self.source.canonical_root {
            return Err("Task folder moved. Review the task again.".into());
        }
        self.steps[step].validate(&self.source)?;
        if self.parallel != 0 {
            // Preflight the entire batch before opening the first terminal,
            // then verify each directory again immediately before its launch.
            let steps = if step == 0 { &self.steps[..] } else { &self.steps[step..=step] };
            for task in steps {
                let path = task.cwd.canonicalize().map_err(|e| format!("{:?}: {e}", task.cwd))?;
                if !path.starts_with(&self.source.canonical_root)
                    || Path::new(super::variables::command_path(&path)?.as_ref()) != task.cwd
                    || !path.is_dir()
                {
                    return Err(format!(
                        "Parallel plans require direct working directories in the task folder: {:?}",
                        task.cwd
                    ));
                }
            }
        }
        Ok(())
    }

    pub(super) fn launch_blocker(&self, state: &super::VsrAppState) -> Option<&'static str> {
        let test = self.source.scope == super::Group::Test;
        if self.parallel == 0 && !test {
            return None;
        }
        if state.remote.is_mounted() {
            return Some(if test {
                "Run Test Task requires a local workspace."
            } else {
                "Parallel tasks require a local workspace."
            });
        }
        if state.tabs.iter().any(|tab| {
            tab.is_dirty()
                && tab.file_path().is_some_and(|path| {
                    path == self.source.path || path == self.source.canonical_path
                })
        }) {
            return Some(if test {
                "Save tasks.json and reopen Run Test Task to review it."
            } else {
                "Save tasks.json and review the parallel plan again."
            });
        }
        None
    }
}

struct Graph<'a> {
    source: &'a Source,
    workspace: &'a Workspace,
    root: &'a Path,
    container: Option<Arc<TaskFolder>>,
    visiting: HashSet<String>,
    done: HashSet<String>,
    steps: Vec<Task>,
    parallel: usize,
    remaining: usize,
}

impl Graph<'_> {
    fn visit(&mut self, definition: &Value) -> Result<(), String> {
        let label = definition["label"].as_str().ok_or("Missing task label")?;
        if self.done.contains(label) {
            return Ok(()); // A shared prerequisite runs once per approved plan.
        }
        if self.visiting.len() + self.done.len() >= MAX_NODES {
            return Err(format!("A task plan may contain at most {MAX_NODES} tasks and groups"));
        }
        if !self.visiting.insert(label.to_owned()) {
            return Err(format!("Dependency cycle at task {label:?}"));
        }
        // Release the merged defaults before descending into another task.
        let (dependencies, command) =
            self.resolve_node(definition).map_err(|error| format!("{label:?}: {error}"))?;
        for dependency in dependencies {
            self.visit(&dependency)?;
        }
        if let Some(command) = command {
            self.steps.push(command);
        }
        self.visiting.remove(label);
        self.done.insert(label.to_owned());
        Ok(())
    }

    fn resolve_node(
        &mut self,
        definition: &Value,
    ) -> Result<(Vec<Arc<Value>>, Option<Task>), String> {
        let platform = if self.container.is_some() { "linux" } else { PLATFORM };
        let config = task_config(&self.source.defaults, definition, platform)?;
        for key in ["isBackground", "isWatching"] {
            if config.get(key).is_some_and(|v| v.as_bool() != Some(false)) {
                return Err("Background and watch tasks are unsupported".into());
            }
        }
        let deps = dependencies(&config, self.source)?;
        if config["dependsOrder"] == "parallel" {
            if self.visiting.len() != 1 || self.parallel != 0 {
                return Err(
                    "Parallel dependencies are only supported on the selected root task.".into()
                );
            }
            if self.container.is_some()
                || self.source.folder.is_none()
                || self.source.canonical_path
                    != self.source.canonical_root.join(".vscode").join("tasks.json")
            {
                return Err("Parallel tasks require a local .vscode/tasks.json on the host.".into());
            }
            if definition[platform]
                .get("dependsOrder")
                .or_else(|| definition.get("dependsOrder"))
                .is_none()
                || !(2..=MAX_PARALLEL).contains(&deps.len())
            {
                return Err(format!(
                    "Set dependsOrder \"parallel\" on the selected task with 2 to {MAX_PARALLEL} independent commands."
                ));
            }
            self.parallel = deps.len();
        } else if self.parallel != 0 && !deps.is_empty() {
            return Err("Parallel commands cannot have dependencies of their own.".into());
        }
        if config.get("command").is_none() {
            if deps.is_empty() {
                return Err("Expected a command or a non-empty dependsOn".into());
            }
            if definition[platform]
                .get("problemMatcher")
                .or_else(|| definition.get("problemMatcher"))
                .is_some_and(|value| !value.as_array().is_some_and(Vec::is_empty))
            {
                return Err(
                    "Set problemMatcher on the command steps. A group has no output.".into()
                );
            }
            if config.get("type").is_some_and(|t| t != "process" && t != "shell")
                || config.get("args").is_some()
                || config["options"].get("shell").is_some()
            {
                return Err("Unsupported command settings on a task group".into());
            }
            return Ok((deps, None));
        }

        let mut task = Task::resolve(
            &config,
            self.root,
            self.workspace.file.as_deref(),
            &self.workspace.folders,
            self.container.clone(),
        )?;
        if self.parallel != 0 && self.visiting.len() > 1 && !matches!(task.matcher, Ok(None)) {
            return Err("Parallel commands require an empty problemMatcher. Set it on the final command instead.".into());
        }
        task.label = self.source.title(&task.label);
        // Include vector entries: thousands of inherited empty arguments must
        // still consume budget even though their string lengths are zero.
        let bytes = task.label.len()
            + task.executable.len()
            + task.cwd.as_os_str().len()
            + task.args.iter().map(|arg| size_of::<String>() + arg.len()).sum::<usize>()
            + task
                .env
                .iter()
                .map(|(k, v)| size_of::<(String, String)>() + k.len() + v.len())
                .sum::<usize>();
        self.remaining =
            self.remaining.checked_sub(bytes).ok_or("Expanded task plan exceeds 4 MiB")?;
        Ok((deps, Some(task)))
    }
}

fn dependencies(config: &Value, source: &Source) -> Result<Vec<Arc<Value>>, String> {
    let order = config.get("dependsOrder");
    if order.is_some_and(|v| v != "sequence" && v != "parallel") {
        return Err("Expected dependsOrder \"sequence\" or \"parallel\".".into());
    }
    let values = match config.get("dependsOn") {
        None => return Ok(Vec::new()),
        Some(value @ Value::String(_)) => std::slice::from_ref(value),
        Some(Value::Array(values)) if !values.is_empty() => values.as_slice(),
        _ => {
            return Err(
                "Expected dependsOn to be a task label or a non-empty array of labels".into()
            )
        }
    };
    if values.len() > MAX_NODES {
        return Err(format!("Too many dependencies (maximum {MAX_NODES})"));
    }
    if values.len() > 1 && order.is_none() {
        return Err(
            "Specify dependsOrder \"sequence\" or \"parallel\" for multiple dependencies".into()
        );
    }
    let mut seen = HashSet::new();
    values
        .iter()
        .map(|value| {
            let name = value
                .as_str()
                .filter(|s| {
                    !s.trim().is_empty() && !s.contains(char::is_control) && !s.contains("${")
                })
                .ok_or("Expected a literal task label in dependsOn")?;
            if !seen.insert(name) {
                return Err(format!("Duplicate dependency {name:?}"));
            }
            source
                .definitions
                .get(name)
                .cloned()
                .ok_or_else(|| format!("Unknown dependency {name:?} in {}", source.path.display()))
        })
        .collect()
}
