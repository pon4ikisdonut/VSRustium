//! Opt-in test for a Linux host with a local Docker daemon and @devcontainers/cli.
//! No commands are sent without an explicit VSRUSTIUM_TEST_DEVCONTAINER=1.
use super::*;
use anyhow::{ensure, Context as _, Result};
use serde_json::json;
use std::process::{Command, Stdio};

pub(super) struct Fixture {
    pub(super) docker: PathBuf,
    pub(super) root: PathBuf,
    pub(super) label: String,
    pub(super) armed: bool,
}

impl Fixture {
    // Match both a unique label supplied in runArgs and the exact temporary
    // folder. Never pass a container name, short ID or wildcard to rm.
    pub(super) fn owned(&self) -> Result<Vec<String>> {
        let output = Command::new(&self.docker)
            .args(["container", "ls", "--all", "--quiet", "--no-trunc", "--filter"])
            .arg(format!("label={}", self.label))
            .arg("--filter")
            .arg(format!("label=devcontainer.local_folder={}", self.root.display()))
            .stdin(Stdio::null())
            .output()?;
        ensure!(output.status.success(), "Docker could not verify fixture ownership");
        let ids = String::from_utf8(output.stdout)?.lines().map(str::to_owned).collect::<Vec<_>>();
        ensure!(ids.iter().all(|id| commands::valid_id(id)), "Unexpected Docker ID");
        Ok(ids)
    }

    pub(super) fn remove(&self) -> Result<()> {
        for id in self.owned()? {
            let status = Command::new(&self.docker)
                .args(["container", "rm", "--force", &id])
                .stdin(Stdio::null())
                .status()?;
            ensure!(status.success(), "Fixture cleanup failed for {id}");
        }
        Ok(())
    }

    pub(super) fn run(&self, cli: &Cli, action: Action, id: Option<&str>) -> Result<()> {
        if action != Action::Up {
            ensure!(
                self.owned()?.as_slice() == [id.context("Missing fixture ID")?],
                "Fixture identity changed"
            );
        }
        let opts = commands::terminal(action, &self.root, &self.docker, Some(cli), id)
            .map_err(anyhow::Error::msg)?;
        let output = Command::new(opts.shell.context("Missing CLI")?)
            .args(opts.args)
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .output()?;
        ensure!(
            output.status.success(),
            "{action:?}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    pub(super) async fn route(&self, config: &Config, expected: &str) -> Result<Route> {
        let entries = inventory::list(&self.docker, &self.root, &config.path)
            .await
            .map_err(anyhow::Error::msg)?;
        ensure!(entries.len() == 1, "Expected one project container, got {entries:?}");
        let entry = &entries[0];
        ensure!(
            entry.state == expected && self.owned()?.as_slice() == [entry.id.as_str()],
            "Unexpected container or state: {entry:?}"
        );
        Route::connect(&self.root, &entry.id, config).map_err(anyhow::Error::msg)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Err(error) = self.remove() {
            eprintln!("Could not clean up disposable project {}: {error}", self.root.display());
        }
    }
}

async fn check_shell(route: &Route) -> Result<()> {
    let output = exec(&route.root, Some(route), "/bin/sh")?
        .args([
            "-c",
            r#"test -f /.dockerenv && test "$PWD" = /workspace && cat from-host > from-container"#,
        ])
        .stdin(Stdio::null())
        .output()
        .await?;
    ensure!(
        output.status.success(),
        "Container shell failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    ensure!(fs::read_to_string(route.root.join("from-container"))? == "workspace files survive");
    Ok(())
}

#[tokio::test]
async fn disposable_docker_project() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_DEVCONTAINER").as_deref() != Ok("1") {
        return Ok(());
    }
    let temp = tempfile::Builder::new().prefix("vsrustium-devcontainer-").tempdir()?;
    // Let the real CLI and VSRustium resolve the same variable independently.
    // The existing shell, task and language checks expect exactly /workspace.
    let root = temp.path().canonicalize()?.join("workspace");
    fs::create_dir(&root)?;
    let label = format!(
        "vsrustium.test={}-{}",
        std::process::id(),
        temp.path().file_name().context("Missing temporary project")?.to_string_lossy()
    );
    let path = config(&root, true)?.context("Missing fixture configuration")?;
    fs::write(root.join(".devcontainer/lsp-fixture"), language::live::SERVER)?;
    fs::write(
        &path,
        serde_json::to_vec_pretty(&json!({
            "name":"VSRustium disposable project",
            "image":"debian:bookworm-slim",
            "runArgs":["--label",label],
            "remoteUser":"root",
            "updateRemoteUserUID":false,
            "workspaceMount":"source=${localWorkspaceFolder},target=/${localWorkspaceFolderBasename},type=bind",
            "workspaceFolder":"/${localWorkspaceFolderBasename}",
            "postCreateCommand":["/usr/bin/install","-m","755","/workspace/.devcontainer/lsp-fixture","/usr/local/bin/pyright-langserver"],
            "postAttachCommand":["/bin/sh","-c","printf attached > /workspace/attached"]
        }))?,
    )?;
    fs::write(root.join("from-host"), "workspace files survive")?;
    let cfg = Config::read(&root, false)?.context("Missing test configuration")?;
    let cli = cfg.cli.clone().context("Dev Container CLI is missing")?;
    let mut fixture = Fixture {
        docker: cfg.docker.clone().context("Docker CLI is missing")?,
        root,
        label,
        armed: false,
    };
    ensure!(fixture.owned()?.is_empty(), "Unexpected pre-existing fixture");
    fixture.armed = true;
    fixture.run(&cli, Action::Up, None)?;
    let first = fixture.route(&cfg, "running").await?;
    let published =
        ports::inspect(&first.root, &cfg, &first.id).await.map_err(anyhow::Error::msg)?;
    ensure!(published.rows.is_empty(), "A fixture without published ports reported a mapping");
    check_shell(&first).await?;
    crate::tasks::check_live_tasks(&first).await?;
    let route = first.clone();
    let language = tokio::task::spawn_blocking(move || language::live::check(route)).await??;
    let owner = Arc::new(());
    let session = Arc::downgrade(&owner);
    let original = fs::read(&path)?;
    let mut changed = original.clone();
    changed.push(b'\n');
    fs::write(&path, changed)?;
    let stale = first.task_folder().await;
    ensure!(language.spawn(&session).await.is_err(), "LSP accepted a changed configuration");
    fs::write(&path, original)?;
    ensure!(stale.is_err(), "Task probe accepted a changed configuration");
    let marker = fixture.root.join("attached");
    if marker.is_file() {
        fs::remove_file(&marker)?;
    }
    fixture.run(&cli, Action::Lifecycle, Some(&first.id))?;
    ensure!(fs::read_to_string(&marker)? == "attached", "Lifecycle command did not run");
    fixture.run(&cli, Action::Stop, Some(&first.id))?;
    let stopped = fixture.route(&cfg, "exited").await?;
    ensure!(first == stopped);
    ensure!(
        ports::inspect(&first.root, &cfg, &first.id).await.is_err(),
        "Stopped container returned ports"
    );
    ensure!(first.task_folder().await.is_err(), "Task probe accepted a stopped container");
    ensure!(language.spawn(&session).await.is_err(), "LSP accepted a stopped container");
    let disconnected = exec(&first.root, Some(&first), "/bin/sh")?
        .args(["-c", "exit 0"])
        .stdin(Stdio::null())
        .output()
        .await?;
    ensure!(!disconnected.status.success(), "Stopped container unexpectedly accepted a command");
    fixture.run(&cli, Action::Start, Some(&first.id))?;
    ensure!(first == fixture.route(&cfg, "running").await?);
    check_shell(&first).await?;
    fixture.run(&cli, Action::Rebuild, Some(&first.id))?;
    let rebuilt = fixture.route(&cfg, "running").await?;
    ensure!(rebuilt.id != first.id, "Rebuild reused the old container");
    ensure!(first.task_folder().await.is_err(), "Task probe followed a replacement container");
    ensure!(language.spawn(&session).await.is_err(), "LSP followed a replacement container");
    check_shell(&rebuilt).await?;
    fixture.remove()?;
    ensure!(fixture.owned()?.is_empty());
    fixture.armed = false;
    println!("Verified discovery, shell, tasks, container LSP document updates and diagnostics, lifecycle, stop, disconnect, start, rebuild, bind mount and cleanup.");
    Ok(())
}
