use super::*;
use crate::host::{
    snapshot_tests::{isolated, wait},
    Launch, Next,
};
use serde_json::json;
use std::{fs, time::Duration};

mod multi;

const FIXTURE: &str = r#"
const v = require('vscode');
const assert = require('node:assert/strict');
exports.activate = () => {
    assert.equal(v.window.activeTextEditor, undefined);
    assert.equal(v.workspace.workspaceFolders.length, 1);
    if (v.workspace.workspaceFolders[0].name === 'Workspace B') {
        const path = require('node:path');
        const real = require('node:fs').realpathSync.native;
        const check = () => {
            assert.equal(v.window.activeTextEditor, undefined);
            assert.equal(v.workspace.workspaceFolders.length, 1);
            const [folder] = v.workspace.workspaceFolders;
            assert.equal(folder.name, 'Workspace B');
            assert.equal(path.basename(folder.uri.fsPath), 'workspace');
            assert.equal(real(process.cwd()), real(folder.uri.fsPath));
            assert.equal(folder.index, 0);
        };
        check();
        v.commands.registerCommand('demo.scoped', () => {
            check();
            v.window.showInformationMessage('Only workspace B');
        });
        return;
    }
    assert.equal(v.workspace.workspaceFolders[0].name, 'Local');
    v.commands.registerCommand('demo.manual', () => assert.fail('Unexpected command execution'));
};
"#;

const FILE: &str = ".vscode/project.json";

fn setup(dir: &Path) -> Result<(VsrAppState, InstalledExtension)> {
    let dir = dir.canonicalize()?;
    let mut state = isolated(&dir)?;
    let source = dir.join("source");
    let workspace = dir.join("workspace");
    fs::create_dir(&source)?;
    fs::create_dir_all(workspace.join(".vscode"))?;
    fs::write(source.join("package.json"), json!({
        "name":"project", "publisher":"demo","version":"1.0.0","main":"index.cjs",
        "activationEvents":["workspaceContains:.vscode/project.json","workspaceContains:Cargo.toml",
            "workspaceContains:Cargo.toml","workspaceContains:*.toml","workspaceContains:../secret",
            "workspaceContains:.git/config","onStartupFinished","*"]
    }).to_string())?;
    fs::write(source.join("index.cjs"), FIXTURE)?;
    let ext = crate::install::install_folder(&source, &state.paths.data_dir, None, None)?
        .package
        .unwrap();
    state.workspace_root = Some(workspace.clone());
    state.folders = vec![(workspace, "Local".into())];
    state.refresh_extensions();
    Ok((state, ext))
}

fn checked(state: &mut VsrAppState, next: Next) -> Result<Launch> {
    let check = state.host.checking.take().context("Expected a check")?;
    ensure!(check.next == next && check.target.matches(state));
    check.result.recv_timeout(Duration::from_secs(8))?
}

fn review(state: &mut VsrAppState) -> Result<Launch> {
    check(state, "demo.project", FILE);
    checked(state, Next::Review)
}

#[test]
fn literal_workspace_events_reject_patterns_devices_and_vcs_metadata() {
    for name in ["Cargo.toml", FILE, "src/пример β.js", ".env"] {
        assert!(literal(name), "{name}");
    }
    for name in [
        "",
        "*.rs",
        "**/Cargo.toml",
        "foo?",
        "{one,two}",
        "a[0]",
        "!foo",
        "a\\b",
        "/usr/local",
        "https://example.test",
        "C:/abc",
        "ab:stream",
        "./a",
        "a/../b",
        "../c",
        "a//b",
        "a/",
        "a\nb",
        "a/\u{202e}b",
        " Cargo.toml",
        "foo.",
        "A/.GiT/config",
        ".hg/store",
        "CVS/Root",
        ".svn/entries",
        "nul.txt",
        "aux",
        "com1",
        "LPT².log",
        "a/b/c/d/e/f/g/h/i",
        &"x".repeat(241),
    ] {
        assert!(!literal(name), "{name:?}");
    }
}

#[test]
fn workspace_contains_is_inert_until_check_and_never_searches_descendants() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut state, ext) = setup(temp.path())?;
    let root = state.workspace_root.clone().unwrap();
    let files = &offers(&state)[ext.path.as_path()];
    assert_eq!(files, &BTreeSet::from(["Cargo.toml", FILE]));
    assert!(!state.host.busy() && state.host.process.is_none());
    fs::create_dir_all(root.join("sibling/.vscode"))?;
    fs::write(root.join("sibling").join(FILE), "nested only")?;
    assert!(review(&mut state).is_err());
    fs::create_dir(root.join(FILE))?;
    assert!(review(&mut state).is_err());
    state.folders.push((root.join("sibling"), "Other".into()));
    assert!(offers(&state).is_empty());
    state.folders.pop();
    state.extensions.set_workspace_disabled([ext.path].into());
    assert!(offers(&state).is_empty());
    assert!(state.host.process.is_none());
    Ok(())
}

#[test]
fn workspace_review_rechecks_package_file_and_session() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut state, ext) = setup(temp.path())?;
    let file = state.workspace_root.as_ref().unwrap().join(FILE);
    fs::write(&file, "first")?;
    let launch = review(&mut state)?;
    for item in [
        "workspaceContains:.vscode/project.json",
        "demo.project @ 1.0.0",
        "unsandboxed",
        "without file contents",
    ] {
        assert!(launch.description(&state).contains(item));
    }
    fs::write(&file, "changed while reviewing")?;
    launch.approve(&mut state)?;
    assert!(checked(&mut state, Next::StartApproved).is_err());
    let launch = review(&mut state)?;
    fs::remove_file(&file)?;
    launch.approve(&mut state)?;
    assert!(checked(&mut state, Next::StartApproved).is_err());
    fs::write(&file, "again")?;
    let launch = review(&mut state)?;
    state.reset_git_workspace();
    assert!(launch.approve(&mut state).is_err());
    let launch = review(&mut state)?;
    fs::write(ext.path.join("index.cjs"), "throw Error('replaced')")?;
    launch.approve(&mut state)?;
    assert!(checked(&mut state, Next::StartApproved).is_err());
    let launch = review(&mut state)?;
    state.workspace_root = None;
    state.folders.clear();
    assert!(launch.approve(&mut state).is_err());
    assert!(state.host.process.is_none());
    Ok(())
}

#[cfg(unix)]
#[test]
fn workspace_contains_never_follows_directory_file_or_hard_links() -> Result<()> {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let (mut state, _) = setup(temp.path())?;
    let root = state.workspace_root.clone().unwrap();
    let outside = temp.path().join("project.json");
    fs::write(&outside, "outside")?;
    let file = root.join(FILE);
    symlink(&outside, &file)?;
    assert!(review(&mut state).is_err());
    fs::remove_file(&file)?;
    fs::hard_link(&outside, &file)?;
    assert!(review(&mut state).is_err());
    fs::remove_file(&file)?;
    fs::remove_dir(root.join(".vscode"))?;
    symlink(temp.path(), root.join(".vscode"))?;
    assert!(review(&mut state).is_err());
    Ok(())
}

#[test]
fn approved_node_workspace_marker_rejects_last_minute_replacement_and_hard_link() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let (mut state, _) = setup(temp.path())?;
    let file = state.workspace_root.as_ref().unwrap().join(FILE);
    fs::write(&file, "first")?;
    let ctx = egui::Context::default();
    for link in [false, true] {
        review(&mut state)?.approve(&mut state)?;
        let launch = checked(&mut state, Next::StartApproved)?;
        if link {
            fs::hard_link(&file, temp.path().join("outside"))?;
        } else {
            fs::write(&file, "changed after the second inspection")?;
        }
        launch.start_approved(&mut state)?;
        wait(&mut state, &ctx);
        assert!(state.host.process.is_none() && state.host.commands.is_empty());
        assert!(state.status_toast.as_ref().unwrap().message.contains("Workspace file changed"));
    }
    Ok(())
}

#[test]
fn approved_node_rejects_replaced_marker_or_parent_with_matching_size_and_mtime() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let (mut state, _) = setup(temp.path())?;
    let root = state.workspace_root.clone().unwrap();
    let file = root.join(FILE);
    fs::write(&file, "first")?;
    let ctx = egui::Context::default();
    for replace_parent in [false, true] {
        review(&mut state)?.approve(&mut state)?;
        let launch = checked(&mut state, Next::StartApproved)?;
        let before = file.metadata()?;
        if replace_parent {
            fs::rename(root.join(".vscode"), root.join("old"))?;
            fs::create_dir(root.join(".vscode"))?;
            fs::rename(root.join("old/project.json"), &file)?;
        } else {
            // Keep the original file alive so its ID cannot be reused.
            fs::rename(&file, root.join("original"))?;
            fs::write(&file, "other")?;
            fs::File::options().write(true).open(&file)?.set_modified(before.modified()?)?;
        }
        let after = file.metadata()?;
        assert_eq!(before.len(), after.len());
        assert_eq!(before.modified()?, after.modified()?);
        launch.start_approved(&mut state)?;
        wait(&mut state, &ctx);
        assert!(state.host.process.is_none() && state.host.commands.is_empty());
        assert!(state.status_toast.as_ref().unwrap().message.contains("Workspace file changed"));
    }
    Ok(())
}

#[test]
fn approved_node_workspace_marker_never_passes_editor_text_or_dispatches_a_command() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let (mut state, ext) = setup(temp.path())?;
    let file = state.workspace_root.as_ref().unwrap().join(FILE);
    fs::write(&file, "private on disk")?;
    state.open_file(&file).context("Open marker")?;
    state.active_doc_mut().unwrap().insert_text("draft ");
    let ctx = egui::Context::default();
    review(&mut state)?.approve(&mut state)?;
    let launch = checked(&mut state, Next::StartApproved)?;
    let Trigger::Workspace(marker) = &launch.selection.as_ref().unwrap().trigger else { panic!() };
    let (request, pending) = marker.activate(&state, launch.request.clone())?;
    assert!(request.get("doc").is_none() && request.get("command").is_none());
    assert!(!request.to_string().contains("private on disk") && pending.target.is_none());
    launch.start_approved(&mut state)?;
    wait(&mut state, &ctx);
    assert_eq!(state.host.owner.as_ref(), Some(&ext.id), "{:?}", state.status_toast);
    assert_eq!(state.host.commands[0].0, "demo.manual");
    assert_eq!(state.active_doc().unwrap().buffer.text(), "draft private on disk");
    assert!(offers(&state).is_empty());
    Ok(())
}
