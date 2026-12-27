//! Explicit, single-folder tasks. The preview and terminal share one resolved command.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Context, Id};
use serde_json::Value;
use vsr_core::NotificationLevel;
use vsr_terminal::TerminalSpawnOptions;

use crate::state::{Overlay, PanelTab, VsrAppState};

const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Clone)]
struct Picker {
    root: PathBuf,
    file: Option<PathBuf>,
    tasks: Arc<[Value]>,
    defaults: Arc<Value>,
    selected: usize,
    preview: Result<Arc<Task>, String>,
    build_only: bool,
}

struct Task {
    label: String,
    executable: String,
    args: Vec<String>,
    cwd: PathBuf,
    env: Vec<(String, String)>,
}

const PLATFORM: &str = if cfg!(windows) {
    "windows"
} else if cfg!(target_os = "macos") {
    "osx"
} else {
    "linux"
};

// Resolve only the selected entry. Duplicating global options for every task
// could turn a small tasks.json into a very large allocation.
fn task_config(defaults: &Value, task: &Value, platform: &str) -> Result<Value, String> {
    let mut result = serde_json::json!({});
    for source in [defaults, task] {
        for layer in std::iter::once(source).chain(source.get(platform)) {
            if !layer.is_object() {
                return Err(format!("Expected task and {platform} settings to be objects"));
            }
            for key in ["type", "command", "args", "dependsOn"] {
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

fn read_tasks(root: &Path) -> Result<(Value, Vec<Value>), String> {
    let path = root.join(".vscode/tasks.json");
    let metadata = path.metadata().map_err(|error| format!("{}: {error}", path.display()))?;
    if !metadata.is_file() {
        return Err("tasks.json must be a regular file".into());
    }
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut text = String::new();
    file.take(MAX_BYTES + 1).read_to_string(&mut text).map_err(|error| error.to_string())?;
    if text.len() as u64 > MAX_BYTES {
        return Err("tasks.json exceeds 1 MiB".into());
    }
    let mut document = vsr_config::parse_jsonc_value(&text).map_err(|error| error.to_string())?;
    if document["version"] != "2.0.0" {
        return Err("Expected tasks.json version 2.0.0".into());
    }
    let Value::Array(tasks) = document["tasks"].take() else {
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

impl Picker {
    fn load(root: PathBuf, file: Option<PathBuf>, build_only: bool) -> Result<Self, String> {
        let (defaults, mut tasks) = read_tasks(&root)?;
        if build_only {
            tasks.retain(|task| task["group"] == "build" || task["group"]["kind"] == "build");
        }
        if tasks.is_empty() {
            return Err(if build_only {
                "No build tasks in tasks.json"
            } else {
                "No tasks in tasks.json"
            }
            .into());
        }
        let selected =
            tasks.iter().position(|task| task["group"]["isDefault"] == true).unwrap_or(0);
        let preview =
            Task::resolve(&defaults, &tasks[selected], &root, file.as_deref()).map(Arc::new);
        Ok(Self {
            root,
            file,
            defaults: Arc::new(defaults),
            tasks: tasks.into(),
            selected,
            preview,
            build_only,
        })
    }

    fn select(&mut self, index: usize) {
        self.selected = index;
        self.preview =
            Task::resolve(&self.defaults, &self.tasks[index], &self.root, self.file.as_deref())
                .map(Arc::new);
    }
}

impl Task {
    fn resolve(
        defaults: &Value,
        task: &Value,
        root: &Path,
        file: Option<&Path>,
    ) -> Result<Self, String> {
        let task = task_config(defaults, task, PLATFORM)?;
        if task.get("dependsOn").is_some() {
            return Err("Unsupported task option dependsOn".into());
        }
        let mut remaining = MAX_BYTES as usize;
        let mut expand = |value: &Value| {
            let text = value.as_str().ok_or("Expected a string")?;
            let expanded = crate::launch::expand_variables(text, root, file)?;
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
        let cwd = match options.get("cwd") {
            Some(value) => root.join(expand(value)?),
            None => root.to_owned(),
        };
        if !cwd.is_dir() {
            return Err(format!("Task directory does not exist: {}", cwd.display()));
        }
        let mut env = Vec::new();
        if let Some(value) = options.get("env") {
            for (key, value) in value.as_object().ok_or("Expected an env object")? {
                if key.is_empty() || key.contains(['=', '\0']) {
                    return Err("Invalid task environment variable name".into());
                }
                env.push((key.clone(), expand(value)?));
            }
        }
        let (executable, args) = match task["type"].as_str() {
            Some("process") => (command, args),
            Some("shell") if cfg!(windows) => {
                let mut script = command;
                for arg in args {
                    script.push_str(" '");
                    script.push_str(&arg.replace('\'', "''"));
                    script.push('\'');
                }
                ("powershell.exe".into(), vec!["-NoProfile".into(), "-Command".into(), script])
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
        Ok(Self {
            label: task["label"].as_str().ok_or("Missing task label")?.to_owned(),
            executable,
            args,
            cwd,
            env,
        })
    }

    fn run(&self, state: &mut VsrAppState) {
        let (rows, cols) = state.terminal_last_size;
        let mut options = TerminalSpawnOptions::default()
            .with_size(rows.max(4), cols.max(10))
            .with_shell(self.executable.clone())
            .with_args(self.args.clone())
            .with_cwd(self.cwd.clone());
        options.env.clone_from(&self.env);
        if let Some(cb) = &state.repaint_cb {
            options = options.with_on_output(Arc::clone(cb));
        }
        match state.terminal_manager.create(options, Some(self.label.clone())) {
            Ok(_) => {
                state.panel_visible = true;
                state.active_panel_tab = PanelTab::Terminal;
                state.terminal_focused = true;
                state.editor_focused = false;
                state.debug_console_focused = false;
                state.terminal_selection = None;
                state.terminal_selecting = false;
            }
            Err(error) => {
                state.toast(NotificationLevel::Error, format!("Task failed to start: {error}"))
            }
        }
    }
}

fn id() -> Id {
    Id::new("workspace_task_picker")
}

pub(crate) fn is_open(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp::<Picker>(id()).is_some())
}

pub(crate) fn open(state: &mut VsrAppState, ctx: &Context, build_only: bool) {
    ctx.data_mut(|data| data.remove::<Picker>(id()));
    state.overlay = Overlay::None;
    ctx.memory_mut(|memory| memory.stop_text_input());
    let result = state
        .workspace_root
        .clone()
        .ok_or_else(|| "Open a folder to run tasks".to_owned())
        .and_then(|root| {
            Picker::load(root, state.active_doc().and_then(|doc| doc.path.clone()), build_only)
        });
    match result {
        Ok(picker) => ctx.data_mut(|data| data.insert_temp(id(), picker)),
        Err(error) => state.toast(NotificationLevel::Error, error),
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    let Some(mut picker) = ctx.data(|data| data.get_temp::<Picker>(id())) else { return };
    let dialog = egui::Modal::new(id()).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 70.0).clamp(170.0, 480.0));
        ui.heading(if picker.build_only { "Run Build Task" } else { "Run Task" });
        ui.label(picker.root.join(".vscode/tasks.json").display().to_string());
        ui.separator();
        let height = (ctx.screen_rect().height() - 180.0).max(80.0);
        egui::ScrollArea::vertical().id_salt("tasks").max_height(height * 0.35).show(ui, |ui| {
            for index in 0..picker.tasks.len() {
                let label = picker.tasks[index]["label"].as_str().unwrap_or_default();
                if ui.selectable_label(index == picker.selected, label).clicked() {
                    picker.select(index);
                }
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().id_salt("preview").max_height(height * 0.65).show(ui, |ui| {
            match &picker.preview {
                Ok(task) => {
                    ui.monospace(format!("{:?} {:?}", task.executable, task.args));
                    ui.label(format!("Working directory  {:?}", task.cwd));
                    for (key, value) in &task.env {
                        ui.monospace(format!("{key:?} = {value:?}"));
                    }
                }
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            let run = ui.add_enabled(picker.preview.is_ok(), egui::Button::new("Run")).clicked();
            (run, ui.button("Cancel").clicked())
        })
        .inner
    });
    let (run, cancel) = dialog.inner;
    if run || cancel || dialog.should_close() || state.workspace_root.as_ref() != Some(&picker.root)
    {
        ctx.data_mut(|data| data.remove::<Picker>(id()));
        if run && state.workspace_root.as_ref() == Some(&picker.root) {
            if let Ok(task) = picker.preview {
                task.run(state);
            }
        }
    } else {
        ctx.data_mut(|data| data.insert_temp(id(), picker));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        let picker = Picker::load(root.path().to_owned(), Some(file), true).unwrap();
        assert_eq!(picker.tasks.len(), 2);
        let task = picker.preview.unwrap();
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
        let picker = Picker::load(root.path().to_owned(), None, false).unwrap();
        let task = picker.preview.unwrap();
        assert_eq!(task.executable, "cargo");
        assert_eq!(task.args, ["check"]);
        assert_eq!(task.cwd, root.path().join(".vscode"));
        assert_eq!(task.env[0].1, root.path().to_str().unwrap());
    }

    #[test]
    fn rejects_invalid_and_unsupported_tasks() {
        let root = workspace(r#"{"version":"2.0.0","tasks":[{"label":"A"},{"label":"A"}]}"#);
        assert!(read_tasks(root.path()).is_err());
        for task in [
            json!({"label":"A","type":"process","command":"echo","args":[false]}),
            json!({"label":"A","type":"shell","command":"echo","dependsOn":"B"}),
            json!({"label":"A","type":"shell","command":"${file}"}),
            json!({"label":"A","type":"shell","command":"${command:other}"}),
        ] {
            assert!(Task::resolve(&json!({}), &task, root.path(), None).is_err());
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
        open(&mut state, &ctx, false);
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
                &json!({}),
                &json!({
                    "label": "Print", "type": kind, "command": "/usr/bin/printf",
                    "args": ["%s", argument]
                }),
                root.path(),
                None,
            )
            .unwrap();
            task.run(&mut state);
            let session = &state.terminal_manager.active().unwrap().session;
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline && !session.plain_text().contains(argument) {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(session.plain_text().contains(argument));
        }
        state.terminal_manager.close_all();
    }
}
