use super::*;
use crate::host::{snapshot_tests::isolated, Launch, Next};
use serde_json::json;
use std::{fs, time::Duration};

const ENTRY: &str = "exports.activate = () => { throw Error('unexpected launch'); };";

fn project(root: &Path) -> Result<VsrAppState> {
    let root = root.canonicalize()?;
    let mut state = isolated(&root)?;
    let folder = root.join("tree project");
    fs::create_dir(&folder)?;
    state.workspace_root = Some(folder.clone());
    state.folders.push((folder, "Project".into()));
    state.active_view = ActivityView::Extensions;
    state.sidebar_visible = true;
    Ok(state)
}

fn install(state: &VsrAppState, name: &str, views: Value) -> Result<InstalledExtension> {
    let dir = tempfile::tempdir()?;
    fs::write(
        dir.path().join("package.json"),
        json!({
            "publisher":"demo","name":name,"version":"1.0.0","main":"index.cjs",
            "activationEvents":["*", "onView:demo.explicit","onView:demo.explicit",
                "onView:demo.missing","onView:demo.web","onView:demo.hidden"],
            "contributes":{"views":views}
        })
        .to_string(),
    )?;
    fs::write(dir.path().join("index.cjs"), ENTRY)?;
    Ok(crate::install::install_folder(dir.path(), &state.paths.data_dir, None, None)?
        .package
        .unwrap())
}

fn checked(state: &mut VsrAppState, next: Next) -> Result<Launch> {
    let check = state.host.checking.take().context("missing check")?;
    ensure!(check.next == next && check.target.matches(state));
    check.result.recv_timeout(Duration::from_secs(8))?
}

#[test]
fn only_unambiguous_enabled_local_tree_contributions_offer_activation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = project(temp.path())?;
    let ext = install(
        &state,
        "one",
        json!({
            "explorer":[
                {"id":"demo.explicit","name":"First","type":"tree"},
                {"id":"demo.implicit","name":"Second"},
                {"id":"demo.web","name":"Web","type":"webview"},
                {"id":"demo.hidden","name":"Hidden","when":"false"},
                {"id":"workbench.view.explorer","name":"Explorer"},
                {"id":"demo.duplicate","name":"Duplicate"},
                {"id":"bad id","name":"Bad ID"},
                {"id":"demo.bad","name":"Bad\nName"},
                {"id":"demo.incomplete"}
            ],
            "custom":[{"id":"demo.duplicate","name":"Other"}]
        }),
    )?;
    state.refresh_extensions();
    let items = offers(&state).remove(ext.path.as_path()).unwrap();
    assert_eq!(
        items.iter().map(|o| (o.id, o.explicit)).collect::<Vec<_>>(),
        [("demo.explicit", true), ("demo.implicit", false)]
    );
    for rejected in ["demo.missing", "demo.web", "demo.hidden", "demo.duplicate"] {
        activate(&mut state, &ext.id, rejected);
        assert!(!state.host.busy() && state.host.process.is_none());
    }
    state.host.owner = Some(ext.id.clone());
    assert!(offers(&state).is_empty());
    state.host.owner = None;
    state.extensions.set_workspace_disabled([ext.path.clone()].into_iter().collect());
    assert!(offers(&state).is_empty());
    install(&state, "second", json!({"explorer":[{"id":"demo.explicit","name":"Conflict"}]}))?;
    state.refresh_extensions();
    let found = offers(&state);
    assert_eq!(found.len(), 1);
    assert_eq!(found[ext.path.as_path()].len(), 1);
    assert_eq!(found[ext.path.as_path()][0].id, "demo.implicit");
    Ok(())
}

#[test]
fn approval_rechecks_package_folder_editor_and_new_conflicting_installations() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = project(temp.path())?;
    let views = json!({"explorer":[{"id":"demo.explicit","name":"First"}]});
    let ext = install(&state, "one", views.clone())?;
    state.refresh_extensions();
    state.new_untitled_tab();
    let request = |state: &mut VsrAppState| {
        activate(state, &ext.id, "demo.explicit");
        checked(state, Next::Review)
    };
    let launch = request(&mut state)?;
    let details = launch.description(&state);
    for expected in
        ["onView:demo.explicit", "demo.one", "tree project", "unsandboxed", "unsaved text"]
    {
        assert!(details.contains(expected), "{details}");
    }
    state.active_doc_mut().unwrap().insert_text("not approved");
    assert!(launch.approve(&mut state).is_err());
    let launch = request(&mut state)?;
    let entry = ext.path.join("index.cjs");
    fs::write(&entry, "throw Error('changed')")?;
    launch.approve(&mut state)?;
    assert!(checked(&mut state, Next::StartApproved).is_err());
    fs::write(entry, ENTRY)?;
    let launch = request(&mut state)?;
    let root = state.workspace_root.as_ref().unwrap();
    fs::rename(root, root.with_file_name("original"))?;
    fs::create_dir(root)?;
    launch.approve(&mut state)?;
    assert!(checked(&mut state, Next::StartApproved).is_err());
    let launch = request(&mut state)?;
    install(&state, "second", views)?;
    launch.approve(&mut state)?;
    assert!(checked(&mut state, Next::StartApproved).is_err());
    assert!(state.host.process.is_none());
    Ok(())
}

#[test]
fn a_missing_provider_never_selects_an_unrelated_sole_view() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut state = project(temp.path())?;
    let ext = install(&state, "one", json!({"explorer":[{"id":"demo.implicit","name":"First"}]}))?;
    state.refresh_extensions();
    activate(&mut state, &ext.id, "demo.implicit");
    let launch = checked(&mut state, Next::Review)?;
    let Trigger::View(view) = launch.selection.unwrap().trigger else { panic!() };
    state.host.trees.update(serde_json::from_value(json!({
        "version":1,"items":[{"id":"unrelated","title":"Other","serial":1,"revision":1}]
    }))?)?;
    view.open(&mut state);
    assert_eq!(state.active_view, ActivityView::Extensions);
    assert!(state.host.trees.selected.is_none() && state.host.trees.due.is_none());
    assert!(state.status_toast.unwrap().message.contains("did not register tree provider"));
    Ok(())
}
