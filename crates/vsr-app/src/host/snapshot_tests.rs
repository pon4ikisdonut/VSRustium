//! Test the real stdio helper with a disposable CommonJS package.
use super::*;
use std::{fs, time::Duration};

const FIXTURE: &str = r#"
const v = require('vscode');
const assert = require('node:assert/strict');
exports.activate = ({subscriptions}) => {
  const receiver = {name:'reader'};
  const change = v.workspace.onDidChangeTextDocument(function(event) {
    const c = event.contentChanges[0];
    if (!c) return v.window.showInformationMessage('state');
    const end = c.range.end;
    const matches = event.document === v.window.activeTextEditor.document &&
      event.document.getText() === c.text && c.range.start.isEqual(new v.Position(0,0));
    // Event callbacks cannot consume the command's edit transaction.
    void v.window.activeTextEditor.edit(b => b.delete(c.range));
    v.window.showInformationMessage([this.name, matches, c.rangeOffset, c.rangeLength,
      end.line, end.character, event.document.version].join('/'));
  }, receiver, subscriptions);
  v.window.onDidChangeActiveTextEditor(e => v.window.showInformationMessage(
    e ? 'active ' + e.document.languageId : 'none'), null, subscriptions);
  assert.equal(subscriptions.length, 2);
  const old = v.commands.registerCommand('upper', () => assert.fail('disposed'));
  old.dispose();
  let captured;
  const upper = v.commands.registerTextEditorCommand('upper', function(editor, edit) {
    captured = edit;
    assert.equal(this, receiver);
    const doc = editor.document, line = doc.lineAt(editor.selection.active);
    assert.ok(doc.isDirty);
    assert.equal(doc.eol, v.EndOfLine.CRLF);
    assert.equal(doc.lineCount, 3);
    assert.equal(line.firstNonWhitespaceCharacterIndex, 2);
    assert.equal(doc.lineAt(1).firstNonWhitespaceCharacterIndex, 2);
    assert.ok(doc.lineAt(1).isEmptyOrWhitespace);
    assert.ok(doc.lineAt(2).range.isEmpty);
    assert.throws(() => doc.lineAt(3));
    assert.equal(doc.getText(line.rangeIncludingLineBreak), '  🚀cat\r\n');
    assert.equal(line.text, '  🚀cat');
    assert.equal(doc.positionAt(8).character, 7);
    assert.equal(doc.offsetAt(new v.Position(1, 0)), 9);
    assert.equal(editor.selection.active.character, 4);
    assert.equal(doc.getText(editor.selection), 'cat');
    const folder = v.workspace.getWorkspaceFolder(doc.uri);
    assert.equal(folder.name, 'deep');
    assert.equal(v.workspace.getWorkspaceFolder(v.Uri.file(folder.uri.fsPath+'-sibling')).name, 'outer');
    assert.equal(v.workspace.getWorkspaceFolder(v.Uri.file(v.workspace.workspaceFolders[0].uri.fsPath+'-other')), undefined);
    edit.replace(editor.selection, 'CAT');
    edit.delete(doc.lineAt(1).range);
    v.window.showInformationMessage('upper');
  }, receiver);
  old.dispose();
  v.commands.registerCommand('read', () => {});
  v.commands.registerTextEditorCommand('split', (_, edit) => edit.delete(new v.Range(0,2,0,3)));
  v.commands.registerCommand('long', () => v.window.showInformationMessage('x'.repeat(4095)+'🚀'));
  v.commands.registerCommand('expire', () => captured.insert(new v.Position(0,0), 'wrong'));
  v.commands.registerCommand('dispose', () => {
    change.dispose();
    change.dispose();
    upper.dispose();
    subscriptions.forEach(d => d.dispose());
    throw Error('disposed before error');
  });
  v.commands.registerTextEditorCommand('prefix', (_, edit) => edit.insert(new v.Position(0,0),'ok '));
  v.commands.registerCommand('exit', () => process.exit(4));
};
"#;

pub(super) fn with_node() -> bool {
    std::env::var("VSRUSTIUM_TEST_NODE").as_deref() == Ok("1") || process::node_command().is_ok()
}

fn extension(root: &Path) -> Result<Value> {
    fs::write(root.join("package.json"), r#"{"name":"snapshot","main":"./index.js"}"#)?;
    fs::write(root.join("index.js"), FIXTURE)?;
    Ok(activation(root)?.0)
}

#[test]
fn command_scoped_events_lines_workspace_and_disposal() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let dir = tempfile::Builder::new().prefix("host snapshots ").tempdir()?;
    let process = Process::spawn()?;
    let root = dir.path();
    let inner = root.join("inner");
    let exchange = |mut request: Value, doc: &Value| -> Result<Reply> {
        request["folders"] = json!([[root, "outer"], [inner, "deep"]]);
        request["doc"] = doc.clone();
        process.send(request)?;
        process.output.recv_timeout(Duration::from_secs(8))?
    };
    let file = inner.join("app.js");
    let mut doc = json!({"id":"one","version":1,"text":"a🚀\r\nb","path":file,
        "language":"javascript","anchor":0,"head":0,"dirty":true,"eol":"\r\n"});
    let first = exchange(extension(root)?, &doc)?;
    assert!(first.error.is_none() && first.messages.is_empty(), "{:?}", first.error);
    let run = |id: &str, doc: &Value| -> Result<Reply> {
        let reply = exchange(json!({"command":id}), doc)?;
        ensure!(reply.error.is_none(), "{:?}", reply.error);
        Ok(reply)
    };
    doc["version"] = json!(2);
    doc["text"] = json!("  🚀cat\r\n \t\r\n");
    doc["anchor"] = json!(6);
    doc["head"] = json!(3);
    let reply = run("upper", &doc)?;
    assert_eq!(reply.messages, ["reader/true/0/6/1/1/2", "upper"]);
    assert_eq!(reply.edited, Some(editor::Edit::Text("  🚀CAT\r\n\r\n".into())));
    assert!(run("read", &doc)?.messages.is_empty());
    let split = exchange(json!({"command":"split"}), &doc)?;
    assert!(split.error.unwrap().contains("UTF-16"));
    assert!(split.edited.is_none());
    assert_eq!(run("long", &doc)?.messages[0].chars().count(), 4096);
    let expired = exchange(json!({"command":"expire"}), &doc)?;
    assert!(expired.error.unwrap().contains("expired"));
    assert!(expired.edited.is_none());
    doc["dirty"] = json!(false);
    assert_eq!(run("read", &doc)?.messages, ["state"]);
    // Reusing a path in another tab must not report a change to the old document.
    doc["id"] = json!("two");
    doc["version"] = json!(1);
    assert_eq!(run("read", &doc)?.messages, ["active javascript"]);
    let none = run("upper", &Value::Null)?;
    assert_eq!(none.messages, ["none"]);
    assert!(none.edited.is_none());
    let disposed = exchange(json!({"command":"dispose"}), &Value::Null)?;
    assert!(disposed.error.unwrap().contains("disposed before error"));
    assert!(disposed.commands.iter().all(|(id, _)| id != "upper"));
    assert!(run("read", &doc)?.messages.is_empty());
    doc["text"] = json!("done");
    assert!(run("read", &doc)?.messages.is_empty());
    Ok(())
}

pub(super) fn isolated(dir: &Path) -> Result<VsrAppState> {
    let paths =
        vsr_core::AppPaths::from_root_dirs(dir.join("config"), dir.join("data"), dir.join("cache"));
    VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)
}

pub(super) fn wait(state: &mut VsrAppState, ctx: &egui::Context) {
    // Let poll enforce the real deadline, including on slow Windows runners.
    // A cold activation can queue a second request. Only guard a stuck poll loop
    // here, and never fail a reply that the current poll has already accepted.
    let watchdog = COMMAND_TIMEOUT * 2 + Duration::from_secs(1);
    let start = Instant::now();
    while state.host.pending.is_some() {
        poll(state, ctx);
        let Some(pending) = &state.host.pending else { break };
        assert!(
            start.elapsed() < watchdog,
            "extension poll stalled (activation={}, pending for {:?})",
            pending.activation,
            pending.started.elapsed()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn run_fixture(state: &mut VsrAppState, ctx: &egui::Context, dir: &Path) -> Result<()> {
    state.host = Host {
        process: Some(Process::spawn()?),
        workspace: Some(Workspace::capture(state)),
        ..Host::default()
    };
    submit(state, extension(dir)?)?;
    wait(state, ctx);
    assert!(state.host.commands.iter().any(|(id, _)| id == "prefix"));
    Ok(())
}

#[test]
fn configuration_shares_only_resolved_values_for_ordinary_editor_commands() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mut state = isolated(&root)?;
    assert!(configuration::snapshot(&state).is_none());
    state.settings.editor_font_family = Some("private font".into());
    state.settings.terminal_integrated_shell = Some("private shell".into());
    state.settings.extra.insert("editor.unknown".into(), json!({"command":"private"}));
    state.settings.extra.insert("editor.inlayHints.enabled".into(), "private".into());
    state.settings.extra.insert("editor.semanticHighlighting.enabled".into(), "private".into());
    state.new_untitled_tab();
    let doc = state.active_doc_mut().unwrap();
    doc.tab_size = 3;
    doc.insert_spaces = false;
    doc.path = Some(root.join("private filename.txt"));
    let values = configuration::snapshot(&state).unwrap();
    assert_eq!(values["tabSize"], 3);
    assert_eq!(values["insertSpaces"], false);
    assert_eq!(values["inlayHints"]["enabled"], "on");
    assert_eq!(values["semanticHighlighting"]["enabled"], "configuredByTheme");
    assert!(!values.to_string().contains("private"));
    assert_eq!(values.as_object().unwrap().len(), 12);
    for request in [
        json!({"entry":"activate"}),
        json!({"entry":"activate", "activateOnly":true}),
        json!({"treeCommand":{"id":"item"}}),
    ] {
        let (payload, _) = payload(&state, request, None)?;
        assert!(payload.get("editorSettings").is_none());
    }
    state.workspace_root = Some(root.join("project"));
    state.active_doc_mut().unwrap().path = Some(root.join("outside.txt"));
    assert!(configuration::snapshot(&state).is_none());
    Ok(())
}

#[test]
fn configuration_follows_active_folder_expires_and_rejects_stale_edits() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let ctx = egui::Context::default();
    let mut state = isolated(&root)?;
    let first = root.join("first");
    let second = root.join("второй проект");
    for folder in [&first, &second] {
        fs::create_dir_all(folder.join(".vscode"))?;
        fs::write(folder.join("example.txt"), "hello")?;
    }
    fs::write(
        first.join(".vscode/settings.json"),
        r#"{"editor.tabSize":2,"editor.insertSpaces":true}"#,
    )?;
    fs::write(
        second.join(".vscode/settings.json"),
        r#"{
          "editor.tabSize":6,"editor.insertSpaces":false,"editor.wordWrap":"on",
          "editor.minimap.enabled":false,"editor.semanticHighlighting.enabled":false,
          "editor.inlayHints.enabled":"off","editor.unknown":"private"
        }"#,
    )?;
    state.workspace_root = Some(first.clone());
    state.folders = vec![(first.clone(), "A".into()), (second.clone(), "B".into())];
    state.apply_resource_settings();
    state.open_file(&second.join("example.txt")).unwrap();
    let fixture = root.join("extension");
    fs::create_dir(&fixture)?;
    fs::write(fixture.join("package.json"), include_str!("configuration/fixture/package.json"))?;
    fs::write(fixture.join("index.cjs"), include_str!("configuration/fixture/index.cjs"))?;
    state.host = Host {
        process: Some(Process::spawn()?),
        workspace: Some(Workspace::capture(&state)),
        ..Host::default()
    };
    submit(&mut state, activation(&fixture)?.0)?;
    wait(&mut state, &ctx);
    let run = |state: &mut VsrAppState, id, expected: &str| -> Result<()> {
        registered(state, id)?;
        wait(state, &ctx);
        assert_eq!(state.status_toast.as_ref().unwrap().message, expected);
        assert!(state.host.command_settings.is_none());
        Ok(())
    };
    run(&mut state, "settings.read", "settings reviewed")?;
    state.open_file(&first.join("example.txt")).unwrap();
    run(&mut state, "settings.changed", "settings refreshed")?;
    registered(&mut state, "settings.edit")?;
    state.active_doc_mut().unwrap().tab_size = 3;
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "hello");
    assert!(state.status_toast.as_ref().unwrap().message.contains("settings changed"));
    run(&mut state, "settings.edit", "settings edit")?;
    assert_eq!(state.active_doc().unwrap().buffer.text(), "3hello");
    assert!(state.active_doc_mut().unwrap().undo());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "hello");
    state.open_settings_tab();
    run(&mut state, "settings.empty", "no editor settings")?;
    Ok(())
}

#[test]
fn command_replies_require_the_same_document_revision_path_and_workspace() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let ctx = egui::Context::default();
    let mut state = isolated(&root)?;
    state.workspace_root = Some(root.clone());
    state.folders.push((root.clone(), "project".into()));
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("original");
    run_fixture(&mut state, &ctx, &root)?;

    execute(&mut state, "prefix");
    state.active_doc_mut().unwrap().path = Some(root.join("saved.js"));
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "original");
    execute(&mut state, "prefix");
    state.active_doc_mut().unwrap().id = DocumentId::new(999);
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "original");
    execute(&mut state, "prefix");
    state.active_doc_mut().unwrap().insert_text("!");
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "original!");

    state.folders[0].1 = "new label".into();
    execute(&mut state, "prefix");
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "ok original!");
    assert!(state.active_doc_mut().unwrap().undo());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "original!");
    execute(&mut state, "dispose");
    wait(&mut state, &ctx);
    assert!(state.host.commands.iter().all(|(id, _)| id != "upper"));

    execute(&mut state, "prefix");
    state.folders.push((root.join("second"), "second".into()));
    poll(&mut state, &ctx);
    assert!(state.host.process.is_none() && state.host.commands.is_empty());
    assert_eq!(state.active_doc().unwrap().buffer.text(), "original!");

    run_fixture(&mut state, &ctx, &root)?;
    state.workspace_file = Some(root.join("new.code-workspace"));
    execute(&mut state, "prefix");
    assert!(state.host.process.is_none() && state.host.pending.is_none());

    run_fixture(&mut state, &ctx, &root)?;
    execute(&mut state, "exit");
    wait(&mut state, &ctx);
    assert!(state.host.process.is_none() && state.host.commands.is_empty());
    Ok(())
}

#[test]
fn crossing_workspaces_aborts_preflight_and_oversized_input_is_not_sent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut state = isolated(dir.path())?;
    let (_tx, rx) = mpsc::channel();
    state.host.checking =
        Some(Checking { target: review::Target::capture(&state), result: rx, next: Next::Review });
    state.workspace_root = Some(dir.path().to_path_buf());
    poll(&mut state, &egui::Context::default());
    assert!(state.host.checking.is_none() && state.host.process.is_none());
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().buffer =
        vsr_editor::TextBuffer::from_text(&"a".repeat(2 * 1024 * 1024 + 1));
    let error = submit(&mut state, json!({"command":"read"})).unwrap_err();
    assert!(error.to_string().contains("2 MiB"));
    assert!(state.host.pending.is_none());
    Ok(())
}

fn managed(
    state: &VsrAppState,
    name: &str,
    required: &[&str],
) -> Result<vsr_lsp::InstalledExtension> {
    let source = tempfile::tempdir()?;
    fs::write(
        source.path().join("package.json"),
        json!({
            "name":name, "publisher":"demo", "version":"1.0.0", "main":"./index.js",
            "extensionDependencies":required, "extensionPack":["demo.optional"]
        })
        .to_string(),
    )?;
    fs::write(source.path().join("index.js"), FIXTURE)?;
    Ok(crate::install::install_folder(source.path(), &state.paths.data_dir, None, None)?
        .package
        .unwrap())
}

#[test]
fn workspace_locks_protect_the_entire_required_graph_without_blocking_other_projects() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let mut state = isolated(temp.path())?;
    let data = state.paths.data_dir.clone();
    let leaf = managed(&state, "leaf", &[])?;
    managed(&state, "middle", &["Demo.LEAF"])?;
    let parent = managed(&state, "parent", &["demo.middle"])?;
    let optional = managed(&state, "optional", &[])?;
    let project = |state: &mut VsrAppState, name: &str| -> Result<Scope> {
        let root = temp.path().join(name);
        fs::create_dir(&root)?;
        state.open_folder(&root);
        Ok(Scope::capture(state).unwrap())
    };
    let b = project(&mut state, "B")?;
    let a = project(&mut state, "A")?;
    let prepare = |scope: &Scope| Launch::prepare(&data, parent.path.clone(), Some(scope), None);
    let checking = prepare(&a)?;
    assert_eq!(checking.locks.len(), 3);
    assert!(a.toggle(&data, &leaf, false).is_err());
    assert!(a.toggle(&data, &parent, false).is_err());
    b.toggle(&data, &leaf, false)?;
    a.toggle(&data, &optional, false)?;
    assert!(prepare(&b).unwrap_err().to_string().contains("demo.leaf"));
    assert!(prepare(&a).is_ok());
    drop(checking);
    a.toggle(&data, &leaf, false)?;
    state.refresh_extensions();
    let report = Snapshot::capture(&data, &state.extensions, &parent.manifest).resolve()?;
    assert!(report.check().unwrap_err().to_string().contains("Disabled (Workspace)"));
    assert_eq!(report.pack[0].status.label(), "Disabled (Workspace)");
    assert!(prepare(&a).unwrap_err().to_string().contains("demo.leaf"));
    a.toggle(&data, &leaf, true)?;
    a.toggle(&data, &parent, false)?;
    assert!(prepare(&a).unwrap_err().to_string().contains("demo.parent"));
    // Selecting the package folder directly follows the same check as the installed card.
    run_folder(&mut state, &parent.path);
    let result = state.host.checking.take().unwrap().result.recv_timeout(Duration::from_secs(8))?;
    assert!(result.unwrap_err().to_string().contains("disabled in this workspace"));
    assert!(state.host.process.is_none());
    Ok(())
}

#[test]
fn disabling_a_workspace_dependency_revokes_running_commands_and_pending_edits() -> Result<()> {
    use crate::marketplace::{self, Action};
    if !with_node() {
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let mut state = isolated(temp.path())?;
    let root = temp.path().join("project");
    fs::create_dir(&root)?;
    state.open_folder(&root);
    let dependency = managed(&state, "child", &[])?;
    let parent = managed(&state, "parent", &["demo.child"])?;
    state.refresh_extensions();
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("unchanged");
    let scope = Scope::capture(&state).unwrap();
    let ctx = egui::Context::default();
    let launch = Launch::prepare(&state.paths.data_dir, parent.path, Some(&scope), None)?;
    state.host = Host {
        process: Some(Process::spawn()?),
        package_locks: launch.locks,
        workspace: Some(Workspace::capture(&state)),
        ..Host::default()
    };
    submit(&mut state, launch.request)?;
    wait(&mut state, &ctx);
    assert!(state.host.commands.iter().any(|(id, _)| id == "prefix"));
    execute(&mut state, "prefix");
    assert!(state.host.pending.is_some());
    for disabled in [true, false] {
        marketplace::manage(&mut state, &ctx, dependency.clone(), Action::ToggleWorkspace);
        assert!(state.host.process.is_none() && state.host.pending.is_none());
        assert!(state.host.commands.is_empty() && state.host.checking.is_none());
        let start = Instant::now();
        while marketplace::busy(&ctx) {
            marketplace::poll_background(&mut state, &ctx);
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(state.extensions.workspace_disabled(&dependency), disabled);
        poll(&mut state, &ctx);
        assert!(state.host.process.is_none() && state.host.checking.is_none());
        assert_eq!(state.active_doc().unwrap().buffer.text(), "unchanged");
    }
    Ok(())
}

#[test]
fn test_run_checks_the_open_file_identity_before_reading() -> Result<()> {
    if !with_node() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    fs::write(root.join("source"), "same bytes")?;
    fs::write(root.join("replacement"), "same bytes")?;
    let script = concat!(
        include_str!("test_run.cjs"),
        r#"
const assert = require('node:assert/strict'), fs = require('node:fs'), path = require('node:path');
const calls = {getStore: () => ({folders:[{uri:{fsPath:process.cwd()}}]})};
function checkTestPath() {}
const digest = require('node:crypto').createHash('sha256').update('same bytes').digest('hex');
const input = {action:'run', sources:{source:digest}};
verifyTestSources(input);
const open = fs.openSync, read = fs.readSync;
fs.readSync = () => assert.fail('read a replacement file');
fs.openSync = (file, flags) => {
  if (process.platform !== 'win32') {
    assert.ok(flags & fs.constants.O_NOFOLLOW);
    assert.ok(flags & fs.constants.O_NONBLOCK);
  }
  fs.renameSync('replacement', file);
  return open(file, flags);
};
assert.throws(() => verifyTestSources(input), /Test source changed/);
fs.openSync = open;
fs.writeFileSync('replacement', 'same bytes');
fs.readSync = (...args) => {
  const count = read(...args);
  fs.renameSync('source', 'old');
  fs.renameSync('replacement', 'source');
  return count;
};
assert.throws(() => verifyTestSources(input), /Test source changed/);
fs.readSync = read;
verifyTestSources(input);
"#
    );
    let output = process::node_command()?.current_dir(root).args(["-e", script]).output()?;
    ensure!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(())
}
