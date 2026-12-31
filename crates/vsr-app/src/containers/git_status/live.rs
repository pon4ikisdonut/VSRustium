//! Opt-in. Use a preloaded local image, a unique ownership label, and a
//! disposable bind mount. The application never invokes the host's Git.
use super::Target;
use crate::containers::{inventory, language::transport, live::Fixture, Action, Config};
use anyhow::{ensure, Context, Result};
use serde_json::json;
use std::fs;
use std::process::{Command, Stdio};
use std::sync::Arc;

#[tokio::test]
async fn disposable_container_git_status() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_DEVCONTAINER").as_deref() != Ok("1") {
        return Ok(());
    }
    let Ok(image) = std::env::var("VSRUSTIUM_TEST_CONTAINER_GIT_IMAGE") else {
        return Ok(());
    };
    ensure!(!image.is_empty() && !image.starts_with('-') && !image.contains(char::is_whitespace));
    let temp = tempfile::Builder::new().prefix("vsrustium-devgit-").tempdir()?;
    let root = temp.path().canonicalize()?;
    ensure!(!root.to_string_lossy().contains(','));
    let name = root.file_name().context("Missing project name")?.to_string_lossy();
    let label = format!("vsrustium.git={name}");
    let destination = format!("/workspaces/{name}");
    let uid = rustix::process::geteuid().as_raw().to_string();
    fs::write(
        root.join(".devcontainer.json"),
        serde_json::to_vec(&json!({
            "image":image,
            "remoteUser":uid,
            "workspaceMount":"source=${localWorkspaceFolder},destination=/workspaces/${localWorkspaceFolderBasename},type=bind",
            "workspaceFolder":"/workspaces/${localWorkspaceFolderBasename}",
        }))?,
    )?;
    let git = |args: &[&str]| -> Result<()> {
        let status = Command::new("/usr/bin/git")
            .current_dir(&root)
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ALLOW_PROTOCOL", "")
            .stdin(Stdio::null())
            .args(args)
            .status()?;
        ensure!(status.success(), "Fixture repository setup failed");
        Ok(())
    };
    git(&["init", "--initial-branch=main", "--template="])?;
    fs::write(root.join("tracked.txt"), "staged")?;
    git(&["add", "--", ".devcontainer.json", "tracked.txt"])?;
    fs::write(root.join("tracked.txt"), "also modified")?;
    fs::write(root.join("untracked file"), "new")?;
    let index = fs::read(root.join(".git/index"))?;
    let config = Config::read(&root, false)?.context("Missing configuration")?;
    let cli = config.cli.as_ref().context("Dev Container CLI required")?;
    let docker = config.docker.clone().context("Docker CLI required")?;
    inventory::check_cli(&docker, &root).map_err(anyhow::Error::msg)?;
    let endpoint = transport::endpoint(&docker).await.map_err(anyhow::Error::msg)?;
    transport::socket(&endpoint, &root).map_err(anyhow::Error::msg)?;
    let mut fixture = Fixture { root: root.clone(), docker, label, armed: false };
    ensure!(fixture.owned()?.is_empty());
    fixture.armed = true;
    let status = Command::new(&fixture.docker)
        .stdin(Stdio::null())
        .env_remove("DOCKER_CONTEXT")
        .env_remove("DOCKER_HOST")
        .args([
            "--host",
            &endpoint,
            "run",
            "--detach",
            "--pull=never",
            "--network=none",
            "--stop-timeout=1",
            "--label",
            &fixture.label,
            "--label",
        ])
        .arg(format!("devcontainer.local_folder={}", root.display()))
        .arg("--label")
        .arg(format!("devcontainer.config_file={}", config.path.display()))
        .arg("--mount")
        .arg(format!("type=bind,source={},destination={destination}", root.display()))
        .args(["--entrypoint", "/usr/bin/sleep", &image, "180"])
        .status()?;
    ensure!(status.success(), "Cannot start the local Git image");
    let target = Target {
        route: fixture.route(&config, "running").await?,
        mount: config.language.clone().map_err(anyhow::Error::msg)?,
    };
    ensure!(target.mount.folder == destination);
    let owner = Arc::new(());
    let session = Arc::downgrade(&owner);
    let plan = target.inspect().await.map_err(anyhow::Error::msg)?;
    let report = plan.status(&session).await.map_err(anyhow::Error::msg)?;
    ensure!(report.head == "main · no commits");
    ensure!(report.staged == ["A  .devcontainer.json", "A  tracked.txt"]);
    ensure!(report.worktree == ["M  tracked.txt"]);
    ensure!(report.untracked == ["untracked file"]);
    ensure!(fs::read(root.join(".git/index"))? == index);
    let id = &target.route.id;
    fixture.run(cli, Action::Stop, Some(id))?;
    ensure!(plan.status(&session).await.is_err(), "Accepted a stopped instance");
    fixture.run(cli, Action::Start, Some(id))?;
    ensure!(target.route == fixture.route(&config, "running").await?);
    ensure!(plan.status(&session).await.is_err(), "Accepted an old review after restart");
    let fresh = target.inspect().await.map_err(anyhow::Error::msg)?;
    fresh.status(&session).await.map_err(anyhow::Error::msg)?;
    git(&["config", "--local", "filter.fixture.clean", "false"])?;
    ensure!(fresh.status(&session).await.is_err(), "Accepted a replaced Git config");
    let blocked = target.inspect().await.map_err(anyhow::Error::msg)?;
    let reason = blocked.status(&session).await.unwrap_err();
    ensure!(reason.contains("filters"), "{reason}");
    ensure!(fs::read(root.join(".git/index"))? == index);
    fixture.remove()?;
    ensure!(fixture.owned()?.is_empty());
    fixture.armed = false;
    Ok(())
}
