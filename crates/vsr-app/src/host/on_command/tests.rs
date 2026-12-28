use super::*;
use crate::host::{
    before_disable, execute, poll,
    snapshot_tests::{isolated, wait},
    Launch, Scope,
};
use anyhow::{ensure, Context, Result};
use serde_json::json;
use std::{fs, path::Path, time::Duration};
use vsr_lsp::ExtensionSource;

fn project(dir: &Path) -> Result<VsrAppState> {
    let mut state = isolated(dir)?;
    let root = dir.canonicalize()?.join("workspace");
    fs::create_dir(&root)?;
    state.workspace_root = Some(root.clone());
    state.folders = vec![(root, "Workspace".into())];
    Ok(state)
}

fn install(state: &mut VsrAppState, name: &str, deps: &[&str]) -> Result<InstalledExtension> {
    let source = tempfile::tempdir()?;
    fs::write(
        source.path().join("package.json"),
        json!({
            "publisher":"demo", "name":name, "version":"1.2.3", "main":"./index.cjs",
            "extensionDependencies":deps,
            "activationEvents":["*", "onStartupFinished", "onLanguage:rust", "workspaceContains:*",
                "onCommand:demo.explicit", "onCommand:demo.both", "onCommand:demo.both",
                "onCommand:", "onCommand:bad\nlabel", "onCommand:space here"],
            "contributes":{"commands":[
                {"command":"demo.both","title":"Registered twice"},
                {"command":"demo.implicit","title":"Implicit"},
                {"command":"demo.missing","title":"Not registered"}
            ]}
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

// Take the checked result without opening a native dialog. Only the opt-in
// test below simulates explicit approval.
fn check(state: &mut VsrAppState, command: &str) -> Result<Launch> {
    activate_command(state, "demo.main", command);
    let check = state.host.checking.take().context("Expected a background check")?;
    ensure!(check.workspace.matches(state));
    check.result.recv_timeout(Duration::from_secs(8))?
}

#[test]
fn only_enabled_managed_commonjs_packages_offer_exact_command_events() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = project(temp.path())?;
    let ext = install(&mut state, "main", &[])?;
    let commands: Vec<_> = offers(&state).into_iter().map(|item| (item.id, item.title)).collect();
    assert_eq!(
        commands,
        [
            ("demo.both", "Registered twice"),
            ("demo.implicit", "Implicit"),
            ("demo.missing", "Not registered"),
            ("demo.explicit", "demo.explicit")
        ]
    );
    state.new_untitled_tab();
    execute(&mut state, "demo.implicit");
    activate_command(&mut state, "demo.unknown", "demo.both");
    activate_command(&mut state, "demo.main", "demo.undeclared");
    assert!(state.host.process.is_none() && state.host.checking.is_none());
    let mut rejected = Vec::new();
    let mut other = ext.clone();
    other.source = ExtensionSource::VsCodeReadOnly;
    rejected.push(other);
    let mut other = ext.clone();
    other.path = temp.path().join("external");
    rejected.push(other);
    let mut other = ext.clone();
    other.enabled = false;
    rejected.push(other);
    for main in ["../index.js", "entry.mjs", "index.js", "index.node", ""] {
        let mut other = ext.clone();
        other.manifest.extra.insert("main".into(), json!(main));
        other.manifest.extra.insert("type".into(), json!("module"));
        rejected.push(other);
    }
    for other in rejected {
        state.extensions = vsr_lsp::ExtensionRegistry::new();
        state.extensions.update_local(&ext.id, Some(other));
        assert!(offers(&state).is_empty());
    }
    state.refresh_extensions();
    let scope = Scope::capture(&state).unwrap();
    scope.toggle(&state.paths.data_dir, &ext, false)?;
    state.reload_extension_scope();
    assert!(offers(&state).is_empty());
    activate_command(&mut state, &ext.id, "demo.both");
    assert!(state.host.checking.is_none() && state.host.process.is_none());
    Ok(())
}

#[test]
fn preflight_checks_the_selected_package_and_dependency_without_starting_either() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = project(temp.path())?;
    let main = install(&mut state, "main", &["demo.dependency"])?;
    assert!(check(&mut state, "demo.explicit").unwrap_err().to_string().contains("Missing"));
    let dep = install(&mut state, "dependency", &[])?;
    let scope = Scope::capture(&state).unwrap();
    let data = state.paths.data_dir.clone();
    let launch = check(&mut state, "demo.explicit")?;
    let description = launch.description(&state);
    assert!(
        description.contains("Command: demo.explicit") && description.contains("demo.main @ 1.2.3")
    );
    assert!(description.contains(&main.path.display().to_string()));
    assert!(launch.requires_code && launch.locks.len() == 2);
    assert!(launch.request.get("command").is_none());
    assert!(scope.toggle(&data, &dep, false).is_err());
    drop(launch); // Declining approval releases both locks.
    scope.toggle(&data, &dep, false)?;
    assert!(check(&mut state, "demo.both")
        .unwrap_err()
        .to_string()
        .contains("disabled in this workspace"));
    scope.toggle(&data, &dep, true)?;
    let path = main.path.join("package.json");
    fs::write(&path, fs::read_to_string(&path)?.replace("1.2.3", "1.2.4"))?;
    assert!(check(&mut state, "demo.both").unwrap_err().to_string().contains("changed"));
    assert!(state.host.process.is_none() && state.host.commands.is_empty());
    Ok(())
}

#[test]
fn editor_and_workspace_changes_or_disabling_a_package_cancel_pending_activation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = project(temp.path())?;
    install(&mut state, "main", &[])?;
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("original");
    let launch = check(&mut state, "demo.implicit")?;
    let selection = launch.selection.as_ref().unwrap();
    selection.check_current(&state)?;
    state.active_doc_mut().unwrap().cursors[0].anchor = 0;
    assert!(selection.check_current(&state).is_err());
    drop(launch);
    activate_command(&mut state, "demo.main", "demo.both");
    before_disable(&mut state, "demo.main");
    assert!(state.host.checking.is_none());
    activate_command(&mut state, "demo.main", "demo.both");
    state.folders.push((temp.path().join("second"), "Second".into()));
    poll(&mut state, &egui::Context::default());
    assert!(state.host.checking.is_none() && state.host.process.is_none());
    Ok(())
}

const FIXTURE: &str = r#"
const v = require('vscode');
exports.activate = async () => {
  const editor = v.window.activeTextEditor;
  if (await editor.edit(b => b.insert(new v.Position(0,0), 'wrong'))) throw Error('edited during activation');
  await Promise.resolve();
  let count = 0;
  const registration = v.commands.registerTextEditorCommand('demo.implicit', (e, edit) => {
    edit.insert(new v.Position(0,0), String(++count));
    if (count === 2) registration.dispose();
  });
  v.commands.registerTextEditorCommand('demo.explicit', (e, edit) => {
    edit.insert(new v.Position(0,0), 'explicit ');
  });
};
"#;

#[test]
fn approved_node_command_runs_after_registration_once_and_respects_disposal() -> Result<()> {
    if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() != Ok("1") {
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let mut state = project(temp.path())?;
    let ctx = egui::Context::default();
    install(&mut state, "main", &[])?;
    state.new_untitled_tab();
    state.active_doc_mut().unwrap().insert_text("original");
    check(&mut state, "demo.implicit")?.start_approved(&mut state)?;
    assert!(state.host.commands.is_empty());
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "1original");
    assert!(offers(&state).is_empty());
    execute(&mut state, "demo.implicit");
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), "21original");
    assert!(state.host.commands.iter().all(|(id, _)| id != "demo.implicit"));
    execute(&mut state, "demo.implicit");
    activate_command(&mut state, "demo.main", "demo.implicit");
    assert!(state.host.pending.is_none() && state.host.checking.is_none());
    state.host = Default::default();

    check(&mut state, "demo.missing")?.start_approved(&mut state)?;
    wait(&mut state, &ctx);
    assert!(state.host.process.is_none());
    assert!(state.status_toast.as_ref().unwrap().message.contains("did not register"));
    check(&mut state, "demo.explicit")?.start_approved(&mut state)?;
    state.active_doc_mut().unwrap().insert_text("!");
    let changed = state.active_doc().unwrap().buffer.text();
    wait(&mut state, &ctx);
    assert!(state.host.process.is_none());
    assert_eq!(state.active_doc().unwrap().buffer.text(), changed);
    check(&mut state, "demo.explicit")?.start_approved(&mut state)?;
    wait(&mut state, &ctx);
    assert_eq!(state.active_doc().unwrap().buffer.text(), format!("explicit {changed}"));

    // Another package can expose the same command. Only approval may
    // replace the current process, and only that package can receive the call.
    install(&mut state, "other", &[])?;
    let current = state.host.process.as_ref().unwrap().child.id();
    let replacement = |state: &mut VsrAppState| -> Result<Launch> {
        activate_command(state, "demo.other", "demo.explicit");
        let check = state.host.checking.take().context("Missing replacement check")?;
        check.result.recv_timeout(Duration::from_secs(8))?
    };
    let launch = replacement(&mut state)?;
    assert!(launch.description(&state).contains("stop the running extension demo.main"));
    assert_eq!(launch.owner.as_deref(), Some("demo.other"));
    drop(launch);
    assert_eq!(state.host.process.as_ref().unwrap().child.id(), current);
    replacement(&mut state)?.start_approved(&mut state)?;
    assert_eq!(state.host.owner.as_deref(), Some("demo.other"));
    state.folders.push((temp.path().join("added"), "Added".into()));
    poll(&mut state, &ctx);
    assert!(state.host.process.is_none() && state.host.pending.is_none());
    assert_eq!(state.active_doc().unwrap().buffer.text(), format!("explicit {changed}"));
    Ok(())
}
