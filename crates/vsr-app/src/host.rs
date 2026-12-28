//! One explicitly trusted local Node extension per window.
pub(crate) mod adapters;
mod on_command;

use crate::{
    install::{
        dependencies::{Snapshot, Status},
        lock_for_host,
        workspace::Scope,
        PackageLock,
    },
    VsrAppState,
};
use anyhow::{ensure, Result};
use on_command::Selection;
pub(crate) use on_command::{activate_command, offers};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    time::Instant,
};
use vsr_core::{DocumentId, NotificationLevel};
use vsr_lsp::{ExtensionManifest, ExtensionRegistry, ExtensionSource};

#[derive(Default, Deserialize)]
#[serde(default)]
struct Reply {
    commands: Vec<(String, String)>,
    controllers: Vec<adapters::Controller>,
    tests: Option<crate::testing::adapter::Response>,
    messages: Vec<String>,
    edited: Option<String>,
    error: Option<String>,
}
struct Process {
    child: Child,
    input: SyncSender<Value>,
    output: Receiver<Result<Reply>>,
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Process {
    const BRIDGE: &str = concat!(
        include_str!("host/controllers.cjs"),
        "\n",
        include_str!("host/test_run.cjs"),
        "\n",
        include_str!("extension_host.cjs")
    );

    fn spawn() -> Result<Self> {
        let mut child = Command::new("node")
            .args(["-e", Self::BRIDGE])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut writer = child.stdin.take().unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let (input, requests) = mpsc::sync_channel::<Value>(1);
        let (results, output) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            for request in requests {
                let result = (|| -> Result<Reply> {
                    serde_json::to_writer(&mut writer, &request)?;
                    writer.write_all(b"\n")?;
                    writer.flush()?;
                    let mut line = String::new();
                    reader.by_ref().take(16 * 1024 * 1024).read_line(&mut line)?;
                    ensure!(line.ends_with('\n'), "Host stopped or exceeded response limit");
                    Ok(serde_json::from_str(&line)?)
                })();
                let failed = result.is_err();
                if results.send(result).is_err() || failed {
                    break;
                }
            }
        });
        Ok(Self { child, input, output })
    }
}
/// The user's approval covers the current workspace. Keep the paths (without
/// aliases) so a label change doesn't stop the host. Comparing raw paths does
/// no filesystem work or allocation on the UI thread.
struct Workspace {
    file: Option<PathBuf>,
    root: Option<PathBuf>,
    folders: Vec<PathBuf>,
    remote: bool,
}
impl Workspace {
    fn capture(state: &VsrAppState) -> Self {
        Self {
            file: state.workspace_file.clone(),
            root: state.workspace_root.clone(),
            folders: state.folders.iter().map(|(path, _)| path.clone()).collect(),
            remote: state.remote.is_mounted(),
        }
    }

    fn matches(&self, state: &VsrAppState) -> bool {
        self.remote == state.remote.is_mounted()
            && self.file.as_deref().map(Path::as_os_str)
                == state.workspace_file.as_deref().map(Path::as_os_str)
            && self.root.as_deref().map(Path::as_os_str)
                == state.workspace_root.as_deref().map(Path::as_os_str)
            && self.folders.len() == state.folders.len()
            && self
                .folders
                .iter()
                .zip(&state.folders)
                .all(|(path, (other, _))| path.as_os_str() == other.as_os_str())
    }
}

struct Checking {
    workspace: Workspace,
    result: Receiver<Result<Launch>>,
}

#[derive(Debug, PartialEq, Eq)]
struct EditTarget {
    tab: u64,
    id: DocumentId,
    version: u64,
    path: Option<PathBuf>,
    selection: (usize, usize),
}
impl EditTarget {
    fn capture(state: &VsrAppState) -> Option<Self> {
        let doc = state.active_doc()?;
        let cursor = doc.primary_cursor();
        Some(Self {
            tab: state.active_tab?,
            id: doc.id,
            version: doc.version,
            path: doc.path.clone(),
            selection: (cursor.anchor, cursor.head),
        })
    }

    fn matches(&self, state: &VsrAppState) -> bool {
        state.active_tab == Some(self.tab)
            && state.active_doc().is_some_and(|doc| {
                self.id == doc.id && self.version == doc.version && self.path == doc.path
            })
    }
}

struct Pending {
    started: Instant,
    activation: bool,
    target: Option<EditTarget>,
    after_activation: Option<String>,
    test: Option<crate::testing::adapter::Job>,
}

#[derive(Default)]
pub(crate) struct Host {
    process: Option<Process>,
    // Drop the child before releasing its installed packages for replacement.
    package_locks: Vec<PackageLock>,
    workspace: Option<Workspace>,
    checking: Option<Checking>,
    // The package that owns this host, never one of its dependencies.
    pub owner: Option<String>,
    pub commands: Vec<(String, String)>,
    controllers: Vec<std::sync::Arc<adapters::Controller>>,
    pending: Option<Pending>,
}
// Rust canonicalization returns extended-length Windows paths. CommonJS
// module resolution expects ordinary drive or UNC paths instead.
fn node_path(path: &Path) -> Result<String> {
    let path = path.to_str().ok_or_else(|| anyhow::anyhow!("Node requires Unicode paths"))?;
    #[cfg(windows)]
    {
        if let Some(share) = path.strip_prefix(r"\\?\UNC\") {
            return Ok(format!(r"\\{share}"));
        }
        if let Some(drive) = path.strip_prefix(r"\\?\") {
            ensure!(drive.as_bytes().get(1) == Some(&b':'), "Unsupported Windows device path");
            return Ok(drive.to_owned());
        }
    }
    Ok(path.to_owned())
}
fn activation(folder: &Path) -> Result<(Value, ExtensionManifest)> {
    let folder = folder.canonicalize()?;
    let manifest = folder.join("package.json").canonicalize()?;
    ensure!(manifest.starts_with(&folder), "Manifest outside extension");
    let meta = manifest.metadata()?;
    ensure!(meta.is_file() && meta.len() <= 1024 * 1024, "Invalid extension manifest");
    let package = ExtensionManifest::from_file(&manifest)?;
    let main = package
        .extra
        .get("main")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("Expected a CommonJS main entry point"))?;
    let path = folder.join(main);
    let entry =
        if path.extension().is_none() { path.with_extension("js") } else { path }.canonicalize()?;
    ensure!(entry.starts_with(&folder) && entry.is_file(), "Invalid entry point");
    Ok((json!({"manifest":node_path(&manifest)?,"entry":node_path(&entry)?}), package))
}

#[derive(Debug)]
struct Launch {
    folder: PathBuf,
    request: Value,
    locks: Vec<PackageLock>,
    requires_code: bool,
    owner: Option<String>,
    selection: Option<Selection>,
}

impl Launch {
    // Re-read the local registry off the UI thread. Other windows can change
    // packages independently of the sidebar. Pack members never gate launch.
    fn prepare(
        data: &Path,
        folder: PathBuf,
        scope: Option<&Scope>,
        selection: Option<Selection>,
    ) -> Result<Self> {
        let mut locks: Vec<_> = lock_for_host(data, &folder)?.into_iter().collect();
        let owner = locks.first().map(|lock| lock.id.clone());
        if let Some(selection) = &selection {
            selection.verify(&folder, owner.as_deref())?;
        }
        let (request, manifest) = activation(&folder)?;
        ensure!(
            selection.as_ref().is_none_or(|s| s.extension.manifest == manifest),
            "Selected package changed during the check."
        );
        let mut registry = ExtensionRegistry::new();
        if manifest.extra.contains_key("extensionDependencies") {
            registry.scan_dir(&data.join("extensions"), ExtensionSource::VsRustium)?;
        }
        let report = Snapshot::capture(data, &registry, &manifest).resolve()?;
        locks.extend(report.lock_required(data, &registry)?);
        if let Some(scope) = scope {
            scope.check_host(data, &mut locks)?;
        }
        let requires_code = report.required.iter().any(|entry| entry.status == Status::Code);
        Ok(Self { folder, request, locks, requires_code, owner, selection })
    }

    fn description(&self, state: &VsrAppState) -> String {
        let selected = self.selection.as_ref().map(Selection::description).unwrap_or_default();
        let replace = match (&state.host.owner, &state.host.process) {
            (Some(id), _) => format!("\n\nThis will stop the running extension {id}."),
            (None, Some(_)) => "\n\nThis will stop the running local extension.".to_owned(),
            _ => String::new(),
        };
        let note = if self.requires_code {
            "\n\nOnly the selected extension will run. Required extensions stay inactive. Commands using their APIs may fail."
        } else {
            ""
        };
        format!(
            "{selected}Folder: {}\n\nThis runs unsandboxed JavaScript with your permissions, including file and network access. The active editor (up to 2 MiB, including unsaved text) is shared now and when you run its commands. Only continue if you trust this folder.{replace}{note}",
            self.folder.display()
        )
    }

    fn confirm(self, state: &mut VsrAppState) -> Result<()> {
        let title = if let Some(selection) = &self.selection {
            selection.check_current(state)?;
            "Trust this extension and run the selected command?"
        } else {
            "Trust and run this extension?"
        };
        if rfd::MessageDialog::new()
            .set_title(title)
            .set_description(self.description(state))
            .set_level(rfd::MessageLevel::Warning)
            .set_buttons(rfd::MessageButtons::YesNo)
            .show()
            != rfd::MessageDialogResult::Yes
        {
            return Ok(());
        }
        self.start_approved(state)
    }

    fn start_approved(self, state: &mut VsrAppState) -> Result<()> {
        let command = self.selection.map(|selection| selection.command);
        // Validate and capture the exact editor input before replacing an existing host.
        let (request, pending) = payload(state, self.request, command)?;
        state.host = Host {
            process: Some(Process::spawn()?),
            package_locks: self.locks,
            owner: self.owner,
            workspace: Some(Workspace::capture(state)),
            ..Host::default()
        };
        if let Err(error) = state.host.send(request, pending) {
            state.host = Host::default();
            return Err(error);
        }
        Ok(())
    }
}
pub(crate) fn pick(state: &mut VsrAppState) {
    let Some(folder) =
        rfd::FileDialog::new().set_title("Select unpacked Node extension").pick_folder()
    else {
        return;
    };
    run_folder(state, &folder);
}
pub(crate) fn run_folder(state: &mut VsrAppState, folder: &Path) {
    begin(state, folder.to_path_buf(), None);
}
fn begin(state: &mut VsrAppState, folder: PathBuf, selection: Option<Selection>) {
    if state.host.checking.is_some() || state.host.pending.is_some() {
        state.toast(NotificationLevel::Warning, "Extension host is busy. Try again shortly.");
        return;
    }
    let (tx, rx) = mpsc::channel();
    let data = state.paths.data_dir.clone();
    let scope = Scope::capture(state).ok();
    let repaint = state.repaint_cb.clone();
    state.host.checking = Some(Checking { workspace: Workspace::capture(state), result: rx });
    state.runtime.spawn_blocking(move || {
        if tx.send(Launch::prepare(&data, folder, scope.as_ref(), selection)).is_ok() {
            if let Some(wake) = repaint {
                wake();
            }
        }
    });
}

fn poll_launch(state: &mut VsrAppState, ctx: &egui::Context) {
    let Some(check) = &state.host.checking else { return };
    if !check.workspace.matches(state) {
        state.host.checking = None;
        state.toast(NotificationLevel::Warning, "Workspace changed. Extension check cancelled.");
        return;
    }
    let ready = match check.result.try_recv() {
        Ok(ready) => ready,
        Err(mpsc::TryRecvError::Empty) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        Err(_) => Err(anyhow::anyhow!("Extension check was interrupted")),
    };
    state.host.checking = None;
    if let Err(error) = ready.and_then(|launch| launch.confirm(state)) {
        state.toast(NotificationLevel::Error, format!("Cannot start Node extension: {error:#}"));
    }
}
fn stop_if_workspace_changed(state: &mut VsrAppState) -> bool {
    if state.host.workspace.as_ref().is_none_or(|scope| scope.matches(state)) {
        return false;
    }
    // A new, independent check may already be pending in the new workspace.
    state.host = Host { checking: state.host.checking.take(), ..Host::default() };
    state.toast(NotificationLevel::Warning, "Workspace changed. Extension host stopped.");
    true
}

/// Revoke the active process, registered commands and any pending editor edit together.
/// The set of locks includes required dependencies, never optional pack members.
pub(crate) fn before_disable(state: &mut VsrAppState, id: &str) {
    // A pending dependency walk may still be discovering the package being disabled.
    let checking = state.host.checking.take().is_some();
    if state.host.package_locks.iter().any(|lock| lock.id.eq_ignore_ascii_case(id)) {
        state.host = Host::default();
        state.toast(NotificationLevel::Info, format!("Stopped extension host using {id}"));
    } else if checking {
        state.toast(NotificationLevel::Info, "Extension check cancelled.");
    }
}

pub(crate) fn refresh_workspace(state: &mut VsrAppState) {
    if state.host.checking.as_ref().is_some_and(|check| !check.workspace.matches(state)) {
        state.host.checking = None;
    }
    if !stop_if_workspace_changed(state)
        && state.host.package_locks.iter().any(|lock| {
            state.extensions.local(&lock.id).is_some_and(|ext| !state.extensions.is_enabled(ext))
        })
    {
        state.host = Host::default();
        state.toast(NotificationLevel::Warning, "Extension disabled. Extension host stopped.");
    }
}

fn payload(
    state: &VsrAppState,
    mut request: Value,
    after_activation: Option<String>,
) -> Result<(Value, Pending)> {
    let activation = request.get("entry").is_some();
    // The requested command stays in Rust until registration is verified.
    if after_activation.is_some() {
        request["activateOnly"] = Value::Bool(true);
    }
    let target = EditTarget::capture(state);
    if let Some(doc) = state.active_doc() {
        ensure!(doc.buffer.len_bytes() <= 2 * 1024 * 1024, "Extension input exceeds 2 MiB");
        let cursor = doc.primary_cursor();
        let path = doc.path.as_deref().map(node_path).transpose()?;
        request["doc"] = json!({
            "id":doc.id.to_string(),"text":doc.buffer.text(),"version":doc.version,
            "anchor":cursor.anchor,"head":cursor.head,"language":doc.language.as_str(),
            "path":path,"dirty":doc.is_dirty(),"eol":doc.line_ending().as_str()
        });
    }
    request["root"] = json!(state.workspace_root.as_deref().map(node_path).transpose()?);
    let folders = state
        .folders
        .iter()
        .map(|(folder, name)| Ok((node_path(folder)?, name)))
        .collect::<Result<Vec<_>>>()?;
    request["folders"] = json!(folders);
    let pending =
        Pending { started: Instant::now(), activation, target, after_activation, test: None };
    Ok((request, pending))
}
impl Host {
    fn send(&mut self, request: Value, pending: Pending) -> Result<()> {
        let process = self.process.as_ref().ok_or_else(|| anyhow::anyhow!("Extension stopped"))?;
        process.input.try_send(request).map_err(|_| anyhow::anyhow!("Host unavailable"))?;
        self.pending = Some(pending);
        Ok(())
    }
}
fn submit(state: &mut VsrAppState, request: Value) -> Result<()> {
    ensure!(state.host.pending.is_none() && state.host.checking.is_none(), "Extension is busy");
    let (request, pending) = payload(state, request, None)?;
    state.host.send(request, pending)
}
fn registered(state: &mut VsrAppState, id: &str) -> Result<()> {
    ensure!(
        state.host.commands.iter().any(|(name, _)| name == id),
        "Extension did not register command {id:?}"
    );
    submit(state, json!({"command":id}))?;
    state.request_repaint();
    Ok(())
}
pub(crate) fn execute(state: &mut VsrAppState, id: &str) {
    if stop_if_workspace_changed(state) {
        return;
    }
    if let Err(e) = registered(state, id) {
        state.toast(NotificationLevel::Error, e.to_string());
    }
}
pub(crate) fn poll(state: &mut VsrAppState, ctx: &egui::Context) {
    stop_if_workspace_changed(state);
    adapters::cancel_if_requested(state);
    if state.should_quit || ctx.input(|input| input.viewport().close_requested()) {
        state.host.checking = None;
        if state.host.pending.as_ref().is_some_and(|pending| pending.after_activation.is_some()) {
            state.host = Host::default();
        }
        return;
    }
    poll_launch(state, ctx);
    let Some(pending) = &state.host.pending else { return };
    let Some(process) = &state.host.process else { return };
    let timeout = if pending.test.is_some() { 120 } else { 20 };
    let result = match process.output.try_recv() {
        Ok(reply) => reply,
        Err(mpsc::TryRecvError::Empty) if pending.started.elapsed().as_secs() < timeout => {
            ctx.request_repaint_after(std::time::Duration::from_millis(32));
            return;
        }
        _ => Err(anyhow::anyhow!("Extension disconnected or timed out")),
    };
    let Some(pending) = state.host.pending.take() else { return };
    match result {
        Err(e) => {
            state.host = Host::default();
            state.toast(NotificationLevel::Error, e.to_string());
        }
        Ok(mut reply) => {
            if let Err(error) =
                adapters::update(&mut state.host, std::mem::take(&mut reply.controllers))
            {
                state.host = Host::default();
                state.toast(NotificationLevel::Error, error.to_string());
                return;
            }
            if let Some(job) = pending.test {
                adapters::finish(state, ctx, job, reply);
                return;
            }
            if let Some(e) = reply.error {
                if pending.activation {
                    state.host = Host::default();
                } else {
                    // A command can dispose a registration before throwing.
                    state.host.commands = reply.commands;
                }
                state.toast(NotificationLevel::Error, e);
                return;
            }
            if pending.activation && pending.after_activation.is_none() {
                state.toast(
                    NotificationLevel::Info,
                    format!(
                        "Extension registered {} commands and {} test controllers",
                        reply.commands.len(),
                        state.host.controllers.len()
                    ),
                );
            }
            state.host.commands = reply.commands;
            for msg in reply.messages.into_iter().take(8) {
                state.toast(NotificationLevel::Info, msg);
            }
            if let Some(command) = pending.after_activation {
                let result =
                    if pending.target != EditTarget::capture(state) || reply.edited.is_some() {
                        Err(anyhow::anyhow!(
                            "Editor or selection changed. Extension command cancelled."
                        ))
                    } else {
                        registered(state, &command)
                    };
                if let Err(error) = result {
                    state.host = Host::default();
                    state.toast(NotificationLevel::Error, error.to_string());
                }
                return;
            }
            if let Some(text) = reply.edited {
                if pending.target.is_some_and(|target| target.matches(state)) {
                    if let Some(doc) = state.active_doc_mut() {
                        doc.replace_all_text(&text);
                        state.invalidate_snippet_session();
                    }
                } else {
                    state.toast(
                        NotificationLevel::Warning,
                        "Document changed. Extension edit skipped.",
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod snapshot_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_bridge_fits_windows_command_line_even_with_crlf_and_quoting() {
        // Upper bound for the MS CRT quoting rules, including a possible
        // extra CR per line and room for the executable, -e and trailing NUL.
        let text = Process::BRIDGE;
        let escaped = text.encode_utf16().count() + text.matches(['\n', '\\', '"']).count();
        assert!(escaped + 1024 <= 32_767, "Node bridge needs up to {escaped} UTF-16 units");
    }

    #[test]
    fn launch_rechecks_dependencies_and_never_requests_their_activation() -> Result<()> {
        use crate::install::{install_folder, toggle, uninstall};
        use std::fs;
        let data = tempfile::tempdir()?;
        let root = data.path();
        let main = tempfile::tempdir()?;
        let child = tempfile::tempdir()?;
        let prepare = |folder: &Path, name: &str, deps: &[&str]| -> Result<()> {
            fs::write(
                folder.join("package.json"),
                json!({
                    "publisher":"demo", "name":name, "version":"1.0.0", "main":"index.js",
                    "extensionDependencies":deps, "extensionPack":["demo.optional"]
                })
                .to_string(),
            )?;
            fs::write(folder.join("index.js"), "throw Error('must not run in preflight');")?;
            Ok(())
        };
        prepare(main.path(), "main", &["Demo.CHILD"])?;
        let parent = install_folder(main.path(), root, None, None)?.package.unwrap();
        let check = || Launch::prepare(root, parent.path.clone(), None, None);
        assert!(check().unwrap_err().to_string().contains("Missing"));
        prepare(child.path(), "child", &[])?;
        let dependency = install_folder(child.path(), root, None, None)?.package.unwrap();
        let checked = check()?;
        assert!(checked.requires_code);
        assert_eq!(checked.locks.len(), 2);
        assert_eq!(checked.request.as_object().unwrap().len(), 2);
        assert_eq!(checked.request, activation(&parent.path)?.0);
        assert!(uninstall(root, &dependency).is_err());
        drop(checked);
        let mut registry = ExtensionRegistry::new();
        registry.scan_dir(&root.join("extensions"), ExtensionSource::VsRustium)?;
        let report = Snapshot::capture(root, &registry, &parent.manifest).resolve()?;
        let file = dependency.path.join("package.json");
        let manifest = fs::read_to_string(&file)?;
        fs::write(&file, manifest.replace("1.0.0", "1.0.1"))?;
        assert!(report.lock_required(root, &registry).is_err());
        fs::write(&file, manifest)?;
        let disabled = toggle(root, dependency)?.package.unwrap();
        assert!(report.lock_required(root, &registry).is_err());
        assert!(check().unwrap_err().to_string().contains("Disabled"));
        uninstall(root, &disabled)?;
        assert!(check().unwrap_err().to_string().contains("Missing"));
        prepare(child.path(), "child", &["demo.main"])?;
        let cyclic = install_folder(child.path(), root, None, None)?.package.unwrap();
        assert!(check().unwrap_err().to_string().contains("cycle"));
        uninstall(root, &cyclic)?;
        prepare(child.path(), "child", &[])?;
        install_folder(child.path(), root, None, None)?;
        assert!(check().is_ok());
        Ok(())
    }

    #[test]
    fn background_check_cannot_start_an_extension_or_replace_a_session() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            dir.join("config"),
            dir.join("data"),
            dir.join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let source = dir.join("source");
        std::fs::create_dir(&source)?;
        std::fs::write(
            source.join("package.json"),
            json!({
                "name":"main", "publisher":"demo", "main":"index.js",
                "extensionDependencies":["demo.missing"]
            })
            .to_string(),
        )?;
        std::fs::write(source.join("index.js"), "throw Error('never execute');")?;
        state.host.commands.push(("existing".into(), "Existing".into()));
        run_folder(&mut state, &source);
        let result = state
            .host
            .checking
            .take()
            .unwrap()
            .result
            .recv_timeout(std::time::Duration::from_secs(8))?;
        assert!(result.unwrap_err().to_string().contains("demo.missing"));
        assert!(state.host.process.is_none());
        assert_eq!(state.host.commands[0].0, "existing");
        Ok(())
    }

    #[test]
    fn node_activates_and_executes_registered_edit() -> Result<()> {
        if Command::new("node").arg("--version").output().is_err() {
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("package.json"),
            r#"{"name":"test","main":"./index","contributes":{"commands":[{"command":"hello","title":"Say Hello"}]}}"#,
        )?;
        std::fs::write(
            dir.path().join("index.js"),
            r#"
const vscode=require("vscode");
exports.activate=context=>{
 let count=0;
 context.subscriptions.push(vscode.commands.registerCommand("hello", async ()=>{
 const editor=vscode.window.activeTextEditor;
 const text=editor.document.getText(editor.selection);
 await editor.edit(builder=>builder.replace(editor.selection,text.toUpperCase()));
 vscode.window.showInformationMessage(String(++count));
 }));
};"#,
        )?;
        let process = Process::spawn()?;
        let exchange = |request| -> Result<Reply> {
            process.input.try_send(request)?;
            let reply = process.output.recv_timeout(std::time::Duration::from_secs(8))??;
            ensure!(reply.error.is_none(), "{:?}", reply.error);
            Ok(reply)
        };
        let reply = exchange(activation(dir.path())?.0)?;
        assert_eq!(reply.commands, [("hello".into(), "Say Hello".into())]);
        for n in 1..=2 {
            let reply =
                exchange(json!({"command":"hello","doc":{"text":"🚀abc!","anchor":4,"head":1}}))?;
            assert_eq!(reply.edited.as_deref(), Some("🚀ABC!"));
            assert_eq!(reply.messages, [n.to_string()]);
        }
        Ok(())
    }
}
