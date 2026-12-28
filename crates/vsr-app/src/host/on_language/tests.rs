use super::*;
use crate::host::{
    before_disable, execute, poll,
    snapshot_tests::{isolated, wait},
    Launch, Next,
};
use serde_json::json;
use std::{fs, time::Duration};
use vsr_lsp::ExtensionSource;

const FIXTURE: &str = r#"
const v = require('vscode');
const assert = require('node:assert/strict');
exports.activate = async () => {
    const editor = v.window.activeTextEditor;
    assert.equal(editor.document.languageId, 'rust');
    assert.equal(editor.document.getText(), 'draft original');
    assert.ok(editor.document.isDirty);
    assert.equal(v.workspace.getWorkspaceFolder(editor.document.uri).name, 'Nested');
    assert.equal(await editor.edit(b => b.insert(new v.Position(0,0), 'wrong')), false);
    v.commands.registerTextEditorCommand('demo.edit', (_, edit) => {
        edit.insert(new v.Position(0,0), 'ok ');
    });
};
"#;

fn install(state: &mut VsrAppState, name: &str, required: &[&str]) -> Result<InstalledExtension> {
    let source = tempfile::tempdir()?;
    fs::write(
        source.path().join("package.json"),
        json!({
            "publisher":"demo", "name":name, "version":"1.0.0", "main":"index.cjs",
            "extensionDependencies":required,
            "activationEvents":["*", "onLanguage:rust", "onLanguage:rust", "onLanguage:python",
                                "onCommand:demo.edit", "workspaceContains:*.rs"]
        })
        .to_string(),
    )?;
    fs::write(source.path().join("index.cjs"), FIXTURE)?;
    let ext = crate::install::install_folder(source.path(), &state.paths.data_dir, None, None)?
        .package
        .unwrap();
    state.refresh_extensions();
    Ok(ext)
}

fn project(dir: &Path) -> Result<VsrAppState> {
    let dir = dir.canonicalize()?;
    let mut state = isolated(&dir)?;
    let outer = dir.join("workspace");
    let nested = outer.join("src");
    fs::create_dir_all(&nested)?;
    let file = nested.join("main.rs");
    fs::write(&file, "original")?;
    let workspace = dir.join("project.code-workspace");
    fs::write(&workspace, r#"{"folders":[{"path":"workspace"},{"path":"workspace/src"}]}"#)?;
    state.workspace_file = Some(workspace);
    state.workspace_root = Some(outer.clone());
    state.folders = vec![(outer, "Outer".into()), (nested, "Nested".into())];
    state.open_file(&file).context("Failed to open main.rs")?;
    Ok(state)
}

// Intercept the request before the native dialog. Tests simulate the user's
// Yes only when explicitly testing post-approval checks or the Node fixture.
fn checked(state: &mut VsrAppState, next: Next) -> Result<Launch> {
    let check = state.host.checking.take().context("Expected a background check")?;
    ensure!(check.next == next && check.workspace.matches(state));
    check.result.recv_timeout(Duration::from_secs(8))?
}

fn review(state: &mut VsrAppState, id: &str) -> Result<Launch> {
    activate(state, id, LanguageId::Rust);
    checked(state, Next::Review)
}

#[test]
fn exact_language_ids_reject_fallback_plaintext_and_unsupported_events() {
    for event in [
        "*",
        "onLanguage",
        "onLanguage:",
        "onLanguage:*",
        "onLanguage:Rust",
        "onLanguage: rust",
        "onLanguage:rust ",
        "onLanguage:rs",
        "onLanguage:rust:other",
        "onLanguage:rust\n",
        "onLanguage:unrecognized",
        "onCommand:rust",
        "onStartupFinished",
        "workspaceContains:*.rs",
    ] {
        assert!(!matches(Some(&json!([event])), LanguageId::Rust), "{event}");
    }
    assert!(!matches(None, LanguageId::Rust));
    assert!(!matches(Some(&json!("onLanguage:rust")), LanguageId::Rust));
    assert!(!matches(Some(&json!(["onLanguage:plaintext"])), LanguageId::PlainText));
    assert!(matches(Some(&json!([null, "onLanguage:typescriptreact"])), LanguageId::Tsx));
    assert!(!matches(Some(&json!(["onLanguage:typescript"])), LanguageId::Tsx));
}

#[test]
fn offers_follow_the_active_editor_and_innermost_folder_without_running_code() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = project(temp.path())?;
    let main = install(&mut state, "main", &[])?;
    let other = install(&mut state, "other", &[])?;
    let tab = state.active_tab;
    assert_eq!(offers(&state).len(), 2);
    let offer = offers(&state).remove(main.path.as_path()).unwrap();
    assert_eq!(offer.language, LanguageId::Rust);
    assert_eq!(offer.folder, state.folders[1].0);
    state.host.owner = Some(other.id);
    assert_eq!(offers(&state).len(), 1);
    state.active_doc_mut().unwrap().language = LanguageId::Python;
    assert_eq!(offers(&state)[main.path.as_path()].language, LanguageId::Python);
    activate(&mut state, &main.id, LanguageId::Rust);
    activate(&mut state, "demo.unknown", LanguageId::Python);
    assert!(!busy(&state));
    state.active_doc_mut().unwrap().language = LanguageId::Go;
    assert!(offers(&state).is_empty());
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().language = LanguageId::Rust;
    assert!(offers(&state).is_empty());
    let external = temp.path().join("workspace-other.rs");
    fs::write(&external, "outside")?;
    state.open_file(&external).unwrap();
    assert!(offers(&state).is_empty());
    state.active_tab = tab;
    state.active_doc_mut().unwrap().language = LanguageId::Rust;
    state.workspace_file = None;
    assert!(offers(&state).is_empty());
    state.folders.pop();
    assert_eq!(offers(&state).len(), 1);
    state.active_doc_mut().unwrap().buffer =
        vsr_editor::TextBuffer::from_text(&"x".repeat(MAX_EDITOR_BYTES + 1));
    assert!(offers(&state).is_empty());
    assert!(state.host.process.is_none() && !busy(&state));
    Ok(())
}

#[test]
fn review_binds_profile_editor_workspace_host_and_registry() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = project(temp.path())?;
    let main = install(&mut state, "main", &[])?;
    let launch = review(&mut state, &main.id)?;
    let details = launch.description(&state);
    for text in [
        "onLanguage:rust",
        "main.rs",
        "Workspace folder:",
        "Profile:",
        "demo.main @ 1.0.0",
        "Activation only",
        "unsandboxed",
        "file and network access",
        "unsaved text",
    ] {
        assert!(details.contains(text), "{text} missing from {details}");
    }
    assert!(launch.request.get("command").is_none());
    let selection = launch.selection.as_ref().unwrap();
    selection.check_current(&state)?;
    let tab = state.active_tab;
    state.new_untitled_tab();
    assert!(selection.check_current(&state).is_err());
    state.active_tab = tab;
    state.active_doc_mut().unwrap().language = LanguageId::Python;
    assert!(selection.check_current(&state).is_err());
    state.active_doc_mut().unwrap().language = LanguageId::Rust;
    state.paths.config_dir.push("other");
    assert!(selection.check_current(&state).is_err());
    state.paths.config_dir.pop();
    let saved = state.workspace_file.take();
    assert!(selection.check_current(&state).is_err());
    state.workspace_file = saved;
    state.host.owner = Some("demo.stale".into());
    assert!(selection.check_current(&state).is_err());
    state.host.owner = None;
    let mut disabled = main.clone();
    disabled.enabled = false;
    let mut external = main.clone();
    external.source = ExtensionSource::VsCodeReadOnly;
    let mut module = main.clone();
    module.manifest.extra.insert("main".into(), json!("main.mjs"));
    for rejected in [disabled, external, module] {
        state.extensions.update_local(&main.id, Some(rejected));
        assert!(offers(&state).is_empty() && selection.check_current(&state).is_err());
    }
    state.refresh_extensions();
    selection.check_current(&state)?;
    state.extensions.update_local(&main.id, None);
    assert!(selection.check_current(&state).is_err());
    state.refresh_extensions();
    state.active_doc_mut().unwrap().insert_text("draft ");
    assert!(selection.check_current(&state).is_err());
    drop(launch);
    activate(&mut state, &main.id, LanguageId::Rust);
    before_disable(&mut state, &main.id);
    assert!(!busy(&state) && state.host.process.is_none());
    Ok(())
}

#[test]
fn stale_disk_or_editor_after_approval_cannot_replace_the_host() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = project(temp.path())?;
    let main = install(&mut state, "main", &["demo.required"])?;
    assert!(review(&mut state, &main.id).unwrap_err().to_string().contains("Missing"));
    let dependency = install(&mut state, "required", &[])?;
    let scope = Scope::capture(&state).unwrap();
    let data = state.paths.data_dir.clone();
    scope.toggle(&data, &dependency, false)?;
    assert!(review(&mut state, &main.id).is_err());
    scope.toggle(&data, &dependency, true)?;
    let launch = review(&mut state, &main.id)?;
    assert!(scope.toggle(&data, &main, false).is_err());
    fs::write(main.path.join("index.cjs"), "throw Error('must never run')")?;
    launch.approve(&mut state)?;
    assert!(checked(&mut state, Next::StartApproved).unwrap_err().to_string().contains("changed"));
    fs::write(main.path.join("index.cjs"), FIXTURE)?;
    let launch = review(&mut state, &main.id)?;
    let path = state.active_doc().unwrap().path.clone().unwrap();
    fs::write(&path, "replaced")?;
    launch.approve(&mut state)?;
    assert!(checked(&mut state, Next::StartApproved).is_err());
    fs::write(&path, "original")?;
    let launch = review(&mut state, &main.id)?;
    launch.approve(&mut state)?;
    let approved = checked(&mut state, Next::StartApproved)?;
    state.active_doc_mut().unwrap().insert_text("unreviewed");
    assert!(approved.start_approved(&mut state).is_err());
    let manifest = main.path.join("package.json");
    fs::write(&manifest, fs::read_to_string(&manifest)?.replace("1.0.0", "1.0.1"))?;
    assert!(review(&mut state, &main.id).is_err());
    assert!(state.host.process.is_none() && state.host.commands.is_empty());
    Ok(())
}

#[test]
fn approved_node_language_activation_registers_without_dispatch_and_rechecks_replacement(
) -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let mut state = project(temp.path())?;
    let ctx = egui::Context::default();
    let main = install(&mut state, "main", &[])?;
    let other = install(&mut state, "other", &[])?;
    state.active_doc_mut().unwrap().insert_text("draft ");
    review(&mut state, &main.id)?.approve(&mut state)?;
    checked(&mut state, Next::StartApproved)?.start_approved(&mut state)?;
    wait(&mut state, &ctx);
    assert_eq!(state.host.owner.as_ref(), Some(&main.id));
    assert_eq!(state.host.commands[0].0, "demo.edit");
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft original");
    let pid = state.host.process.as_ref().unwrap().child.id();
    activate(&mut state, &main.id, LanguageId::Rust);
    assert!(!busy(&state));
    let launch = review(&mut state, &other.id)?;
    assert!(launch.description(&state).contains("stop the running extension demo.main"));
    drop(launch);
    assert_eq!(state.host.process.as_ref().unwrap().child.id(), pid);
    execute(&mut state, "demo.edit");
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "ok draft original");
    state.paths.data_dir.push("new-profile");
    poll(&mut state, &ctx);
    assert!(state.host.process.is_none() && state.host.commands.is_empty());
    Ok(())
}
