//! Opt in with VSRUSTIUM_TEST_DOCKER_DEBUG_IMAGE pointing to a prebuilt,
//! local Linux image containing debugpy-adapter, coreutils and Python.
use super::*;
use crate::containers::language::transport::endpoint;
use crate::state::{EditorTab, TabContent};
use anyhow::{ensure, Context, Result};
use serde_json::json;
use std::fs;
use std::process::{Command, Stdio};
use vsr_core::{AppPaths, DocumentId, LanguageId};
use vsr_editor::document::{Breakpoint, EditorDocument};
use vsr_lsp::DapState;

struct Fixture {
    docker: PathBuf,
    endpoint: String,
    root: PathBuf,
    token: String,
    id: String,
    armed: bool,
}

impl Fixture {
    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.docker);
        cmd.env_remove("DOCKER_HOST")
            .env_remove("DOCKER_CONTEXT")
            .args(["--host", &self.endpoint])
            .stdin(Stdio::null());
        cmd
    }

    fn owned(&self) -> Result<Option<String>> {
        let output = self
            .command()
            .args([
                "container",
                "ls",
                "--all",
                "--quiet",
                "--no-trunc",
                "--filter",
                &self.token,
                "--filter",
            ])
            .arg(format!("label=devcontainer.local_folder={}", self.root.display()))
            .output()?;
        ensure!(output.status.success(), "Could not verify ownership of the disposable container");
        let id = String::from_utf8(output.stdout)?.trim().to_owned();
        if id.is_empty() {
            return Ok(None);
        }
        ensure!(
            commands::valid_id(&id) && (self.id.is_empty() || self.id == id),
            "Unexpected fixture identity"
        );
        Ok(Some(id))
    }

    fn start(&mut self, image: &str, path: &Path) -> Result<()> {
        ensure!(self.owned()?.is_none(), "Pre-existing fixture");
        self.armed = true;
        let out = self
            .command()
            .args(["run", "--detach", "--pull=never", "--network=none", "--label"])
            .arg(self.token.strip_prefix("label=").context("Fixture label")?)
            .arg("--label")
            .arg(format!("devcontainer.local_folder={}", self.root.display()))
            .arg("--label")
            .arg(format!("devcontainer.config_file={}", path.display()))
            .arg("--mount")
            .arg(format!("type=bind,source={},target=/workspace", self.root.display()))
            .args(["--entrypoint", "/usr/bin/sleep", image, "infinity"])
            .output()?;
        ensure!(
            out.status.success(),
            "Docker run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        self.id = String::from_utf8(out.stdout)?.trim().to_owned();
        ensure!(commands::valid_id(&self.id) && self.owned()?.as_ref() == Some(&self.id));
        Ok(())
    }

    fn remove(&self) -> Result<()> {
        if let Some(id) = self.owned()? {
            ensure!(
                self.command().args(["container", "rm", "--force", &id]).status()?.success(),
                "Cleanup failed"
            );
        }
        Ok(())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.armed {
            if let Err(error) = self.remove() {
                eprintln!("Could not remove the disposable debug fixture: {error}");
            }
        }
    }
}

fn wait(app: &mut VsrAppState, done: impl Fn(&VsrAppState) -> bool) -> Result<()> {
    // Let a cold adapter and a second cold Python process report their
    // independent startup errors before the fixture guard expires.
    let deadline = Instant::now()
        + vsr_lsp::dap::INITIALIZE_TIMEOUT
        + vsr_lsp::dap::LAUNCH_TIMEOUT
        + Duration::from_secs(5);
    loop {
        app.drain_dap_messages();
        if done(app) {
            return Ok(());
        }
        ensure!(Instant::now() < deadline, "{}", app.debug.console_lines.join("\n"));
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn review(app: &mut VsrAppState) -> Result<()> {
    app.start_debug_session();
    wait(app, |s| s.debug.container.pending.is_none())?;
    ensure!(
        app.debug.container.review.is_some() && !app.dap_host.has_session(),
        "No review: {}",
        app.debug.status_message
    );
    Ok(())
}

fn stopped(app: &VsrAppState, file: &Path, line: usize, value: &str) -> bool {
    app.debug.dap_state == Some(DapState::Stopped)
        && app
            .debug
            .stack_frames
            .first()
            .is_some_and(|f| f.line == line && f.source_path.as_deref() == Some(file))
        && app.debug.variables.values().flatten().any(|v| v.name == "answer" && v.value == value)
}

#[test]
fn disposable_debugpy() -> Result<()> {
    let Ok(image) = std::env::var("VSRUSTIUM_TEST_DOCKER_DEBUG_IMAGE") else { return Ok(()) };
    ensure!(
        !image.is_empty()
            && !image.starts_with('-')
            && image.bytes().all(|b| b.is_ascii_alphanumeric() || b"./_:@-".contains(&b)),
        "Expected a local image tag"
    );
    let temp = tempfile::Builder::new().prefix("vsr-dap-").tempdir()?;
    let base = temp.path().canonicalize()?;
    let root = base.join("mapped project");
    for folder in [".vscode", ".devcontainer", "src"] {
        fs::create_dir_all(root.join(folder))?;
    }
    let paths =
        AppPaths::from_root_dirs(base.join("config"), base.join("data"), base.join("cache"));
    let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let config_file = root.join(".devcontainer/devcontainer.json");
    fs::write(
        &config_file,
        serde_json::to_vec(&json!({
            "image":image,"remoteUser":"root","workspaceFolder":"/workspace",
            "workspaceMount":"source=${localWorkspaceFolder},target=/workspace,type=bind"
        }))?,
    )?;
    fs::write(
        root.join(".vscode/launch.json"),
        serde_json::to_vec(&json!({
            "configurations":[{"name":"Check mounted Python","type":"debugpy","request":"launch",
                "program":"${file}","cwd":"${fileDirname}",
                "args":["hello world","--root=${workspaceFolder}","${file}"],
                "env":{"MOUNTED":"${fileDirname}"}}]
        }))?,
    )?;
    let source = root.join("src/Я файл.py");
    let text = r#"from pathlib import Path
import os, sys
assert Path('/.dockerenv').is_file()
assert Path.cwd() == Path('/workspace/src')
assert sys.argv[1:] == ['hello world', '--root=/workspace', '/workspace/src/Я файл.py']
assert os.environ['MOUNTED'] == '/workspace/src'
Path('../pid').write_text(str(os.getpid()))
answer = 41
answer += 1
Path('../done').write_text(str(answer))
"#;
    fs::write(&source, text)?;
    let config = Config::read(&root, false)?.context("Fixture configuration")?;
    let docker = config.docker.clone().context("Docker CLI required")?;
    ensure!(config.cli.is_some(), "Dev Container CLI required");
    let endpoint = app.runtime.block_on(endpoint(&docker)).map_err(anyhow::Error::msg)?;
    let token = format!(
        "label=vsrustium.debug.test={}-{}",
        std::process::id(),
        base.file_name().context("Temporary folder")?.to_string_lossy()
    );
    let mut fixture =
        Fixture { docker, endpoint, token, root: root.clone(), id: String::new(), armed: false };
    fixture.start(&image, &config_file)?;
    let route = Route::connect(&root, &fixture.id, &config).map_err(anyhow::Error::msg)?;
    app.workspace_root = Some(root.clone());
    app.folders = vec![(root.clone(), "fixture".into())];
    app.container_shell = Some(route);
    app.reload_launch_profiles();
    app.debug.container.selected = true;
    let mut doc =
        EditorDocument::from_text(DocumentId(901), Some(source.clone()), LanguageId::Python, text);
    doc.breakpoints.set(8, Breakpoint::Condition("answer == 41".into()));
    app.tabs.push(EditorTab { id: 901, content: TabContent::Editor(Box::new(doc)) });
    app.active_tab = Some(901);
    app.file_snapshots.insert(source.clone(), vsr_workspace::FileSnapshot::capture(&source)?);

    // The same ID and bind are insufficient after a restart.
    review(&mut app)?;
    ensure!(fixture.owned()?.as_ref() == Some(&fixture.id));
    ensure!(fixture
        .command()
        .args(["container", "restart", "--time", "1", &fixture.id])
        .status()?
        .success());
    app.approve_container_debug();
    wait(&mut app, |s| s.debug.container.pending.is_none())?;
    ensure!(
        !app.dap_host.has_session()
            && app.debug.status_message.contains("changed")
            && !root.join("pid").exists(),
        "Stale launch: {}",
        app.debug.status_message
    );

    review(&mut app)?;
    app.approve_container_debug();
    wait(&mut app, |s| s.debug.container.pending.is_none())?;
    let session = app.dap_host.session().with_context(|| app.debug.status_message.clone())?;
    ensure!(session.is_mapped() && session.is_debugpy());
    wait(&mut app, |s| !s.dap_host.has_session() || stopped(s, &source, 9, "41"))?;
    ensure!(stopped(&app, &source, 9, "41"), "{}", app.debug.console_lines.join("\n"));
    let pid: u32 = fs::read_to_string(root.join("pid"))?.parse()?;
    let doc = app.active_doc_mut().context("Missing editor")?;
    doc.clear_breakpoints();
    doc.breakpoints.insert(9);
    app.sync_breakpoints_for_file(&source);
    app.debug_control("continue");
    wait(&mut app, |s| !s.dap_host.has_session() || stopped(s, &source, 10, "42"))?;
    ensure!(stopped(&app, &source, 10, "42"), "{}", app.debug.console_lines.join("\n"));
    app.stop_debug_session();
    // Immediately closing the editor after Stop must still allow disconnect
    // to terminate the process behind docker exec.
    app.dap_host.shutdown();
    ensure!(app.runtime.block_on(session.state()) == DapState::Terminated);
    wait(&mut app, |_| Arc::strong_count(&session) == 1)?;
    ensure!(!root.join("done").exists() && fixture.owned()?.as_ref() == Some(&fixture.id));
    let proc = format!("/proc/{pid}/exe");
    ensure!(
        fixture
            .command()
            .args(["exec", &fixture.id, "/usr/bin/test", "!", "-e", &proc])
            .status()?
            .success(),
        "The stopped debuggee is still running"
    );

    app.active_doc_mut().context("Missing editor")?.clear_breakpoints();
    review(&mut app)?;
    app.approve_container_debug();
    wait(&mut app, |s| s.debug.container.pending.is_none() && !s.dap_host.has_session())?;
    ensure!(fs::read_to_string(root.join("done"))? == "42");
    ensure!(fs::read_to_string(source)? == text);
    fixture.remove()?;
    ensure!(fixture.owned()?.is_none());
    fixture.armed = false;
    Ok(())
}
