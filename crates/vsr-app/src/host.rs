//! One explicitly trusted local Node extension per window.
pub(crate) mod adapters;
mod configuration;
mod editor;
mod on_command;
pub(crate) mod on_language;
pub(crate) mod on_workspace;
pub(crate) mod output;
pub(crate) mod picker;
mod process;
pub(crate) mod review;
mod selection;
pub(crate) mod trees;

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
pub(crate) use on_command::{activate_command, offers};
use process::Process;
use selection::{Selection, Trigger};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    time::Instant,
};
use vsr_core::{DocumentId, NotificationLevel};
use vsr_lsp::{ExtensionManifest, ExtensionRegistry, ExtensionSource};

const MAX_EDITOR_BYTES: usize = 2 * 1024 * 1024;
const COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

// Keep file names from inserting extra lines or directional controls into a
// trust dialog while preserving ordinary Windows separators.
pub(crate) fn review_path(path: &Path) -> String {
    let mut label = String::new();
    for ch in path.to_string_lossy().chars() {
        if matches!(ch, '\\' | '\'' | '"') {
            label.push(ch);
        } else {
            label.extend(ch.escape_debug());
        }
    }
    label
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Reply {
    seq: u64,
    pick: Option<picker::Request>,
    show: Option<editor::Show>,
    notice: Option<trees::Catalog>,
    views: Option<trees::Catalog>,
    tree: Option<trees::Page>,
    commands: Vec<(String, String)>,
    controllers: Vec<adapters::Controller>,
    tests: Option<crate::testing::adapter::Response>,
    progress: Option<adapters::Progress>,
    channels: Vec<output::Operation>,
    messages: Vec<String>,
    edited: Option<editor::Edit>,
    error: Option<String>,
}
/// The user's approval covers the current workspace. Keep the paths (without
/// aliases) so a label change doesn't stop the host. Comparing raw paths does
/// no filesystem work or allocation on the UI thread.
struct Workspace {
    paths: vsr_core::AppPaths,
    file: Option<PathBuf>,
    root: Option<PathBuf>,
    folders: Vec<PathBuf>,
    remote: bool,
}
impl Workspace {
    fn capture(state: &VsrAppState) -> Self {
        Self {
            paths: state.paths.clone(),
            file: state.workspace_file.clone(),
            root: state.workspace_root.clone(),
            folders: state.folders.iter().map(|(path, _)| path.clone()).collect(),
            remote: state.remote.is_mounted(),
        }
    }

    fn matches(&self, state: &VsrAppState) -> bool {
        self.paths == state.paths
            && self.remote == state.remote.is_mounted()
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    Review,
    StartApproved,
}

struct Checking {
    target: review::Target,
    result: Receiver<Result<Launch>>,
    next: Next,
}

#[derive(Debug, PartialEq, Eq)]
struct EditTarget {
    tab: u64,
    id: DocumentId,
    version: u64,
    path: Option<PathBuf>,
    selections: Vec<(usize, usize)>,
    stale: bool,
}
impl EditTarget {
    fn capture(state: &VsrAppState) -> Option<Self> {
        let doc = state.active_doc()?;
        Some(Self {
            tab: state.active_tab?,
            id: doc.id,
            version: doc.version,
            path: doc.path.clone(),
            selections: doc
                .cursors
                .iter()
                .take(editor::LIMIT + 1)
                .map(|c| (c.anchor, c.head))
                .collect(),
            stale: false,
        })
    }

    fn matches(&self, state: &VsrAppState) -> bool {
        !self.stale
            && state.active_tab == Some(self.tab)
            && state.active_doc().is_some_and(|doc| {
                self.id == doc.id
                    && self.version == doc.version
                    && self.path == doc.path
                    && doc
                        .cursors
                        .iter()
                        .map(|c| (c.anchor, c.head))
                        .eq(self.selections.iter().copied())
            })
    }
}

struct Pending {
    started: Instant,
    activation: bool,
    target: Option<EditTarget>,
    after_activation: Option<String>,
    test: Option<crate::testing::adapter::Job>,
    tree: Option<trees::Request>,
}

#[derive(Default)]
pub(crate) struct Host {
    process: Option<Process>,
    test_folder: Option<adapters::Folder>,
    marker_folder: Option<on_workspace::Bound>,
    // Drop the child before releasing its installed packages for replacement.
    package_locks: Vec<PackageLock>,
    workspace: Option<Workspace>,
    checking: Option<Checking>,
    review: Option<Box<review::Dialog>>,
    // The package that owns this host, never one of its dependencies.
    pub owner: Option<String>,
    pub commands: Vec<(String, String)>,
    controllers: Vec<std::sync::Arc<adapters::Controller>>,
    pub trees: trees::Views,
    pub output: output::Channels,
    source: Option<PathBuf>,
    pending: Option<Pending>,
    picker: Option<picker::Command>,
    command_settings: Option<Value>,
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
    use std::io::Read;
    const LIMIT: u64 = 1024 * 1024;
    let manifest = folder.join("package.json");
    let file = crate::file_access::open_regular(&manifest)?;
    let len = file.metadata()?.len();
    ensure!(len <= LIMIT && manifest.canonicalize()? == manifest, "Invalid extension manifest");
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 == len, "Extension manifest changed while reading");
    let package = ExtensionManifest::parse_str(&text)?;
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
    source: review::Source,
    locks: Vec<PackageLock>,
    requires_code: bool,
    owner: Option<String>,
    selection: Option<Selection>,
    test_folder: Option<adapters::Folder>,
}

impl Launch {
    // Re-read the local registry off the UI thread. Other windows can change
    // packages independently of the sidebar. Pack members never gate launch.
    fn prepare(
        data: &Path,
        folder: PathBuf,
        scope: Option<&Scope>,
        mut selection: Option<Selection>,
    ) -> Result<Self> {
        let mut locks: Vec<_> = lock_for_host(data, &folder)?.into_iter().collect();
        let owner = locks.first().map(|lock| lock.id.clone());
        if let Some(selection) = &selection {
            selection.verify(&folder, owner.as_deref())?;
        }
        let (request, manifest) = activation(&folder)?;
        let source = review::Source::capture(&folder, &request, &manifest, owner.is_some())?;
        ensure!(
            selection.as_ref().is_none_or(|s| s.extension.manifest == manifest),
            "Selected package changed during the check."
        );
        let mut registry = ExtensionRegistry::new();
        if manifest.extra.contains_key("extensionDependencies") || selection.is_some() {
            registry.scan_dir(&data.join("extensions"), ExtensionSource::VsRustium)?;
        }
        if let Some(Selection { trigger: Trigger::View(view), .. }) = &mut selection {
            view.verify(data, &registry)?;
        }
        if let Some(selection) = &selection {
            let mut candidates = registry
                .extensions()
                .iter()
                .filter(|ext| ext.id.eq_ignore_ascii_case(&selection.extension.id));
            ensure!(
                candidates.next() == Some(&selection.extension) && candidates.next().is_none(),
                "Installed package changed or is ambiguous. Refresh Extensions."
            );
        }
        let report = Snapshot::capture(data, &registry, &manifest).resolve()?;
        locks.extend(report.lock_required(data, &registry)?);
        if let Some(scope) = scope {
            scope.check_host(data, &mut locks)?;
        }
        if let Some(Selection { trigger: Trigger::Workspace(marker), .. }) = &mut selection {
            marker.verify(&source, &request)?;
        }
        let requires_code = report.required.iter().any(|entry| entry.status == Status::Code);
        Ok(Self {
            folder,
            request,
            source,
            locks,
            requires_code,
            owner,
            selection,
            test_folder: None,
        })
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
        let access = match &self.test_folder {
            Some(folder) => folder.description(),
            None if matches!(self.selection.as_ref().map(|s| &s.trigger), Some(Trigger::Workspace(marker)) if marker.restricted()) =>
                "Node starts in the selected folder. Activation shares its name, path and matched file metadata without file contents. Later commands and views receive this folder only. No editor text, editor settings or other workspace folders are sent. Leaving this folder stops the host.".to_owned(),
            None if matches!(self.selection.as_ref().map(|s| &s.trigger), Some(Trigger::Workspace(_))) =>
                "Activation sends the workspace folder name and path without file contents or editor text. Running a command later shares the active editor, including unsaved text up to 2 MiB, up to 512 selections, indentation and display settings.".to_owned(),
            None => "It receives workspace folder names and paths, plus the active editor (up to 2 MiB, including unsaved text) now and when you run its commands. Commands also receive up to 512 selections and the active editor’s indentation and display settings.".to_owned(),
        };
        format!(
            "{selected}Extension folder: {}\n\nThis runs unsandboxed JavaScript with your permissions, including file and network access and the ability to start processes.\n\n{access} Only continue if you trust this folder.{replace}{note}",
            review_path(&self.folder)
        )
    }

    fn approve(self, state: &mut VsrAppState) -> Result<()> {
        // Files can change during review. Hold the original locks until
        // the second worker has acquired its own and verified the launch.
        let scope = Scope::capture(state).ok();
        if let Some(folder) = &self.test_folder {
            folder.check(state)?;
        }
        if let Some(selection) = &self.selection {
            selection.check_current(state)?;
        }
        let data = state.paths.data_dir.clone();
        schedule(state, Next::StartApproved, move || {
            let mut checked = Self::prepare(&data, self.folder, scope.as_ref(), self.selection)?;
            if let Some(mut folder) = self.test_folder {
                folder.verify()?;
                checked.test_folder = Some(folder);
            }
            ensure!(
                self.request == checked.request
                    && self.source == checked.source
                    && self.owner == checked.owner
                    && self.requires_code == checked.requires_code
                    && self
                        .locks
                        .iter()
                        .map(|lock| &lock.id)
                        .eq(checked.locks.iter().map(|lock| &lock.id)),
                "Extension or dependencies changed. Review activation again."
            );
            Ok(checked)
        });
        Ok(())
    }

    fn start_approved(self, state: &mut VsrAppState) -> Result<()> {
        if let Some(selection) = &self.selection {
            selection.check_current(state)?;
        }
        let mut request = self.request;
        let mut opening = None;
        let mut marker = None;
        let (command, activation_only) = match self.selection.map(|selection| selection.trigger) {
            Some(Trigger::Workspace(file)) => {
                marker = Some(file);
                (None, true)
            }
            Some(Trigger::FolderTests) => {
                ensure!(self.test_folder.is_some(), "Review a test folder before loading.");
                (None, true)
            }
            Some(Trigger::Command(id)) => (Some(id), false),
            Some(Trigger::View(view)) => {
                opening = Some(view);
                request["activateOnly"] = Value::Bool(true);
                (None, true)
            }
            Some(Trigger::Language(_)) => {
                request["activateOnly"] = Value::Bool(true);
                (None, true)
            }
            None | Some(Trigger::SharedTests) => (None, false),
        };
        // Validate and capture the exact editor input before replacing an existing host.
        let marker_folder = marker.as_ref().and_then(|file| file.bound());
        let (request, mut pending) = match (&self.test_folder, marker) {
            (Some(folder), _) => folder.activate(state, request)?,
            (None, Some(file)) => file.activate(state, request)?,
            (None, None) => payload(state, request, command)?,
        };
        if activation_only {
            pending.target = None;
        }
        state.host = Host {
            process: Some(Process::start(
                state.repaint_cb.clone(),
                self.test_folder
                    .as_ref()
                    .map(|f| f.path.as_path())
                    .or_else(|| marker_folder.as_ref().map(|f| f.root.as_path())),
            )?),
            test_folder: self.test_folder,
            marker_folder,
            source: Some(self.folder),
            package_locks: self.locks,
            owner: self.owner,
            workspace: Some(Workspace::capture(state)),
            ..Host::default()
        };
        state.host.trees.opening = opening;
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
    if state.host.busy() {
        state.toast(NotificationLevel::Warning, "Extension host is busy. Try again shortly.");
        return;
    }
    let data = state.paths.data_dir.clone();
    let scope = Scope::capture(state).ok();
    schedule(state, Next::Review, move || {
        Launch::prepare(&data, folder, scope.as_ref(), selection)
    });
}

fn schedule(
    state: &mut VsrAppState,
    next: Next,
    job: impl FnOnce() -> Result<Launch> + Send + 'static,
) {
    let (tx, rx) = mpsc::channel();
    let repaint = state.repaint_cb.clone();
    state.host.checking =
        Some(Checking { target: review::Target::capture(state), result: rx, next });
    state.runtime.spawn_blocking(move || {
        if tx.send(job()).is_ok() {
            if let Some(wake) = repaint {
                wake();
            }
        }
    });
}

fn poll_launch(state: &mut VsrAppState, ctx: &egui::Context) {
    let Some(check) = &state.host.checking else { return };
    if !check.target.matches(state) {
        state.host.checking = None;
        state.toast(
            NotificationLevel::Warning,
            "Editor, workspace or host changed. Extension check cancelled.",
        );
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
    let next = check.next;
    state.host.checking = None;
    if let Err(error) = ready.and_then(|launch| match next {
        Next::Review => review::open(state, launch),
        Next::StartApproved => launch.start_approved(state),
    }) {
        state.toast(NotificationLevel::Error, format!("Cannot start Node extension: {error:#}"));
    }
}
fn stop_if_workspace_changed(state: &mut VsrAppState) -> bool {
    if state.host.workspace.as_ref().is_none_or(|scope| scope.matches(state))
        && state.host.marker_folder.as_ref().is_none_or(|folder| folder.matches(state))
    {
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
    let reviewing = review::dismiss(state);
    let checking = state.host.checking.take().is_some() || reviewing;
    if state.host.package_locks.iter().any(|lock| lock.id.eq_ignore_ascii_case(id)) {
        state.host = Host::default();
        state.toast(NotificationLevel::Info, format!("Stopped extension host using {id}"));
    } else if checking {
        state.toast(NotificationLevel::Info, "Extension check cancelled.");
    }
}

pub(crate) fn refresh_workspace(state: &mut VsrAppState) {
    review::cancel_if_stale(state);
    if state.host.checking.as_ref().is_some_and(|check| !check.target.matches(state)) {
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
    // A replacement host has its own approval. Only follow-up calls belong
    // to the current process's restricted folder.
    if let Some(doc) =
        state.active_doc().filter(|_| activation || state.host.marker_folder.is_none())
    {
        ensure!(doc.buffer.len_bytes() <= MAX_EDITOR_BYTES, "Extension input exceeds 2 MiB");
        let cursor = doc.primary_cursor();
        let path = doc.path.as_deref().map(node_path).transpose()?;
        request["doc"] = json!({
            "id":doc.id.to_string(),"text":doc.buffer.text(),"version":doc.version,
            "anchor":cursor.anchor,"head":cursor.head,"language":doc.language.as_str(),
            "path":path,"dirty":doc.is_dirty(),"eol":doc.line_ending().as_str()
        });
        // Validate a deferred command before starting Node. Activation itself
        // still receives only the original single-selection snapshot.
        if after_activation.is_some()
            || request.get("command").is_some()
            || request.get("treeCommand").is_some()
        {
            let selections = editor::selections(doc)?;
            if !activation {
                request["doc"]["selections"] = json!(selections);
            }
        }
    }
    workspace_payload(state, &mut request)?;
    let pending = Pending {
        started: Instant::now(),
        activation,
        target,
        after_activation,
        test: None,
        tree: None,
    };
    Ok((request, pending))
}

fn workspace_payload(state: &VsrAppState, request: &mut Value) -> Result<()> {
    if let Some(folder) =
        state.host.marker_folder.as_ref().filter(|_| request.get("entry").is_none())
    {
        return folder.payload(state, request);
    }
    request["root"] = json!(state.workspace_root.as_deref().map(node_path).transpose()?);
    let folders = state
        .folders
        .iter()
        .map(|(folder, name)| Ok((node_path(folder)?, name)))
        .collect::<Result<Vec<_>>>()?;
    request["folders"] = json!(folders);
    Ok(())
}
impl Host {
    fn busy(&self) -> bool {
        self.pending.is_some() || self.checking.is_some() || self.review.is_some()
    }

    fn send(&mut self, request: Value, pending: Pending) -> Result<()> {
        if let Some(folder) = &self.marker_folder {
            folder.check_request(&request, &pending)?;
        }
        if let Some(folder) = &self.test_folder {
            folder.check_request(&request, &pending)?;
        }
        let process = self.process.as_ref().ok_or_else(|| anyhow::anyhow!("Extension stopped"))?;
        let tree_command = request.get("treeCommand").is_some();
        process.send(request)?;
        self.output.tree_command = tree_command;
        self.trees.cancel_review();
        self.pending = Some(pending);
        Ok(())
    }
}
fn submit(state: &mut VsrAppState, request: Value) -> Result<()> {
    ensure!(!state.host.busy(), "Extension is busy");
    let (request, pending) = payload(state, request, None)?;
    state.host.send(request, pending)
}
fn registered(state: &mut VsrAppState, id: &str) -> Result<()> {
    ensure!(
        state.host.commands.iter().any(|(name, _)| name == id),
        "Extension did not register command {id:?}"
    );
    let settings =
        if state.host.marker_folder.is_some() { None } else { configuration::snapshot(state) };
    let mut request = json!({"command":id});
    if let Some(editor) = &settings {
        request["editorSettings"] = editor.clone();
    }
    submit(state, request)?;
    state.host.command_settings = settings;
    state.host.picker = Some(picker::Command::new(id));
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
    if !trees::visible(state) {
        state.host.trees.cancel_review();
    }
    stop_if_workspace_changed(state);
    adapters::cancel_if_requested(state);
    if state.should_quit || ctx.input(|input| input.viewport().close_requested()) {
        state.host.checking = None;
        review::dismiss(state);
        if state.host.pending.as_ref().is_some_and(|pending| pending.after_activation.is_some())
            || picker::waiting(state)
        {
            state.host = Host::default();
        }
        picker::dismiss(state);
        return;
    }
    review::cancel_if_stale(state);
    poll_launch(state, ctx);
    // A user can switch away and back, or restore a previous selection
    // while an asynchronous command is still waiting for its reply.
    let stale = state
        .host
        .pending
        .as_ref()
        .and_then(|p| p.target.as_ref())
        .is_some_and(|target| !target.stale && !target.matches(state));
    if stale {
        if let Some(target) = state.host.pending.as_mut().and_then(|p| p.target.as_mut()) {
            target.stale = true;
        }
    }
    if let Err(error) = picker::check(state) {
        picker::stop(state, error);
        return;
    }
    if let Some(catalog) = state
        .host
        .process
        .as_ref()
        .and_then(Process::take_changes)
        .filter(|_| state.host.test_folder.is_none())
    {
        if let Err(error) = state.host.trees.update(catalog) {
            state.host = Host::default();
            state.toast(NotificationLevel::Error, error.to_string());
            return;
        }
    }
    let Some(process) = &state.host.process else { return };
    let Some(pending) = &state.host.pending else {
        if !matches!(process.output.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            state.host = Host::default();
            state.toast(NotificationLevel::Error, "Extension host disconnected.");
        }
        return;
    };
    let timeout =
        if pending.test.is_some() { std::time::Duration::from_secs(120) } else { COMMAND_TIMEOUT };
    let mut result = match process.output.try_recv() {
        Ok(reply) => reply,
        Err(mpsc::TryRecvError::Empty) if picker::waiting(state) => {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
            return;
        }
        Err(mpsc::TryRecvError::Empty) if pending.started.elapsed() < timeout => {
            ctx.request_repaint_after(std::time::Duration::from_millis(32));
            return;
        }
        _ => Err(anyhow::anyhow!("Extension disconnected or timed out")),
    };
    if picker::waiting(state) {
        picker::stop(state, anyhow::anyhow!("Extension disconnected or replied during Quick Pick"));
        return;
    }
    if let Ok(reply) = &mut result {
        if let Some(request) = reply.show.take() {
            if let Err(error) = request.respond(state, ctx, reply.seq) {
                picker::stop(state, error);
            }
            return;
        }
        if let Some(request) = reply.pick.take() {
            if let Err(error) = picker::open(state, ctx, reply.seq, request) {
                picker::stop(state, error);
            }
            return;
        }
    }
    let picker = state.host.picker.take();
    let command_settings = state.host.command_settings.take();
    let Some(pending) = state.host.pending.take() else { return };
    match result {
        Err(e) => {
            state.host = Host::default();
            state.toast(NotificationLevel::Error, e.to_string());
        }
        Ok(mut reply) => {
            if state.host.test_folder.is_some() {
                reply.commands.clear();
                reply.views = None;
            }
            if let Some(catalog) = reply.views.take() {
                if let Err(error) = state.host.trees.update(catalog) {
                    state.host = Host::default();
                    state.toast(NotificationLevel::Error, error.to_string());
                    return;
                }
            }
            if let Err(error) =
                adapters::update(&mut state.host, std::mem::take(&mut reply.controllers))
            {
                state.host = Host::default();
                state.toast(NotificationLevel::Error, error.to_string());
                return;
            }
            if !reply.channels.is_empty() {
                if let Err(error) = output::receive(
                    state,
                    ctx,
                    &pending,
                    picker.as_ref(),
                    std::mem::take(&mut reply.channels),
                ) {
                    state.host = Host::default();
                    state.toast(NotificationLevel::Error, error.to_string());
                    return;
                }
            }
            if let Some(job) = pending.test {
                adapters::finish(state, ctx, job, reply);
                return;
            }
            if let Some(request) = pending.tree {
                trees::finish(state, request, reply);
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
            if pending.activation
                && pending.after_activation.is_none()
                && state.host.trees.opening.is_none()
            {
                if state.host.test_folder.is_some() && state.host.controllers.is_empty() {
                    let name = state.host.owner.as_deref().unwrap_or("This extension");
                    let message =
                        format!("{name} did not register a test controller. Extension stopped.");
                    state.host = Host::default();
                    state.toast(NotificationLevel::Warning, message);
                    return;
                }
                state.toast(
                    NotificationLevel::Info,
                    format!(
                        "Extension registered {} commands, {} test controllers and {} tree views",
                        reply.commands.len(),
                        state.host.controllers.len(),
                        state.host.trees.count()
                    ),
                );
            }
            state.host.commands = reply.commands;
            for msg in reply.messages.into_iter().take(8) {
                state.toast(NotificationLevel::Info, msg);
            }
            if let Some(view) = state.host.trees.opening.take() {
                // Keep a missing-provider warning visible after any extension messages.
                view.open(state);
                return;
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
            if let Some(edit) = reply.edited {
                if state.host.marker_folder.is_some()
                    || picker.as_ref().is_some_and(picker::Command::closed)
                {
                    return;
                }
                if picker.is_some() && command_settings != configuration::snapshot(state) {
                    state.toast(
                        NotificationLevel::Warning,
                        "Editor settings changed. Extension edit skipped.",
                    );
                    return;
                }
                if pending.target.is_some_and(|target| target.matches(state)) {
                    if let Some(doc) = state.active_doc_mut() {
                        match edit.apply(doc, pending.activation) {
                            Ok(()) => state.invalidate_snippet_session(),
                            Err(error) => state.toast(NotificationLevel::Error, error.to_string()),
                        }
                    }
                } else {
                    state.toast(
                        NotificationLevel::Warning,
                        "Document or selection changed. Extension edit skipped.",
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
    fn activation_bounds_manifest_and_rejects_linked_package_json() -> Result<()> {
        use std::fs;
        let dir = tempfile::tempdir()?;
        let manifest = dir.path().join("package.json");
        fs::write(dir.path().join("index.js"), "")?;
        let mut text = r#"{"name":"test","main":"./index.js"}"#.to_string();
        text.push_str(&" ".repeat(1024 * 1024 - text.len()));
        fs::write(&manifest, &text)?;
        activation(dir.path())?;
        fs::write(&manifest, format!("{text} "))?;
        assert!(activation(dir.path()).is_err());
        #[cfg(unix)]
        {
            let other = dir.path().join("other.json");
            fs::write(&other, text)?;
            fs::remove_file(&manifest)?;
            std::os::unix::fs::symlink(other, manifest)?;
            assert!(activation(dir.path()).is_err());
        }
        Ok(())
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
        if process::node_command().is_err() {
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
            process.send(request)?;
            let reply = process.output.recv_timeout(std::time::Duration::from_secs(8))??;
            ensure!(reply.error.is_none(), "{:?}", reply.error);
            Ok(reply)
        };
        let reply = exchange(activation(dir.path())?.0)?;
        assert_eq!(reply.commands, [("hello".into(), "Say Hello".into())]);
        for n in 1..=2 {
            let reply =
                exchange(json!({"command":"hello","doc":{"text":"🚀abc!","anchor":4,"head":1}}))?;
            assert_eq!(reply.edited, Some(editor::Edit::Text("🚀ABC!".into())));
            assert_eq!(reply.messages, [n.to_string()]);
        }
        Ok(())
    }
}
