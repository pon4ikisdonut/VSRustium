//! Only Docker inspection is allowed before confirmation. Run fixed argv in
//! the selected instance, with no inherited Git settings or interactive input.
use super::{parse, Target};
use crate::containers::{inventory, language::transport, Config, Route};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::sync::Weak;
use tokio::process::Command;

const CHANGED: &str =
    "The project, Git configuration, Docker socket or container changed. Refresh and review again.";
const REPO: &str = "Open a repository root with its own .git directory and regular .git/config. Linked worktrees are unsupported.";
const TOOLS: &str = "Container Git check failed or reported warnings. Check repository ownership, permissions and /usr/bin/{env,timeout,stat,git}. The limit is 8 seconds per command and 512 KiB for status.";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) target: Target,
    pub(super) endpoint: String,
    pub(super) instance: transport::Instance,
    socket: (u64, u64),
    files: Files,
}

#[derive(Debug, PartialEq, Eq)]
struct Files {
    mount: String,
    config: [u8; 32],
    docker: String,
}

#[cfg(unix)]
fn identity(meta: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!("{}:{};", meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn identity(_: &std::fs::Metadata) -> String {
    unreachable!("Container Git requires a Linux host")
}

fn files(target: &Target) -> Result<Files, String> {
    let route = &target.route;
    let root = &route.root;
    if !cfg!(target_os = "linux") || root.canonicalize().as_ref().ok() != Some(root) {
        return Err("Open a single, canonical project folder on Linux.".into());
    }
    inventory::check_cli(&route.docker, root)?;
    let config = Config::read(root, false).map_err(|_| CHANGED)?.ok_or(CHANGED)?;
    if Route::connect(root, &route.id, &config)? != *route || config.language? != target.mount {
        return Err(CHANGED.into());
    }
    let git = root.join(".git");
    let dir = git.symlink_metadata().map_err(|_| REPO)?;
    if !dir.is_dir()
        || ["commondir", "config.worktree"].iter().any(|name| {
            !matches!(git.join(name).symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        })
    {
        return Err(REPO.into());
    }
    let file =
        vsr_workspace::snapshot::open_regular_nofollow(&git.join("config")).map_err(|_| REPO)?;
    let mount = identity(&root.metadata().map_err(|_| REPO)?)
        + &identity(&dir)
        + &identity(&file.metadata().map_err(|_| REPO)?);
    let mut bytes = Vec::new();
    file.take(parse::MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|_| REPO)?;
    if bytes.len() as u64 > parse::MAX_BYTES {
        return Err("The repository config exceeds 512 KiB.".into());
    }
    Ok(Files {
        mount,
        config: Sha256::digest(&bytes).into(),
        docker: identity(&route.docker.metadata().map_err(|_| CHANGED)?),
    })
}

impl Target {
    pub(super) async fn inspect(&self) -> Result<Plan, String> {
        let target = self.clone();
        let files =
            tokio::task::spawn_blocking(move || files(&target)).await.map_err(|_| CHANGED)??;
        let endpoint = transport::endpoint(&self.route.docker).await?;
        let socket = transport::socket(&endpoint, &self.route.root)?;
        let instance = self.route.inspect_mount(&endpoint, &self.mount).await?;
        Ok(Plan { target: self.clone(), endpoint, socket, instance, files })
    }
}

fn command(target: &Target, endpoint: &str) -> Result<Command, String> {
    let mut cmd = target.route.docker_command(endpoint)?;
    cmd.args([
        "exec",
        "--user",
        &target.mount.user,
        "--workdir",
        &target.mount.folder,
        &target.route.id,
        "/usr/bin/env",
        "-i",
        "PATH=/usr/bin:/bin",
        "LC_ALL=C",
        "GIT_OPTIONAL_LOCKS=0",
        "GIT_TERMINAL_PROMPT=0",
        "GIT_CONFIG_GLOBAL=/dev/null",
        "GIT_CONFIG_NOSYSTEM=1",
        "GIT_ATTR_NOSYSTEM=1",
        "GIT_ALLOW_PROTOCOL=",
        "GIT_NO_LAZY_FETCH=1",
        "GIT_NO_REPLACE_OBJECTS=1",
    ]);
    let ceiling = Path::new(&target.mount.folder).parent().and_then(Path::to_str).ok_or(CHANGED)?;
    cmd.arg(format!("GIT_CEILING_DIRECTORIES={ceiling}")).args([
        "/usr/bin/timeout",
        "-k",
        "1",
        "8",
    ]);
    Ok(cmd)
}

const STATUS: &[&str] = &[
    "/usr/bin/git",
    "--no-pager",
    "--no-optional-locks",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.untrackedCache=false",
    "-c",
    "color.ui=false",
    "-c",
    "status.submoduleSummary=false",
    "status",
    "--porcelain=v2",
    "--branch",
    "--no-ahead-behind",
    "-z",
    "--untracked-files=normal",
    "--no-renames",
    "--ignore-submodules=all",
    "--",
];

// Use Git's own config parser. Never import config values, follow includes or
// run status with project-defined clean filters or a partial clone.
fn check_keys(bytes: &[u8]) -> Result<(), String> {
    let keys = std::str::from_utf8(bytes).map_err(|_| REPO)?.strip_suffix('\0').ok_or(REPO)?;
    for key in keys.split('\0') {
        let key = key.to_ascii_lowercase();
        if key.is_empty() || !key.contains('.') {
            return Err(REPO.into());
        }
        if key.starts_with("include.")
            || key.starts_with("includeif.")
            || key.starts_with("filter.")
            || matches!(key.as_str(), "extensions.partialclone" | "core.worktree")
            || (key.starts_with("remote.") && key.ends_with(".promisor"))
        {
            return Err("Container status does not support Git config includes, filters, partial clones or redirected worktrees.".into());
        }
    }
    Ok(())
}

impl Plan {
    #[cfg(test)]
    pub(super) fn fixture(target: Target) -> Self {
        Self {
            target,
            endpoint: "unix:///var/run/docker.sock".into(),
            instance: transport::Instance { started: "2026-03-01T10:00:00Z".into(), pid: 123 },
            socket: (1, 2),
            files: Files { mount: "1:2;1:3;1:4;".into(), config: [0; 32], docker: "1:5;".into() },
        }
    }

    async fn verify(&self) -> Result<(), String> {
        if self.target.inspect().await? != *self {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    async fn run(&self, session: &Weak<()>, args: &[&str], limit: u64) -> Result<Vec<u8>, String> {
        if session.strong_count() == 0
            || transport::socket(&self.endpoint, &self.target.route.root)? != self.socket
        {
            return Err(CHANGED.into());
        }
        let mut cmd = command(&self.target, &self.endpoint)?;
        cmd.args(args);
        inventory::capture_strict(cmd, limit).await.map_err(|_| TOOLS.into())
    }

    pub(super) async fn status(&self, session: &Weak<()>) -> Result<parse::Snapshot, String> {
        self.verify().await?;
        // A Docker bind can still point at an old directory after a host rename.
        let stat = self
            .run(
                session,
                &["/usr/bin/stat", "--printf=%d:%i;", "--", ".", ".git", ".git/config"],
                256,
            )
            .await?;
        if stat != self.files.mount.as_bytes() {
            return Err("The bind mount no longer identifies this local repository.".into());
        }
        let keys = self
            .run(
                session,
                &[
                    "/usr/bin/git",
                    "--no-pager",
                    "config",
                    "--file",
                    ".git/config",
                    "--no-includes",
                    "--null",
                    "--name-only",
                    "--list",
                ],
                parse::MAX_BYTES,
            )
            .await?;
        check_keys(&keys)?;
        self.verify().await?;
        let status = self.run(session, STATUS, parse::MAX_BYTES).await?;
        self.verify().await?;
        parse::parse(&status)
    }
}

#[test]
fn container_git_only_passes_fixed_argv_and_rejects_external_filters() {
    let temp = tempfile::tempdir().unwrap();
    let target = Target {
        route: crate::containers::fixture_runner_route(&temp, "project"),
        mount: crate::containers::language::Mount {
            user: "123".into(),
            folder: "/project; echo hello".into(),
        },
    };
    let plan = Plan::fixture(target);
    let mut cmd = command(&plan.target, &plan.endpoint).unwrap();
    cmd.args(STATUS);
    let args: Vec<_> = cmd.as_std().get_args().map(|arg| arg.to_str().unwrap()).collect();
    assert_eq!(
        args[..10],
        [
            "--host",
            &plan.endpoint,
            "exec",
            "--user",
            "123",
            "--workdir",
            "/project; echo hello",
            &plan.target.route.id,
            "/usr/bin/env",
            "-i"
        ]
    );
    assert!(!args.iter().any(|a| matches!(*a, "--interactive" | "/bin/sh" | "--tty")));
    for arg in [
        "GIT_ALLOW_PROTOCOL=",
        "GIT_OPTIONAL_LOCKS=0",
        "GIT_TERMINAL_PROMPT=0",
        "GIT_NO_LAZY_FETCH=1",
        "/usr/bin/timeout",
        "/usr/bin/git",
        "core.fsmonitor=false",
        "core.hooksPath=/dev/null",
        "--no-optional-locks",
        "status",
        "--ignore-submodules=all",
        "--untracked-files=normal",
        "--no-renames",
        "-z",
    ] {
        assert!(args.contains(&arg), "{arg}");
    }
    check_keys(b"core.filemode\0remote.origin.url\0branch.main.remote\0").unwrap();
    for key in [
        "fIlTer.abc.clean",
        "include.path",
        "IncludeIf.gitdir:/foo.path",
        "remote.origin.promisor",
        "extensions.partialClone",
        "core.worktree",
    ] {
        assert!(check_keys(format!("core.filemode\0{key}\0").as_bytes()).is_err());
    }
    assert!(check_keys(b"filter.x.clean").is_err());
}
