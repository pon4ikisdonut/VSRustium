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

pub(super) struct Plan {
    pub source: Arc<Source>,
    pub root: PathBuf,
    pub label: String,
    pub steps: Vec<Task>,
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
        }))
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
    if order.is_some_and(|v| v != "sequence") {
        return Err(
            "Only dependsOrder \"sequence\" is supported. Parallel tasks cannot run.".into()
        );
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
        return Err("Specify dependsOrder \"sequence\" for multiple dependencies".into());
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
