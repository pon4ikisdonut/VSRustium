//! Task execution uses the exact Dev Container selected for this workspace.
//! The CLI calculates workspaceFolder and remoteUser, including for Compose.
use super::{commands, inventory, Action, Config, Route, TerminalSpawnOptions};
use std::time::Duration;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TaskFolder {
    pub route: Route,
    pub path: String,
}

impl Route {
    async fn check_task_config(&self) -> Result<(), String> {
        let route = self.clone();
        tokio::task::spawn_blocking(move || {
            let config = Config::read(&route.root, false)
                .map_err(|e| e.to_string())?
                .ok_or("Missing devcontainer.json. Reconnect in Dev Containers.")?;
            if Route::connect(&route.root, &route.id, &config)? != route {
                return Err(
                    "Container configuration or CLI changed. Reconnect in Dev Containers.".into()
                );
            }
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())?
    }

    /// Called only after the user requests the probe, or confirms a task in
    /// the same container. Dropping the future cancels the CLI subprocess.
    pub(crate) async fn task_folder(&self) -> Result<TaskFolder, String> {
        self.check_task_config().await?;
        let list = inventory::list(&self.docker, &self.root, &self.config_path).await?;
        if !Action::Route.allowed(&list, Some(&self.id)) {
            return Err(
                "This container is no longer running for this folder. Reconnect in Dev Containers."
                    .into(),
            );
        }
        self.check_task_config().await?;
        let mut cmd =
            commands::command(&self.root, Some(self), "/bin/pwd").map_err(|e| e.to_string())?;
        cmd.current_dir(&self.root);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);
        let output = tokio::time::timeout(Duration::from_secs(15), inventory::capture(cmd))
            .await
            .map_err(|_| "Timed out reading the Dev Container folder")?
            .map_err(|_| "Could not run /bin/pwd in the selected Dev Container")?;
        let path = pwd(&output)?;
        self.check_task_config().await?;
        Ok(TaskFolder { route: self.clone(), path })
    }
}

fn pwd(bytes: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "The container path is not UTF-8")?;
    let path = text.strip_suffix("\r\n").or_else(|| text.strip_suffix('\n')).unwrap_or(text);
    if !path.starts_with('/')
        || path.len() > 4096
        || path.contains(char::is_control)
        || (path != "/" && path[1..].split('/').any(|part| matches!(part, "" | "." | "..")))
    {
        return Err("Expected one absolute POSIX folder from the container".into());
    }
    Ok(path.to_owned())
}

impl TaskFolder {
    pub(crate) fn check_command(&self, executable: &str, cwd: &str) -> Result<(), String> {
        // The first positional argument ends devcontainer CLI option parsing.
        // An executable beginning with '-' could override the pinned route.
        if executable.starts_with('-') || executable.trim().is_empty() {
            return Err("Expected an executable name or POSIX path in the container".into());
        }
        if !cwd.starts_with('/') {
            return Err("Expected an absolute POSIX directory in the container".into());
        }
        Ok(())
    }

    pub(crate) fn terminal(
        &self,
        executable: &str,
        args: &[String],
        cwd: &str,
        env: &[(String, String)],
    ) -> Result<TerminalSpawnOptions, String> {
        self.check_command(executable, cwd)?;
        let route = &self.route;
        let mut opts = commands::invocation(
            Action::Shell,
            &route.root,
            &route.docker,
            Some(&route.cli),
            Some(&route.id),
        )?;
        // Never inject task environment entries into the host CLI or Node process.
        for (key, value) in env {
            opts.args.push(format!("--remote-env={key}={value}"));
        }
        if cwd != self.path {
            // The directory and command are positional arguments to a fixed POSIX script.
            opts.args.extend([
                "/bin/sh".into(),
                "-c".into(),
                r#"cd "$1" && shift && exec "$@""#.into(),
                "vsrustium-task".into(),
                cwd.into(),
            ]);
        }
        opts.args.push(executable.to_owned());
        opts.args.extend_from_slice(args);
        Ok(opts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::fixture_route;
    use std::path::Path;

    #[test]
    fn pwd_is_one_literal_absolute_posix_path() {
        for valid in ["/", "/folder with ' spaces/Проект", "/home/a"] {
            assert_eq!(pwd(format!("{valid}\r\n").as_bytes()).unwrap(), valid);
        }
        for bad in [
            "",
            "relative",
            "/../foreign",
            "/here/./there",
            "/one\n/two",
            "c:/temp",
            "//server",
            "/a\0b",
        ] {
            assert!(pwd(bad.as_bytes()).is_err(), "{bad:?}");
        }
        assert!(pwd(&[b'/', 0xFF]).is_err());
    }

    #[tokio::test]
    async fn no_configuration_or_invalid_route_never_runs_a_local_probe() {
        let dir = tempfile::tempdir().unwrap();
        let mut route = fixture_route(dir.path());
        assert!(route.task_folder().await.unwrap_err().contains("Missing devcontainer.json"));
        let config = Config::read(dir.path(), true).unwrap().unwrap();
        route.id = "--all".into();
        assert!(Route::connect(dir.path(), &route.id, &config).is_err());
        assert!(route.task_folder().await.is_err());
    }

    #[test]
    fn terminal_pins_every_argument_and_keeps_env_off_the_host() {
        let route = fixture_route(Path::new("folder; test"));
        let folder = TaskFolder { route, path: "/project".into() };
        let args = vec!["".to_string(), "--container-id".into(), "'$(echo unsafe)'".into()];
        let vars = vec![("NODE_OPTIONS".to_owned(), "only in the container".to_owned())];
        let opts = folder.terminal("tool", &args, &folder.path, &vars).unwrap();
        assert_eq!(opts.shell.as_deref(), Some("node"));
        assert_eq!(opts.cwd.as_ref(), Some(&folder.route.root));
        assert!(opts.env.is_empty());
        assert_eq!(opts.args[5], folder.route.id);
        assert_eq!(opts.args[8], "--remote-env=NODE_OPTIONS=only in the container");
        assert_eq!(opts.args[9], "tool");
        assert_eq!(opts.args[10..], args);
        assert!(folder.terminal("--docker-path", &args, &folder.path, &vars).is_err());
        let opts = folder.terminal("tool", &args, "/project/sub dir", &vars).unwrap();
        assert_eq!(
            opts.args[9..15],
            [
                "/bin/sh",
                "-c",
                r#"cd "$1" && shift && exec "$@""#,
                "vsrustium-task",
                "/project/sub dir",
                "tool"
            ]
        );
        assert_eq!(opts.args[15..], args);
    }
}
