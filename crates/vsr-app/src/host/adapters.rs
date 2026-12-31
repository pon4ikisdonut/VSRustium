//! Registrations live only as long as the exact approved host. An adapter
//! request uses the existing serial stdio channel and never targets an editor.
use super::{node_path, Host, Pending, Reply, VsrAppState};
use crate::testing::adapter::Job;
use anyhow::{ensure, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;
use vsr_core::NotificationLevel;

mod folder;
pub(super) use folder::Folder;
pub(crate) use folder::{installed, load, load_installed, selected};
mod stream;
pub(super) use stream::Mailbox;
pub(crate) use stream::Progress;

pub(crate) fn progress(state: &VsrAppState, controller: &Arc<Controller>) -> Option<Progress> {
    let job = state.host.pending.as_ref()?.test.as_ref()?;
    if job.cancel_sent.is_some() || !current(state, controller) {
        return None;
    }
    state.host.process.as_ref()?.take_progress().filter(|p| p.serial == controller.serial)
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct Profile {
    pub serial: u32,
    pub label: String,
    pub coverage: bool,
    #[serde(rename = "isDefault")]
    pub is_default: bool,
    pub tag: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub(crate) struct Controller {
    pub id: String,
    pub label: String,
    serial: u32,
    pub profiles: Vec<Profile>,
}

pub(super) fn update(host: &mut Host, registrations: Vec<Controller>) -> Result<()> {
    fn valid(value: &str) -> bool {
        value.len() <= 512 && !value.trim().is_empty() && !value.chars().any(char::is_control)
    }
    ensure!(registrations.len() <= 16, "Too many extension test controllers");
    let mut active: Vec<Arc<Controller>> = Vec::new();
    for item in registrations {
        let mut serials = std::collections::BTreeSet::new();
        ensure!(
            valid(&item.id)
                && valid(&item.label)
                && item.profiles.len() <= 32
                && item.profiles.iter().all(|p| {
                    p.serial > 0
                        && serials.insert(p.serial)
                        && valid(&p.label)
                        && p.tag.as_deref().is_none_or(valid)
                })
                && !active.iter().any(|other| other.id == item.id || other.serial == item.serial),
            "Invalid or duplicate extension test controller"
        );
        // Keep identity across refresh. A replacement process starts with an
        // empty list, even if it reuses all the same IDs and serial numbers.
        let existing = host.controllers.iter().find(|old| old.as_ref() == &item);
        active.push(existing.cloned().unwrap_or_else(|| Arc::new(item)));
    }
    host.controllers = active;
    Ok(())
}

pub(crate) fn available(state: &VsrAppState) -> &[Arc<Controller>] {
    let approved = match &state.host.test_folder {
        Some(folder) => folder.check(state).is_ok(),
        None => state.folders.len() == 1 && selected(state).is_ok(),
    };
    if approved
        && state.host.workspace.as_ref().is_some_and(|w| w.matches(state))
        && state.host.process.is_some()
    {
        &state.host.controllers
    } else {
        &[]
    }
}

pub(crate) fn current(state: &VsrAppState, controller: &Arc<Controller>) -> bool {
    available(state).iter().any(|active| Arc::ptr_eq(active, controller))
}

pub(crate) fn busy(state: &VsrAppState) -> bool {
    state.host.busy()
}

pub(crate) fn source(state: &VsrAppState) -> Option<&std::path::Path> {
    state.host.source.as_deref()
}

pub(crate) fn reload_candidate(state: &VsrAppState) -> Option<&std::path::Path> {
    let host = &state.host;
    if host.test_folder.is_none()
        && !host.controllers.is_empty()
        && host.workspace.as_ref().is_some_and(|w| w.matches(state))
    {
        return host.source.as_deref();
    }
    None
}

pub(crate) fn submit(
    state: &mut VsrAppState,
    controller: &Arc<Controller>,
    mut test: Value,
    job: Job,
) -> Result<()> {
    ensure!(!busy(state), "Extension host is busy");
    ensure!(current(state, controller), "Test controller changed. Select an adapter again.");
    let (root, label) = selected(state).map_err(anyhow::Error::msg)?;
    if state.host.test_folder.is_some() {
        test["scoped"] = json!(true);
    }
    test["id"] = json!(controller.id);
    test["serial"] = json!(controller.serial);
    let request = json!({"folders":[[node_path(root)?, label]], "test":test});
    // Reserve room for the stream sequence assigned by the writer.
    ensure!(
        serde_json::to_vec(&request)?.len() + 32 <= 3 * 1024 * 1024,
        "Test request exceeds 3 MiB"
    );
    state.host.send(
        request,
        Pending {
            started: Instant::now(),
            activation: false,
            after_activation: None,
            target: None,
            test: Some(job),
            tree: None,
        },
    )?;
    state.request_repaint();
    Ok(())
}

pub(super) fn cancel_if_requested(state: &mut VsrAppState) {
    // Revoke immediately, even when the user returns to this folder before
    // the adapter has acknowledged cancellation.
    let revoked = state.host.test_folder.as_ref().is_some_and(|f| f.check(state).is_err());
    if revoked {
        if !state.host.pending.as_ref().is_some_and(|p| p.test.is_some()) {
            super::review::dismiss(state);
            state.host = Host { checking: state.host.checking.take(), ..Host::default() };
            state.toast(NotificationLevel::Info, "Test folder changed. Adapter stopped.");
            return;
        }
        if let Some(folder) = &mut state.host.test_folder {
            folder.revoked = true;
        }
    }
    let Some(job) = state.host.pending.as_mut().and_then(|p| p.test.as_mut()) else { return };
    if !revoked && !job.cancelled() {
        return;
    }
    if let Some(sent) = job.cancel_sent {
        if sent.elapsed() < std::time::Duration::from_secs(2) {
            return;
        }
    } else if state.host.process.as_ref().is_some_and(|p| p.cancel_test().is_ok()) {
        job.cancel_sent = Some(Instant::now());
        return;
    }
    // A blocked event loop or an uncooperative handler cannot be interrupted in JS.
    state.host = Host::default();
    state.toast(NotificationLevel::Info, "Tests cancelled. Unresponsive extension host stopped.");
}

pub(super) fn finish(state: &mut VsrAppState, ctx: &egui::Context, mut job: Job, reply: Reply) {
    if state.host.test_folder.as_ref().is_some_and(|f| f.revoked) {
        state.host = Host::default();
        return;
    }
    state.host.commands = reply.commands;
    // Keep the live registrations, but never publish stale output after Cancel.
    if job.cancelled() {
        return;
    }
    for message in reply.messages.into_iter().take(8) {
        state.toast(NotificationLevel::Info, message);
    }
    let result = if reply.edited.is_some() {
        Err("Test adapters cannot submit editor edits.".to_owned())
    } else {
        reply.tests.ok_or_else(|| reply.error.unwrap_or_else(|| "Missing adapter response".into()))
    };
    job.finish(state, ctx, result);
}

#[cfg(test)]
pub(crate) fn approve_fixture(state: &mut VsrAppState, directory: &std::path::Path) -> Result<()> {
    let scope = super::Scope::capture(state).map_err(anyhow::Error::msg)?;
    super::Launch::prepare(&state.paths.data_dir, directory.to_owned(), Some(&scope), None)?
        .start_approved(state)
}

#[cfg(test)]
#[test]
fn profile_registry_rejects_duplicate_serials_bad_tags_and_excess_entries() -> Result<()> {
    let mut host = Host::default();
    let row = |serial: u32| json!({"serial":serial,"label":"Run","coverage":false,"isDefault":false,"tag":"fast"});
    let mut controller =
        json!({"id":"tests","label":"Tests","serial":1,"profiles":[row(2), row(3)]});
    update(&mut host, vec![serde_json::from_value(controller.clone())?])?;
    let previous = host.controllers[0].clone();
    for (field, invalid) in [("serial", json!(2)), ("tag", json!("bad\nvalue"))] {
        let mut changed = controller.clone();
        changed["profiles"][1][field] = invalid;
        assert!(update(&mut host, vec![serde_json::from_value(changed)?]).is_err());
    }
    controller["profiles"] = (2..35).map(row).collect::<Vec<_>>().into();
    assert!(update(&mut host, vec![serde_json::from_value(controller)?]).is_err());
    assert!(Arc::ptr_eq(&previous, &host.controllers[0]));
    Ok(())
}
