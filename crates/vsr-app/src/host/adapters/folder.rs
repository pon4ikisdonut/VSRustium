//! Multi-root adapters need a fresh activation. An ordinary extension can
//! retain every workspace folder in a closure long before its first test.
use super::{node_path, Pending, VsrAppState};
use crate::host::{
    review_path, schedule,
    selection::{eligible, Selection, Trigger},
    trees::activation::identity,
    EditTarget, Launch, Next, Scope,
};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::time::Instant;
use vsr_lsp::InstalledExtension;

#[derive(Debug)]
pub(in crate::host) struct Folder {
    pub path: PathBuf,
    label: String,
    session: Weak<()>,
    identity: Option<(u64, u64)>,
    pub revoked: bool,
}

fn local(path: &Path) -> bool {
    if !path.is_absolute()
        || path.components().any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    {
        !path.as_os_str().as_encoded_bytes().starts_with(b"//")
    }
}

// Workspace roots are canonical. Never silently use active_root's fallback
// to the first folder for an untitled editor or a file outside this workspace.
pub(crate) fn selected(state: &VsrAppState) -> Result<&(PathBuf, String), &'static str> {
    if state.remote.is_mounted() || state.folders.is_empty() {
        return Err("Extension tests require a local workspace folder.");
    }
    if let [folder] = state.folders.as_slice() {
        return (state.workspace_root.as_ref() == Some(&folder.0))
            .then_some(folder)
            .ok_or("Reopen the workspace folder to use extension tests.");
    }
    let missing = "Open a file in the folder you want to test.";
    let file = state.active_doc().and_then(|doc| doc.path.as_ref()).ok_or(missing)?;
    let root = state.active_root().filter(|p| file.starts_with(p)).ok_or(missing)?;
    let chosen = state.folders.iter().find(|(path, _)| path == root).ok_or(missing)?;
    if !local(root) || root.to_str().is_none() {
        return Err("Folder tests require a local Unicode path.");
    }
    for other in &state.folders {
        if std::ptr::eq(other, chosen) {
            continue;
        }
        if root.starts_with(&other.0) || other.0.starts_with(root) {
            return Err(
                "Nested or duplicate workspace folders are ambiguous. Open this folder separately.",
            );
        }
    }
    Ok(chosen)
}

impl Folder {
    pub fn capture(state: &VsrAppState) -> Result<Self> {
        let (path, label) = selected(state).map_err(anyhow::Error::msg)?;
        ensure!(state.folders.len() > 1, "Expected a multi-root workspace.");
        Ok(Self {
            path: path.clone(),
            label: label.clone(),
            session: state.git.session(),
            identity: None,
            revoked: false,
        })
    }

    pub fn check(&self, state: &VsrAppState) -> Result<()> {
        ensure!(
            !self.revoked
                && state.git.valid(&self.session)
                && state.folders.len() > 1
                && selected(state)
                    .is_ok_and(|(path, label)| path.as_os_str() == self.path.as_os_str()
                        && label == &self.label),
            "The active test folder changed. Load the adapter again."
        );
        Ok(())
    }

    pub fn verify(&mut self) -> Result<()> {
        let current = identity(&self.path)?;
        ensure!(
            self.identity.is_none_or(|old| old == current),
            "Test folder replaced. Review again."
        );
        self.identity = Some(current);
        Ok(())
    }

    pub fn description(&self) -> String {
        format!("Test Explorer will send only the following workspace folder and no editor text. Node will start in this directory.\n{}\n\nOnly test requests are enabled. Switching folders stops the adapter. Node still has full filesystem access.", review_path(&self.path))
    }

    fn folders(&self) -> Result<Value> {
        Ok(json!([[node_path(&self.path)?, self.label]]))
    }

    pub fn activate(&self, state: &VsrAppState, mut request: Value) -> Result<(Value, Pending)> {
        self.check(state)?;
        ensure!(self.identity.is_some(), "Review the test folder before activation.");
        request["folders"] = self.folders()?;
        request["testFolder"] = Value::Bool(true);
        request["activateOnly"] = Value::Bool(true);
        Ok((
            request,
            Pending {
                started: Instant::now(),
                activation: true,
                after_activation: None,
                target: None,
                test: None,
                tree: None,
            },
        ))
    }

    // Central egress guard. A future command or view cannot accidentally
    // attach a neighbouring editor or expand this process's folder list.
    pub fn check_request(&self, request: &Value, pending: &Pending) -> Result<()> {
        ensure!(
            !self.revoked
                && request["folders"] == self.folders()?
                && request.as_object().is_some_and(|obj| (pending.activation
                    && request["activateOnly"] == true
                    && request["testFolder"] == true
                    && obj.contains_key("entry")
                    && obj.contains_key("manifest")
                    && obj.len() == 5)
                    || (pending.test.is_some()
                        && request["test"]["scoped"] == true
                        && obj.len() == 2)),
            "This extension host is limited to the approved test folder."
        );
        Ok(())
    }
}

pub(crate) fn load(state: &mut VsrAppState, package: PathBuf) {
    begin(state, package, None);
}

pub(crate) fn installed(state: &VsrAppState) -> Vec<&InstalledExtension> {
    if selected(state).is_ok() {
        eligible(state).collect()
    } else {
        Vec::new()
    }
}

pub(crate) fn load_installed(state: &mut VsrAppState, extension: InstalledExtension) {
    let path = extension.path.clone();
    let target = EditTarget::capture(state);
    if state.folders.len() == 1 {
        // The ordinary host shares the current editor on activation. Keep the
        // exact installation pinned through review instead of running a bare path.
        let selection = Selection { extension, target, trigger: Trigger::SharedTests };
        if let Err(error) = selection.check_current(state) {
            state.toast(vsr_core::NotificationLevel::Warning, error.to_string());
            return;
        }
        crate::host::begin(state, path, Some(selection));
        return;
    }
    let selection = Selection { extension, target, trigger: Trigger::FolderTests };
    begin(state, path, Some(selection));
}

fn begin(state: &mut VsrAppState, package: PathBuf, selection: Option<Selection>) {
    if state.host.busy() {
        return;
    }
    let Ok(mut folder) = Folder::capture(state) else { return };
    let data = state.paths.data_dir.clone();
    let scope = Scope::capture(state).ok();
    schedule(state, Next::Review, move || {
        folder.verify()?;
        let mut launch = Launch::prepare(&data, package, scope.as_ref(), selection)?;
        launch.test_folder = Some(folder);
        Ok(launch)
    });
}

#[test]
fn scoped_activation_omits_editors_and_never_uses_an_ambiguous_fallback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // macOS resolves the system temporary directory under /private.
    // Check the whole wire payload instead of searching path text for a draft.
    let base = dir.path().canonicalize()?.join("private");
    std::fs::create_dir(&base)?;
    let first = base.join("one");
    let second = base.join("two");
    std::fs::create_dir(&first)?;
    std::fs::create_dir(&second)?;
    let mut state = crate::host::snapshot_tests::isolated(&base)?;
    state.workspace_root = Some(first.clone());
    state.folders = vec![(first.clone(), "Same".into()), (second.clone(), "Same".into())];
    state.new_untitled_tab();
    assert!(selected(&state).is_err());
    let doc = state.active_doc_mut().unwrap();
    doc.insert_text("private draft");
    doc.path = Some(base.join("external"));
    assert!(selected(&state).is_err());
    state.active_doc_mut().unwrap().path = Some(second.join("test"));
    let mut folder = Folder::capture(&state)?;
    folder.verify()?;
    let (request, pending) =
        folder.activate(&state, json!({"entry":"fixture","manifest":"fixture"}))?;
    folder.check_request(&request, &pending)?;
    assert_eq!(
        request,
        json!({
            "entry": "fixture",
            "manifest": "fixture",
            "folders": [[node_path(&second)?, "Same"]],
            "testFolder": true,
            "activateOnly": true,
        })
    );
    for (field, value) in [
        ("doc", json!({})),
        ("root", json!(first)),
        ("command", json!("run")),
        ("folders", json!([[node_path(&first)?, "Same"]])),
    ] {
        let mut bad = request.clone();
        bad[field] = value;
        assert!(folder.check_request(&bad, &pending).is_err());
    }
    for path in [base.clone(), second.clone(), second.join("child")] {
        state.folders.push((path, "Extra".into()));
        assert!(folder.check(&state).is_err());
        state.folders.pop();
    }
    state.active_doc_mut().unwrap().path = Some(first.join("test"));
    assert!(folder.check(&state).is_err());
    std::fs::rename(&second, base.join("replaced"))?;
    #[cfg(unix)]
    std::fs::create_dir(&second)?;
    #[cfg(not(unix))]
    std::fs::write(&second, "replaced")?;
    assert!(folder.verify().is_err());
    Ok(())
}
