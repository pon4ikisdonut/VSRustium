//! Compile a single source's dependency graph into the exact commands shown
//! for approval. No lookups by display name or fallback to a sibling project.

use super::{task_config, Entry, Source, Task, TaskFolder, Workspace, MAX_BYTES, PLATFORM};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    mem::size_of,
    path::{Path, PathBuf},
    sync::Arc,
};

// Also bounds recursive depth, work spent merging inherited defaults and the
// number of PTYs a single approval can create.
// One bit per command when merging subtrees, including shared prerequisites.
const MAX_NODES: usize = u64::BITS as usize;
const MAX_PLAN_BYTES: usize = 4 * MAX_BYTES as usize;
pub(super) const MAX_PARALLEL: usize = 4;

pub(super) struct Plan {
    pub source: Arc<Source>,
    pub root: PathBuf,
    pub label: String,
    pub steps: Vec<Task>,
    // Number of commands scheduled as a graph, excluding the optional
    // final command. Purely sequential plans keep the original DFS order.
    pub parallel: usize,
    pub after: Vec<Vec<usize>>,
}

impl Plan {
    pub(super) fn background(&self) -> Option<&super::background::Matcher> {
        self.steps.first()?.background.as_ref()
    }

    pub(super) fn nested(&self) -> bool {
        self.parallel > MAX_PARALLEL
            || self.parallel == 1
            || self.after.iter().any(|deps| !deps.is_empty())
    }

    pub(super) fn resolve(
        entry: &Entry,
        workspace: &Workspace,
        container: Option<Arc<TaskFolder>>,
        manual_host: bool,
    ) -> Result<Arc<Self>, String> {
        let root = &entry.root(workspace).0;
        let mut graph = Graph {
            source: &entry.source,
            workspace,
            root,
            container,
            manual_host,
            visiting: HashSet::new(),
            done: HashMap::new(),
            steps: Vec::new(),
            waits: Vec::new(),
            remaining: MAX_PLAN_BYTES,
        };
        let root_node = graph.visit(&entry.task)?;
        if graph.steps.is_empty() {
            return Err("This task has no commands to run".into());
        }
        if graph.steps.iter().any(|task| task.background.is_some()) {
            if root_node.parallel
                || !root_node.has_command
                || graph.done.len() != 2
                || graph.steps.len() != 2
                || graph.steps[0].background.is_none()
                || graph.steps[1].background.is_some()
            {
                return Err("Background tasks must be the only direct dependency of a foreground command. Select the foreground task.".into());
            }
            if !super::background::SUPPORTED {
                return Err("Background tasks need managed process groups. Available on Windows, Linux and macOS.".into());
            }
        }
        let (parallel, after) = if root_node.parallel {
            let count = graph.steps.len() - usize::from(root_node.has_command);
            // A sequence may contain a parallel group *after* a command.
            // Check every non-final matcher once the whole graph is known.
            for task in &graph.steps[..count] {
                if !matches!(task.matcher, Ok(None)) {
                    return Err(format!("{:?}: Parallel plans require an empty problemMatcher on prerequisites. Set it on the final command instead.", task.label));
                }
            }
            (count, graph.schedule(count)?)
        } else {
            (0, Vec::new())
        };
        Ok(Arc::new(Self {
            source: entry.source.clone(),
            root: root.clone(),
            label: entry.label().to_owned(),
            steps: graph.steps,
            parallel,
            after,
        }))
    }

    pub(super) fn check_step(&self, step: usize) -> Result<(), String> {
        if self.root.canonicalize().map_err(|e| e.to_string())? != self.source.canonical_root {
            return Err("Task folder moved. Review the task again.".into());
        }
        self.steps[step].validate(&self.source)?;
        if self.parallel != 0 || self.background().is_some() {
            // Preflight the entire batch before opening the first terminal,
            // then verify each directory again immediately before its launch.
            let steps = if step == 0 { &self.steps[..] } else { &self.steps[step..=step] };
            for task in steps {
                let path = task.cwd.canonicalize().map_err(|e| format!("{:?}: {e}", task.cwd))?;
                if !path.starts_with(&self.source.canonical_root)
                    || Path::new(super::variables::command_path(&path)?.as_ref()) != task.cwd
                    || !path.is_dir()
                {
                    let kind = if self.parallel != 0 { "Parallel" } else { "Background" };
                    return Err(format!(
                        "{kind} plans require direct working directories in the task folder: {:?}",
                        task.cwd
                    ));
                }
            }
        }
        Ok(())
    }

    pub(super) fn launch_blocker(&self, state: &super::VsrAppState) -> Option<&'static str> {
        let test = self.source.scope == super::Group::Test;
        let background = self.background().is_some();
        if self.parallel == 0 && !test && !background {
            return None;
        }
        if state.remote.is_mounted() {
            return Some(if background {
                "Background tasks require a local workspace."
            } else if test {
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
            return Some(if background {
                "Save tasks.json and review the background task again."
            } else if test {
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
    manual_host: bool,
    visiting: HashSet<String>,
    done: HashMap<String, Branch>,
    steps: Vec<Task>,
    waits: Vec<u64>,
    remaining: usize,
}

#[derive(Clone, Copy)]
struct Branch {
    commands: u64,
    parallel: bool,
    has_command: bool,
}

struct Node {
    dependencies: Vec<Arc<Value>>,
    command: Option<Task>,
    parallel: bool,
}

impl Graph<'_> {
    fn visit(&mut self, definition: &Value) -> Result<Branch, String> {
        let label = definition["label"].as_str().ok_or("Missing task label")?;
        if let Some(branch) = self.done.get(label) {
            return Ok(*branch); // Retain every join, without duplicating any commands.
        }
        if self.visiting.len() + self.done.len() >= MAX_NODES {
            return Err(format!("A task plan may contain at most {MAX_NODES} tasks and groups"));
        }
        if !self.visiting.insert(label.to_owned()) {
            return Err(format!("Dependency cycle at task {label:?}"));
        }
        // Release the merged defaults before descending into another task.
        let Node { dependencies, command, parallel } =
            self.resolve_node(definition).map_err(|error| format!("{label:?}: {error}"))?;
        let mut branch = Branch { commands: 0, parallel, has_command: command.is_some() };
        for dependency in dependencies {
            let child = self.visit(&dependency)?;
            if !parallel {
                // Sequence gates the *entire* next subtree, except work
                // already shared with earlier siblings of this sequence.
                let new = child.commands & !branch.commands;
                for (i, waits) in self.waits.iter_mut().enumerate() {
                    if new & (1 << i) != 0 {
                        *waits |= branch.commands;
                    }
                }
            }
            branch.commands |= child.commands;
            branch.parallel |= child.parallel;
        }
        if let Some(command) = command {
            self.waits.push(branch.commands);
            branch.commands |= 1 << self.steps.len();
            self.steps.push(command);
        }
        self.visiting.remove(label);
        self.done.insert(label.to_owned(), branch);
        Ok(branch)
    }

    // A later sequence may constrain an already visited shared task.
    // Sort only after merging all edges so step zero is always runnable.
    // Keep only direct predecessors for both the review and the runner.
    fn schedule(&mut self, count: usize) -> Result<Vec<Vec<usize>>, String> {
        let final_command = self.steps.split_off(count);
        let mut pending: Vec<_> = self.steps.drain(..).enumerate().collect();
        let mut order = Vec::<usize>::new();
        let mut after = Vec::new();
        let mut ready = 0u64;
        while !pending.is_empty() {
            let Some(index) = pending.iter().position(|(id, _)| self.waits[*id] & !ready == 0)
            else {
                return Err(format!(
                    "Conflicting sequence order creates a dependency cycle. Cannot schedule {:?}.",
                    pending[0].1.label
                ));
            };
            let (id, task) = pending.remove(index);
            let mut direct = self.waits[id];
            for &prior in &order {
                if direct & (1 << prior) != 0 {
                    let inherited = self.waits[prior];
                    direct &= !inherited;
                    self.waits[id] |= inherited;
                }
            }
            after.push(
                order
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &prior)| (direct & (1 << prior) != 0).then_some(i))
                    .collect(),
            );
            ready |= 1 << id;
            order.push(id);
            self.steps.push(task);
        }
        // The root command, if present, follows the complete graph.
        self.steps.extend(final_command);
        Ok(after)
    }

    fn resolve_node(&mut self, definition: &Value) -> Result<Node, String> {
        let platform = if self.container.is_some() { "linux" } else { PLATFORM };
        let config = task_config(&self.source.defaults, definition, platform)?;
        if config.get("isWatching").is_some_and(|v| v != false)
            || config.get("isBackground").is_some_and(|v| !v.is_boolean())
        {
            return Err("Background tasks require a boolean isBackground and no isWatching.".into());
        }
        if config["isBackground"] == true {
            if !self.manual_host
                || self.container.is_some()
                || self.source.folder.is_none()
                || self.source.path != self.source.canonical_path
                || self.source.canonical_path
                    != self.source.canonical_root.join(".vscode").join("tasks.json")
            {
                return Err("Background tasks require a manually selected local .vscode/tasks.json task on the host.".into());
            }
            let explicit = |key| definition[platform].get(key).or_else(|| definition.get(key));
            if config["type"] != "process"
                || config.get("command").is_none()
                || config.get("dependsOn").is_some()
                || explicit("isBackground").is_none()
                || explicit("problemMatcher").is_none()
            {
                return Err("Background tasks require a process command, explicit isBackground and problemMatcher, and no dependencies.".into());
            }
        }
        let deps = dependencies(&config, self.source)?;
        let parallel = config["dependsOrder"] == "parallel";
        if parallel {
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
                    "Set dependsOrder \"parallel\" on the selected task or group with 2 to {MAX_PARALLEL} dependencies."
                ));
            }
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
            return Ok(Node { dependencies: deps, command: None, parallel });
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
        Ok(Node { dependencies: deps, command: Some(task), parallel })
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
