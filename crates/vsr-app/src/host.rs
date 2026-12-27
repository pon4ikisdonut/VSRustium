//! One explicitly trusted local Node extension per window.
use crate::VsrAppState;
use anyhow::{ensure, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    time::Instant,
};
use vsr_core::NotificationLevel;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Reply {
    commands: Vec<(String, String)>,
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
    fn spawn() -> Result<Self> {
        let mut child = Command::new("node")
            .args(["-e", include_str!("extension_host.cjs")])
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
#[derive(Default)]
pub(crate) struct Host {
    process: Option<Process>,
    // Drop the child before releasing its installed package for replacement.
    _package_lock: Option<crate::install::PackageLock>,
    pub commands: Vec<(String, String)>,
    pending: Option<(Instant, Option<u64>, Option<u64>)>,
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
fn activation(folder: &Path) -> Result<Value> {
    let folder = folder.canonicalize()?;
    let manifest = folder.join("package.json").canonicalize()?;
    ensure!(manifest.starts_with(&folder), "Manifest outside extension");
    let package = vsr_lsp::ExtensionManifest::from_file(&manifest)?;
    let main = package
        .extra
        .get("main")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("Expected a CommonJS main entry point"))?;
    let path = folder.join(main);
    let entry =
        if path.extension().is_none() { path.with_extension("js") } else { path }.canonicalize()?;
    ensure!(entry.starts_with(&folder) && entry.is_file(), "Invalid entry point");
    Ok(json!({"manifest":node_path(&manifest)?,"entry":node_path(&entry)?}))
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
    let result = (|| -> Result<()> {
        let package_lock = crate::install::lock_for_host(&state.paths.data_dir, folder)?;
        let req = activation(folder)?;
        if rfd::MessageDialog::new().set_title("Trust and run this extension?").set_description(format!("{}\n\nThis runs unsandboxed JavaScript with your permissions, including file and network access. Only continue if you trust this folder. This replaces any running extension.",folder.display())).set_level(rfd::MessageLevel::Warning).set_buttons(rfd::MessageButtons::YesNo).show()!=rfd::MessageDialogResult::Yes{return Ok(())}
        state.host = Host {
            process: Some(Process::spawn()?),
            _package_lock: package_lock,
            ..Host::default()
        };
        if let Err(error) = submit(state, req) {
            state.host = Host::default();
            return Err(error);
        }
        Ok(())
    })();
    if let Err(e) = result {
        state.toast(NotificationLevel::Error, format!("Cannot start Node extension: {e}"));
    }
}
fn submit(state: &mut VsrAppState, mut request: Value) -> Result<()> {
    ensure!(state.host.pending.is_none(), "Extension is busy");
    let doc = state.active_doc();
    let version = doc.map(|d| d.version);
    if let Some(doc) = doc {
        ensure!(doc.buffer.len_bytes() <= 2 * 1024 * 1024, "Extension input exceeds 2 MiB");
        let cursor = doc.primary_cursor();
        request["doc"] = json!({"text":doc.buffer.text(),"version":doc.version,"anchor":cursor.anchor,"head":cursor.head,"language":doc.language.as_str(),"path":doc.path});
    }
    request["root"] = json!(state.workspace_root);
    request["folders"] = json!(state.folders);
    let process =
        state.host.process.as_ref().ok_or_else(|| anyhow::anyhow!("Extension stopped"))?;
    process.input.try_send(request).map_err(|_| anyhow::anyhow!("Host unavailable"))?;
    state.host.pending = Some((Instant::now(), state.active_tab, version));
    Ok(())
}
pub(crate) fn execute(state: &mut VsrAppState, id: &str) {
    if let Err(e) = submit(state, json!({"command":id})) {
        state.toast(NotificationLevel::Error, e.to_string());
    }
}
pub(crate) fn poll(state: &mut VsrAppState, ctx: &egui::Context) {
    let Some((started, tab, version)) = state.host.pending else { return };
    let Some(process) = &state.host.process else { return };
    let result = match process.output.try_recv() {
        Ok(reply) => reply,
        Err(mpsc::TryRecvError::Empty) if started.elapsed().as_secs() < 20 => {
            ctx.request_repaint_after(std::time::Duration::from_millis(32));
            return;
        }
        _ => Err(anyhow::anyhow!("Extension disconnected or timed out")),
    };
    state.host.pending = None;
    match result {
        Err(e) => {
            state.host = Host::default();
            state.toast(NotificationLevel::Error, e.to_string());
        }
        Ok(reply) => {
            if let Some(e) = reply.error {
                if state.host.commands.is_empty() {
                    state.host = Host::default();
                }
                state.toast(NotificationLevel::Error, e);
                return;
            }
            if state.host.commands.is_empty() {
                state.toast(
                    NotificationLevel::Info,
                    format!("Extension registered {} commands", reply.commands.len()),
                );
            }
            state.host.commands = reply.commands;
            for msg in reply.messages.into_iter().take(8) {
                state.toast(NotificationLevel::Info, msg);
            }
            if let Some(text) = reply.edited {
                if tab == state.active_tab && version == state.active_doc().map(|d| d.version) {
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
mod tests {
    use super::*;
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
        let reply = exchange(activation(dir.path())?)?;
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
