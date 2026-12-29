//! Build literal argv for the Docker and Dev Container CLIs. No shell is involved.
use super::{Action, Route};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use tokio::process::Command;
use vsr_terminal::TerminalSpawnOptions;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Cli {
    pub program: PathBuf,
    // npm on Windows installs a .cmd wrapper. Pass its script to Node directly
    // so the user's path and test names never pass through cmd.exe.
    pub script: Option<PathBuf>,
}

fn search_paths() -> impl Iterator<Item = PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).filter(|p| p.is_absolute()).collect::<Vec<_>>().into_iter()
}

fn binary(name: &str) -> Option<PathBuf> {
    let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    search_paths().map(|dir| dir.join(&name)).find(|path| path.is_file())
}

pub(super) fn docker() -> Option<PathBuf> {
    binary("docker")
}

impl Cli {
    pub fn discover() -> Option<Self> {
        #[cfg(not(windows))]
        {
            binary("devcontainer").map(|program| Self { program, script: None })
        }
        #[cfg(windows)]
        {
            for dir in search_paths() {
                let program = dir.join("devcontainer.exe");
                if program.is_file() {
                    return Some(Self { program, script: None });
                }
                if !dir.join("devcontainer.cmd").is_file() {
                    continue;
                }
                let modules = if dir.file_name() == Some(OsStr::new(".bin")) {
                    dir.parent()?.to_owned()
                } else {
                    dir.join("node_modules")
                };
                let script = modules.join("@devcontainers/cli/devcontainer.js");
                if script.is_file() {
                    return Some(Self { program: binary("node")?, script: Some(script) });
                }
            }
            None
        }
    }
}

// Docker labels and Node's path.resolve use regular drive / UNC spellings.
pub(super) fn native(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(raw) = path.to_str() {
        if let Some(share) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{share}"));
        }
        if let Some(drive) = raw.strip_prefix(r"\\?\") {
            if drive.as_bytes().get(1) == Some(&b':') {
                return PathBuf::from(drive);
            }
        }
    }
    path.to_owned()
}

fn text(path: &OsStr) -> Result<&str, String> {
    path.to_str().ok_or_else(|| "Dev Containers requires UTF-8 paths".to_owned())
}

fn args(root: &Path, id: Option<&str>, action: Action) -> Vec<std::ffi::OsString> {
    let verb = match action {
        Action::Up | Action::Rebuild => "up",
        Action::Lifecycle => "run-user-commands",
        _ => "exec",
    };
    let mut args = vec![verb.into(), "--workspace-folder".into(), native(root).into_os_string()];
    if action == Action::Rebuild {
        args.push("--remove-existing-container".into());
    } else if let Some(id) = id {
        args.extend(["--container-id".into(), id.into()]);
    }
    args
}

pub(super) fn command(
    root: &Path,
    route: Option<&Route>,
    program: &str,
) -> std::io::Result<Command> {
    let cli = match route {
        Some(route) => Some(route.cli.clone()),
        None => Cli::discover(),
    };
    build_command(root, route, program, cli)
}

fn build_command(
    root: &Path,
    route: Option<&Route>,
    program: &str,
    cli: Option<Cli>,
) -> std::io::Result<Command> {
    // A bare name can resolve inside the test's working directory on Windows.
    let cli = cli.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Dev Container CLI not found. Install @devcontainers/cli on an absolute PATH entry.",
        )
    })?;
    // An absolute PATH entry can still point into the project. Reject both
    // project-owned links and external aliases resolving back into the tree.
    let project = root.canonicalize()?;
    let original = native(root);
    let resolved = native(&project);
    let external = |path: &Path| {
        let candidate = native(path);
        path.is_absolute()
            && !candidate.starts_with(&original)
            && !candidate.starts_with(&resolved)
            && path.canonicalize().is_ok_and(|file| !file.starts_with(&project) && file.is_file())
    };
    if !external(&cli.program)
        || cli.script.as_deref().is_some_and(|script| !external(script))
        || route.is_some_and(|r| !external(&r.docker))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Dev Container tools must be existing files outside the project. Check PATH and reconnect.",
        ));
    }
    let mut cmd = Command::new(cli.program);
    if let Some(script) = cli.script {
        cmd.arg(script);
    }
    if let Some(route) = route {
        cmd.args(args(&route.root, Some(&route.id), Action::Shell));
        cmd.arg("--docker-path").arg(&route.docker);
    } else {
        cmd.args(args(root, None, Action::Shell));
    }
    cmd.arg(program);
    Ok(cmd)
}

pub(super) fn terminal(
    action: Action,
    root: &Path,
    docker: &Path,
    cli: Option<&Cli>,
    id: Option<&str>,
) -> Result<TerminalSpawnOptions, String> {
    let mut opts = invocation(action, root, docker, cli, id)?;
    if action == Action::Shell {
        opts.args.push("/bin/sh".into());
    }
    Ok(opts)
}

pub(super) fn invocation(
    action: Action,
    root: &Path,
    docker: &Path,
    cli: Option<&Cli>,
    id: Option<&str>,
) -> Result<TerminalSpawnOptions, String> {
    let opts = TerminalSpawnOptions::default().with_cwd(root);
    let id = match action {
        Action::Up => None,
        _ => Some(id.filter(|v| valid_id(v)).ok_or("Select a container and refresh its status")?),
    };
    if matches!(action, Action::Stop | Action::Start) {
        let verb = if action == Action::Stop { "stop" } else { "start" };
        return Ok(opts
            .with_shell(text(docker.as_os_str())?)
            .with_args([verb, id.ok_or("Missing ID")?]));
    }
    let cli = cli.ok_or("Dev Container CLI not found. Install @devcontainers/cli on PATH.")?;
    let mut argv = Vec::new();
    if let Some(script) = &cli.script {
        argv.push(text(script.as_os_str())?.to_owned());
    }
    for arg in args(root, id, action) {
        argv.push(text(&arg)?.to_owned());
    }
    argv.extend(["--docker-path".to_string(), text(docker.as_os_str())?.to_owned()]);
    Ok(opts.with_shell(text(cli.program.as_os_str())?).with_args(argv))
}

pub(super) fn valid_id(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit())
}

#[test]
fn unpinned_tests_require_discovery_before_building_a_command() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("devcontainer.exe"), b"local file").unwrap();
    let command = build_command(root.path(), None, "python3", None);
    assert_eq!(command.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    let program = std::env::current_exe().unwrap();
    let cli = Cli { program: program.clone(), script: None };
    let command = build_command(root.path(), None, "python3", Some(cli)).unwrap();
    assert_eq!(command.as_std().get_program(), program);
    let args: Vec<_> = command.as_std().get_args().collect();
    assert_eq!(
        args,
        [
            OsStr::new("exec"),
            OsStr::new("--workspace-folder"),
            native(root.path()).as_os_str(),
            OsStr::new("python3")
        ]
    );
}

#[test]
fn test_cli_checks_absolute_paths_and_their_resolved_targets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let local = root.join(format!("devcontainer{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&local, b"project file").unwrap();
    let build =
        |program| build_command(&root, None, "python3", Some(Cli { program, script: None }));
    for bad in [
        PathBuf::from("devcontainer"),
        local.clone(),
        dir.path().join("missing"),
        dir.path().to_owned(),
    ] {
        assert!(build(bad).is_err());
    }
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    assert!(build(bin.join("../project").join(local.file_name().unwrap())).is_err());

    let external = std::env::current_exe().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let alias = dir.path().join("alias");
        symlink(&external, &alias).unwrap();
        assert!(build(alias.clone()).is_ok());
        std::fs::remove_file(&alias).unwrap();
        symlink(&local, &alias).unwrap();
        assert!(build(alias).is_err());
        let link = root.join("alias");
        symlink(&external, &link).unwrap();
        assert!(build(link).is_err());
        let via_link = dir.path().join("project-link");
        symlink(&root, &via_link).unwrap();
        let cli = Cli { program: via_link.join("alias"), script: None };
        assert!(build_command(&via_link, None, "python3", Some(cli)).is_err());
    }
    let cli = Cli { program: external, script: Some(local) };
    assert!(build_command(&root, None, "python3", Some(cli)).is_err());
}
