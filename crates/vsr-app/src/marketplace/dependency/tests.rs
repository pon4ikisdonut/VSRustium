use super::*;
use crate::{
    install::dependencies::Snapshot,
    marketplace::{Candidate, Source},
};
use egui::Context as UiContext;
use serde_json::json;
use std::{
    fs,
    path::Path,
    sync::{mpsc, Mutex},
};

fn package(root: &Path, name: &str, required: &[&str], pack: &[&str]) -> Result<install::Change> {
    let source = root.join(name);
    fs::create_dir(&source)?;
    fs::write(
        source.join("package.json"),
        json!({
            "name": name, "publisher": "local", "version": "1.0.0",
            "contributes": {"languages": [{"id":name}]},
            "extensionDependencies": required, "extensionPack": pack
        })
        .to_string(),
    )?;
    install::install_folder(&source, &root.join("data"), None, None)
}

fn setup(root: &Path) -> Result<(VsrAppState, UiContext, Report)> {
    let paths =
        AppPaths::from_root_dirs(root.join("config"), root.join("data"), root.join("cache"));
    let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
    let ctx = UiContext::default();
    for change in [
        package(root, "group", &["local.parent", "local.second"], &["local.optional"])?,
        package(root, "parent", &["Local.First"], &[])?,
    ] {
        state.extensions.update_local(&change.id, change.package);
    }
    select(&mut state, &ctx, "local.group".into(), ExtensionSource::VsRustium);
    let ext = state.extensions.local("local.group").unwrap();
    let report =
        Snapshot::capture(&state.paths.data_dir, &state.extensions, &ext.manifest).resolve()?;
    Ok((state, ctx, report))
}

fn first(state: &VsrAppState, ctx: &UiContext, report: &Report) -> Result<Arc<Link>> {
    let source = state.extensions.local("local.group").unwrap();
    let entry = &report.required[1];
    assert_eq!(entry.id, "Local.First");
    assert_eq!(entry.via.as_deref(), Some("local.parent"));
    Link::capture(state, ctx, source, report, entry, false).map(Arc::new)
}

fn stub(query: &str) -> Result<Vec<Item>> {
    assert_eq!(query, "@id:Local.First");
    Ok(vec![Item::parse(&json!({
        "namespace":"local", "name":"first", "version":"1.0.0",
        "files":{"download":"https://open-vsx.org/api/demo.vsix","sha256":"https://open-vsx.org/api/demo.sha256"}
    })).unwrap()])
}

#[test]
fn dependency_install_can_return_to_two_remaining_choices_without_another_request() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let (mut state, ctx, report) = setup(root)?;
    let link = first(&state, &ctx, &report)?;
    let result = link.fetch(stub)?;
    let mut browser = Browser { dependency: Some(link), entries: result, ..Browser::default() };
    assert!(state.extensions.local("local.first").is_none());
    browser.review(
        &state,
        Candidate {
            id: "local.first".into(),
            version: "1.0.0".into(),
            source: Source::Registry(browser.entries[0].clone()),
            references: None,
        },
    );
    assert!(browser.review.take().is_some() && state.extensions.local("local.first").is_none());
    // Simulate the confirmed install with a real local package and no network.
    browser.finish(&mut state, &ctx, package(root, "first", &[], &[])?);
    assert_eq!(state.extensions_query, "@id:local.first");
    assert!(browser.dependency.is_none() && browser.entries.is_empty());
    let saved = ctx.data(|d| d.get_temp::<Option<Arc<Link>>>(Id::new(BACK))).flatten().unwrap();
    assert!(saved.source_current(&state));
    let now = Snapshot::capture(&state.paths.data_dir, &state.extensions, &saved.source.manifest)
        .resolve()?;
    assert_eq!(now.required[1].status, Status::Installed);
    assert_eq!(now.required[2].status, Status::Missing);
    assert_eq!(now.pack[0].status, Status::Missing);
    let optional = Link::capture(&state, &ctx, &saved.source, &now, &now.pack[0], true)?;
    assert!(optional
        .fetch(|query| {
            assert_eq!(query, "@id:local.optional");
            stub("@id:Local.First")
        })
        .is_err());
    assert!(!super::super::busy(&ctx));
    Ok(())
}

#[test]
fn dependency_check_rejects_replaced_sources_before_or_during_lookup() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (state, ctx, report) = setup(temp.path())?;
    let link = first(&state, &ctx, &report)?;
    let entry = state.extensions.local("local.parent").unwrap().path.join("package.json");
    let original = fs::read(&entry)?;
    assert!(link
        .fetch(|query| {
            fs::write(&entry, "{}")?;
            stub(query)
        })
        .is_err());
    assert!(link.fetch(|_| panic!("stale request")).is_err());
    fs::write(&entry, original)?;
    fs::create_dir(state.paths.extensions_dir().join("LOCAL.FIRST"))?;
    assert!(link.fetch(|_| panic!("already installed")).is_err());
    Ok(())
}

#[test]
fn dependency_reply_is_not_reused_after_workspace_change() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut state, ctx, report) = setup(temp.path())?;
    let link = first(&state, &ctx, &report)?;
    let (tx, rx) = mpsc::channel();
    assert!(tx.send(Ok(Outcome::Found(link.fetch(stub)?))).is_ok());
    let mut browser = Browser {
        query: "@id:Local.First".into(),
        task: Some(Arc::new(Mutex::new(rx))),
        dependency: Some(link),
        ..Browser::default()
    };
    state.git = Default::default();
    browser.poll(&mut state, &ctx);
    assert!(browser.entries.is_empty() && browser.query.is_empty() && browser.dependency.is_none());
    assert_eq!(browser.message, CHANGED);
    Ok(())
}
