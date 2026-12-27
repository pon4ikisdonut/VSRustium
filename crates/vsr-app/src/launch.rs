//! Local, single-folder launch configurations. Only explicit starts resolve variables.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use vsr_lsp::{DapLaunchConfig, DebugAdapterSpec, DEFAULT_DEBUG_ADAPTERS};

const MAX_LAUNCH_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Selection {
    #[default]
    Automatic,
    Manual,
    Named(String),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct LaunchProfiles {
    pub names: Vec<String>,
    pub selection: Selection,
    pub error: Option<String>,
}

impl LaunchProfiles {
    pub fn reload(&mut self, workspace: Option<&Path>) {
        let _ = self.read(workspace);
    }

    fn read(&mut self, workspace: Option<&Path>) -> Result<Vec<Value>, String> {
        self.names.clear();
        self.error = None;
        let configs = match read_configs(workspace) {
            Ok(configs) => configs,
            Err(error) => {
                self.error = Some(error.clone());
                return Err(error);
            }
        };
        self.names = configs
            .iter()
            .filter_map(|config| config["name"].as_str().map(str::to_owned))
            .collect();
        if self.selection == Selection::Automatic {
            if let Some(first) = self.names.first() {
                self.selection = Selection::Named(first.clone());
            }
        }
        Ok(configs)
    }

    /// Re-read before starting so a deleted or renamed profile cannot run stale data.
    pub fn resolve(
        &mut self,
        workspace: Option<&Path>,
        file: Option<&Path>,
    ) -> Result<Option<(&'static DebugAdapterSpec, DapLaunchConfig)>, String> {
        if self.selection == Selection::Manual {
            return Ok(None);
        }
        let configs = self.read(workspace)?;
        let Selection::Named(name) = &self.selection else {
            return Ok(None);
        };
        let config = configs
            .iter()
            .find(|config| config["name"].as_str() == Some(name))
            .ok_or_else(|| {
                format!("Launch configuration '{name}' is missing. Select another configuration.")
            })?;
        let root = workspace.ok_or("Open a workspace to use launch.json")?;
        resolve_config(config, root, file).map(Some).map_err(|error| format!("{name}: {error}"))
    }
}

fn read_configs(workspace: Option<&Path>) -> Result<Vec<Value>, String> {
    let Some(root) = workspace else { return Ok(Vec::new()) };
    let path = root.join(".vscode/launch.json");
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("launch.json: {error}")),
    };
    if !metadata.is_file() {
        return Err("launch.json must be a regular file".to_owned());
    }
    let file = std::fs::File::open(&path).map_err(|error| format!("launch.json: {error}"))?;
    let mut text = String::new();
    file.take(MAX_LAUNCH_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|error| format!("launch.json: {error}"))?;
    if text.len() as u64 > MAX_LAUNCH_BYTES {
        return Err("launch.json exceeds 1 MiB".to_owned());
    }
    let document =
        vsr_config::parse_jsonc_value(&text).map_err(|error| format!("launch.json: {error}"))?;
    let Value::Array(configs) = document["configurations"].clone() else {
        return Err("launch.json: expected a configurations array".to_owned());
    };
    let mut names = std::collections::HashSet::new();
    for (index, config) in configs.iter().enumerate() {
        let name = config["name"]
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(|| format!("launch.json: configuration {} needs a name", index + 1))?;
        if !names.insert(name) {
            return Err(format!("launch.json: duplicate name '{name}'"));
        }
    }
    Ok(configs)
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

fn resolve_config(
    value: &Value,
    root: &Path,
    file: Option<&Path>,
) -> Result<(&'static DebugAdapterSpec, DapLaunchConfig), String> {
    let fields = value.as_object().ok_or("Expected a launch configuration object")?;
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
    let expand = |text: &str| expand_variables(text, root, file);
    let path = |text: &str| -> Result<PathBuf, String> {
        let value = expand(text)?;
        if value.trim().is_empty() {
            return Err("Empty launch path".to_owned());
        }
        let path = root.join(value);
        if !path.is_absolute() || path.to_str().is_none() {
            return Err("Expected an absolute UTF-8 launch path".to_owned());
        }
        Ok(path)
    };
    let program = path(required(fields, "program")?)?;
    let cwd = match fields.get("cwd") {
        Some(_) => path(required(fields, "cwd")?)?,
        None => root.to_path_buf(),
    };
    let mut args = Vec::new();
    if let Some(values) = fields.get("args") {
        for arg in values.as_array().ok_or("Expected an array of strings for 'args'")? {
            args.push(expand(arg.as_str().ok_or("Expected a string in 'args'")?)?);
        }
    }
    let mut env = Vec::new();
    if let Some(values) = fields.get("env") {
        for (key, value) in values.as_object().ok_or("Expected an object for 'env'")? {
            if key.is_empty() || key.contains(['=', '\0']) || key.contains("${") {
                return Err("Invalid environment variable name".to_owned());
            }
            env.push((key.clone(), expand(value.as_str().ok_or("Expected a string in 'env'")?)?));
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

pub(crate) fn expand_variables(
    text: &str,
    root: &Path,
    file: Option<&Path>,
) -> Result<String, String> {
    let mut output = String::new();
    let mut rest = text;
    while let Some((prefix, tail)) = rest.split_once("${") {
        output.push_str(prefix);
        let (key, next) = tail.split_once('}').ok_or("Unterminated launch variable")?;
        rest = next;
        let active_file = || {
            file.filter(|path| path.is_absolute())
                .ok_or_else(|| format!("'${{{key}}}' requires an active file with a path"))
        };
        let path = match key {
            "workspaceFolder" => root,
            "workspaceFolderBasename" => {
                Path::new(root.file_name().ok_or("Workspace has no basename")?)
            }
            "file" => active_file()?,
            "fileDirname" => active_file()?.parent().ok_or("File has no parent directory")?,
            "fileBasename" => Path::new(active_file()?.file_name().ok_or("File has no basename")?),
            "fileBasenameNoExtension" => {
                Path::new(active_file()?.file_stem().ok_or("File has no stem")?)
            }
            "fileExtname" => {
                if let Some(ext) = active_file()?.extension() {
                    output.push('.');
                    output.push_str(ext.to_str().ok_or("Expected a UTF-8 file extension")?);
                }
                continue;
            }
            "relativeFile" | "relativeFileDirname" => {
                let relative = active_file()?
                    .strip_prefix(root)
                    .map_err(|_| "Active file is outside the workspace")?;
                if key == "relativeFileDirname" {
                    relative.parent().ok_or("File has no parent directory")?
                } else {
                    relative
                }
            }
            "pathSeparator" | "/" => {
                output.push(std::path::MAIN_SEPARATOR);
                continue;
            }
            _ => return Err(format!("Unsupported launch variable '${{{key}}}'")),
        };
        output.push_str(path.to_str().ok_or("Expected a UTF-8 path")?);
    }
    output.push_str(rest);
    if output.contains('\0') {
        return Err("Launch strings cannot contain NUL".to_owned());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn workspace(contents: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("workspace");
        std::fs::create_dir(root.path().join(".vscode")).expect("settings folder");
        std::fs::write(root.path().join(".vscode/launch.json"), contents).expect("launch settings");
        root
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
        let mut profiles = LaunchProfiles::default();
        profiles.reload(Some(root));
        assert_eq!(profiles.names, ["Attach", "Run"]);
        assert!(profiles.resolve(Some(root), Some(&file)).expect_err("attach").contains("attach"));
        profiles.selection = Selection::Named("Run".into());
        let (adapter, config) =
            profiles.resolve(Some(root), Some(&file)).expect("resolve").expect("profile");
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
        profiles.reload(Some(root));
        assert!(profiles.resolve(Some(root), None).expect("manual").is_none());
    }

    #[test]
    fn renamed_or_invalid_file_cannot_launch_stale_data() {
        let dir = workspace(
            r#"{"configurations":[{"name":"First","type":"debugpy","request":"launch","program":"main.py"}]}"#,
        );
        let root = dir.path();
        let path = root.join(".vscode/launch.json");
        let mut profiles = LaunchProfiles::default();
        profiles.reload(Some(root));
        let (adapter, config) =
            profiles.resolve(Some(root), None).expect("resolve").expect("profile");
        assert_eq!(adapter.command, "debugpy-adapter");
        assert_eq!(config.program, root.join("main.py"));
        assert_eq!(config.cwd, Some(root.to_path_buf()));
        std::fs::write(&path, r#"{"configurations":[{"name":"Next"}]}"#).expect("update");
        assert!(profiles.resolve(Some(root), None).expect_err("stale").contains("First"));
        assert_eq!(profiles.names, ["Next"]);
        for invalid in ["{", "{}", r#"{"configurations":[{"name":"x"},{"name":"x"}]}"#] {
            std::fs::write(&path, invalid).expect("update");
            assert!(profiles.resolve(Some(root), None).is_err());
            assert!(profiles.names.is_empty());
            assert!(profiles.error.is_some());
        }
        std::fs::remove_file(&path).expect("delete");
        assert!(profiles.resolve(Some(root), None).is_err());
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
            ("preLaunchTask", json!("build")),
            ("debugServer", json!(1234)),
            ("windows", json!({})),
        ] {
            let mut invalid_config = config.clone();
            invalid_config[field] = invalid;
            assert!(resolve_config(&invalid_config, dir.path(), None).is_err(), "{field}");
        }
    }

    #[test]
    fn expansion_is_literal_and_never_runs_commands() {
        let dir = tempfile::tempdir().expect("workspace");
        let root = dir.path();
        let file = root.join("${command:bad}.rs");
        assert_eq!(
            expand_variables("${fileBasename}", root, Some(&file)).expect("literal"),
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
            assert!(expand_variables(text, root, None).is_err(), "{text}");
        }
        let other = tempfile::tempdir().expect("other workspace");
        assert!(
            expand_variables("${relativeFile}", root, Some(&other.path().join("main.rs"))).is_err()
        );
    }
}
