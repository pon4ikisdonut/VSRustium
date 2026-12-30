//! Fetch only Dev Containers associated with the active folder. Avoid docker
//! inspect here: unrelated labels and environment variables can contain secrets.
use super::commands::{native, valid_id};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

const FORMAT: &str = r#"[{{json .ID}},{{json .Names}},{{json .Image}},{{json .State}},{{json .Status}},{{json (.Label "devcontainer.local_folder")}},{{json (.Label "devcontainer.config_file")}}]"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
}

impl Container {
    pub fn label(&self) -> String {
        format!("{} · {} · {}", self.name, &self.id[..12], self.state)
    }
}

fn display(value: &str) -> String {
    value
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(512)
        .collect()
}

// Current devcontainer CLI lowercases a Windows drive letter in the labels.
// Older versions may have stored an uppercase drive. Docker label filters are
// exact, so query each spelling rather than listing unrelated projects.
pub(super) fn labels(path: &Path) -> Vec<PathBuf> {
    let path = native(path);
    #[cfg(windows)]
    if let Some(raw) = path.to_str() {
        let bytes = raw.as_bytes();
        if bytes.get(1) == Some(&b':') && bytes[0].is_ascii_alphabetic() {
            let mut lower = raw.to_owned();
            lower[..1].make_ascii_lowercase();
            let mut upper = raw.to_owned();
            upper[..1].make_ascii_uppercase();
            return vec![lower.into(), upper.into()];
        }
    }
    vec![path]
}

fn parse(raw: &[u8], root: &Path, config: &Path) -> Result<Vec<Container>, String> {
    let roots = labels(root);
    let configs = labels(config);
    let mut list = Vec::new();
    for line in raw.split(|&v| v == b'\n').filter(|s| !s.iter().all(u8::is_ascii_whitespace)) {
        let [id, name, image, state, status, folder, file]: [String; 7] =
            serde_json::from_slice(line)
                .map_err(|_| "Docker returned an invalid container list")?;
        if !valid_id(&id) || name.trim().is_empty() {
            return Err("Docker returned an invalid container identity".into());
        }
        // Confirm the server-side filter. New configurations have a second label.
        // Old Dev Container CLI releases only recorded local_folder.
        if !roots.contains(&native(Path::new(&folder)))
            || (!file.is_empty() && !configs.contains(&native(Path::new(&file))))
        {
            continue;
        }
        if list.len() >= 128 || list.iter().any(|c: &Container| c.id == id) {
            return Err("Too many containers or duplicate container IDs for this folder".into());
        }
        list.push(Container {
            id,
            name: display(&name),
            image: display(&image),
            state: display(&state),
            status: display(&status),
        });
    }
    list.sort_by(|l, r| l.name.cmp(&r.name).then_with(|| l.id.cmp(&r.id)));
    Ok(list)
}

fn list_command(docker: &Path, root: &Path) -> Result<Command, String> {
    let mut cmd = Command::new(docker);
    let root = native(root);
    let folder = root.to_str().ok_or("Docker requires a UTF-8 project path")?;
    cmd.args(["container", "ls", "--all", "--no-trunc", "--filter"])
        .arg(format!("label=devcontainer.local_folder={folder}"))
        .args(["--format", FORMAT]);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    Ok(cmd)
}

async fn capped(stream: impl AsyncRead + Unpin, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stream.take(limit + 1).read_to_end(&mut bytes).await?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other("Docker response exceeded the size limit"));
    }
    Ok(bytes)
}

pub(super) async fn capture(cmd: Command) -> io::Result<Vec<u8>> {
    capture_limited(cmd, 512 * 1024).await
}

pub(super) async fn capture_limited(cmd: Command, limit: u64) -> io::Result<Vec<u8>> {
    capture_output(cmd, limit, false).await
}

/// Git may exit successfully after skipping unreadable directories.
pub(super) async fn capture_strict(cmd: Command, limit: u64) -> io::Result<Vec<u8>> {
    capture_output(cmd, limit, true).await
}

async fn streams(
    mut cmd: Command,
    limit: u64,
    err_limit: u64,
) -> io::Result<(Vec<u8>, Vec<u8>, std::process::ExitStatus)> {
    let mut child = cmd
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let out = child.stdout.take().ok_or_else(|| io::Error::other("No Docker output stream"))?;
    let err = child.stderr.take().ok_or_else(|| io::Error::other("No Docker error stream"))?;
    tokio::try_join!(capped(out, limit), capped(err, err_limit), child.wait())
}

// Docker uses stderr for container stderr as well as CLI errors. Neither
// stream may enter diagnostics or notifications on a failed request.
pub(super) async fn capture_logs(
    cmd: Command,
    limit: u64,
) -> Result<(Vec<u8>, Vec<u8>), &'static str> {
    let (out, err, status) = streams(cmd, limit, limit)
        .await
        .map_err(|_| "Could not read logs within the size limit.")?;
    if !status.success() {
        return Err("Docker could not provide logs for this container.");
    }
    Ok((out, err))
}

async fn capture_output(cmd: Command, limit: u64, strict: bool) -> io::Result<Vec<u8>> {
    let (stdout, stderr, status) = streams(cmd, limit, 16 * 1024).await?;
    if strict && (!status.success() || !stderr.is_empty()) {
        return Err(io::Error::other("Container command failed or reported warnings"));
    }
    if !status.success() {
        let reason = display(String::from_utf8_lossy(&stderr).trim());
        return Err(io::Error::other(format!("{status} {reason}")));
    }
    Ok(stdout)
}

// Even an absolute PATH entry can be inside the workspace or a link into it.
pub(super) fn check_cli(docker: &Path, root: &Path) -> Result<(), String> {
    let resolved_root = root.canonicalize().map_err(|_| "Cannot verify the project folder.")?;
    if !docker.is_absolute()
        || native(docker).starts_with(native(root))
        || !docker.canonicalize().is_ok_and(|p| p.is_file() && !p.starts_with(resolved_root))
    {
        return Err("Docker status unavailable. Select a Docker CLI outside the project.".into());
    }
    Ok(())
}

pub(super) async fn list(
    docker: &Path,
    root: &Path,
    config: &Path,
) -> Result<Vec<Container>, String> {
    let query = async {
        let program = docker.to_owned();
        let project = root.to_owned();
        tokio::task::spawn_blocking(move || check_cli(&program, &project))
            .await
            .map_err(|_| "Cannot verify the Docker CLI.")??;
        let mut output = Vec::new();
        for folder in labels(root) {
            let cmd = list_command(docker, &folder)?;
            let raw =
                capture(cmd).await.map_err(|err| format!("Docker status unavailable: {err}"))?;
            output.extend(raw);
            output.push(b'\n');
        }
        parse(&output, root, config)
    };
    tokio::time::timeout(Duration::from_secs(10), query)
        .await
        .map_err(|_| "Docker did not respond within 10 seconds. Check Docker and refresh.")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(windows)]
    #[test]
    fn windows_drive_case_matches_both_generations_of_labels() {
        let root = Path::new(r"\\?\Z:\dev & more\client");
        let file = root.join(r".devcontainer\devcontainer.json");
        let names = labels(root);
        assert_eq!(names, [Path::new(r"z:\dev & more\client"), Path::new(r"Z:\dev & more\client")]);
        let sample =
            json!(["a".repeat(64), "web", "dev:1", "running", "Up", names[0], labels(&file)[0]]);
        assert_eq!(parse(sample.to_string().as_bytes(), root, &file).unwrap().len(), 1);
        assert_eq!(labels(Path::new(r"\\server\project")).len(), 1);
    }

    #[test]
    fn exact_labels_and_full_ids_only() {
        let root = Path::new("folder ; echo x, Я");
        let file = root.join(".devcontainer/devcontainer.json");
        let sample = json!(["a".repeat(64), "api", "example:1", "running", "Up 1m", root, file]);
        let mut other = sample.clone();
        other[5] = json!("foreign");
        let mut sibling = sample.clone();
        sibling[6] = json!("foreign/other.json");
        let mut old = sample.clone();
        old[0] = json!("c".repeat(64));
        old[1] = json!("client");
        old[6] = json!("");
        let output = format!("{other}\n{old}\n{sibling}\n{sample}\n");
        let list = parse(output.as_bytes(), root, &file).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].label(), "api · aaaaaaaaaaaa · running");
        assert_eq!(list[1].status, "Up 1m");
        let cmd = list_command(Path::new("docker"), root).unwrap();
        let argv = cmd.as_std().get_args().collect::<Vec<_>>();
        assert_eq!(argv[5], "label=devcontainer.local_folder=folder ; echo x, Я");
        assert_eq!(argv.len(), 8);
        let mut bad = sample.clone();
        for id in ["--all", "abc", &"G".repeat(64)] {
            bad[0] = json!(id);
            assert!(parse(bad.to_string().as_bytes(), root, &file).is_err());
        }
        assert!(parse(format!("{sample}\n{sample}").as_bytes(), root, &file).is_err());
        assert!(parse(b"not-json", root, &file).is_err());
    }

    #[test]
    fn inventory_and_published_ports_reject_a_project_owned_docker_cli() {
        let dir = tempfile::tempdir().unwrap();
        let docker = dir.path().join("docker");
        std::fs::write(&docker, "not a tool").unwrap();
        assert!(check_cli(&docker, dir.path()).is_err());
        assert!(check_cli(Path::new("docker"), dir.path()).is_err());
        assert!(check_cli(&std::env::current_exe().unwrap(), dir.path()).is_ok());
    }

    #[tokio::test]
    async fn oversized_status_and_cli_failures_are_reported() {
        assert!(capped(b"12345".as_slice(), 4).await.is_err());
        assert_eq!(capped(b"1234".as_slice(), 4).await.unwrap(), b"1234");
        let dir = tempfile::tempdir().unwrap();
        let err =
            list(&dir.path().join("missing-docker"), dir.path(), dir.path()).await.unwrap_err();
        assert!(err.starts_with("Docker status unavailable"));
    }
}
