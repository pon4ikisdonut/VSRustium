//! Keep the detached session (including its write guard) until a new
//! mount has been verified. No timer or write failure starts a connection.
use super::{launch, Mount, Overlay, Target, VsrAppState, Workspace};
use egui::{Context, Ui};
use std::path::PathBuf;
use std::sync::Weak;
use vsr_core::NotificationLevel;

const CHANGED: &str = "The remote workspace changed. Review it before reconnecting.";

pub(super) struct Retry {
    local: PathBuf,
    workspace: Weak<()>,
    tabs: Vec<(u64, PathBuf)>,
}

fn ready(state: &VsrAppState, ctx: &Context, mount: &Mount) -> Result<(), &'static str> {
    if state.remote.pending.is_some()
        || state.should_quit
        || !matches!(state.overlay, Overlay::None | Overlay::RemoteSsh)
    {
        return Err("Finish the current operation before reconnecting.");
    }
    if state.has_dirty_tabs() {
        return Err("Unsaved edits. Use Save As outside the remote folder for each remote draft, then save any other edits.");
    }
    if state.workspace_file.is_some()
        || state.workspace_root.as_ref() != Some(&mount.local)
        || state.folders.len() != 1
        || state.folders[0].0 != mount.local
    {
        return Err("Reconnect is only available in the original remote folder.");
    }
    Workspace::can_leave(state)?;
    if !crate::ui::settings_view::drafts::pending(state, ctx).is_empty() {
        return Err("Resolve the pending Settings drafts before reconnecting.");
    }
    if state.git.ordered().iter().any(|repo| {
        !repo.commit_message.is_empty()
            || !repo.stash.message.is_empty()
            || repo.mutation.try_lock().is_err()
    }) {
        return Err("Keep a copy of Git drafts and finish Git operations before reconnecting.");
    }
    if state.search.replace_apply_running || state.task_runner.busy() {
        return Err("Finish running tasks and replacements before reconnecting.");
    }
    Ok(())
}

pub(super) fn controls(state: &VsrAppState, ui: &mut Ui, mount: &Mount) -> bool {
    let text = crate::ui::review::text;
    ui.label(text(&mount.local.to_string_lossy()).as_ref());
    match mount.lost() {
        Ok(false) => {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
            return false;
        }
        Err(reason) => {
            ui.colored_label(ui.visuals().error_fg_color, reason);
            return false;
        }
        Ok(true) => {}
    }
    ui.strong("SSHFS mount lost");
    ui.monospace(&mount.target.destination);
    ui.monospace(text(&mount.target.path).as_ref());
    ui.label("Reconnect opens this folder at a new mount point. Only clean remote tabs will close. Reopen files from Explorer.");
    let ready = ready(state, ui.ctx(), mount);
    if let Err(reason) = ready {
        ui.colored_label(ui.visuals().error_fg_color, reason);
    }
    ui.add_enabled(ready.is_ok(), egui::Button::new("Reconnect")).clicked()
}

fn tabs(state: &VsrAppState, mount: &Mount) -> Vec<(u64, PathBuf)> {
    state
        .tabs
        .iter()
        .filter_map(|tab| {
            let path = tab.file_path()?;
            path.starts_with(&mount.local).then(|| (tab.id, path.to_owned()))
        })
        .collect()
}

fn detached<'a>(state: &'a VsrAppState, ctx: &Context) -> Result<&'a Mount, String> {
    let mount = state.remote.mounted.as_ref().ok_or(CHANGED)?;
    ready(state, ctx, mount)?;
    if !mount.lost()? {
        return Err("This SSHFS folder is still mounted.".into());
    }
    mount.target.source()?;
    Ok(mount)
}

pub(super) fn prepare(
    state: &VsrAppState,
    ctx: &Context,
) -> Result<(Retry, Target, Workspace), String> {
    let mount = detached(state, ctx)?;
    let retry = Retry {
        local: mount.local.clone(),
        workspace: state.git.session(),
        tabs: tabs(state, mount),
    };
    Ok((retry, mount.target.clone(), mount.previous.clone()))
}

pub(super) fn begin(state: &mut VsrAppState, ctx: &Context) -> Result<(), String> {
    let (retry, target, previous) = prepare(state, ctx)?;
    launch(state, target, previous, Some(retry));
    Ok(())
}

impl Retry {
    pub(super) fn finish(
        self,
        state: &mut VsrAppState,
        ctx: &Context,
        fresh: Mount,
    ) -> Result<(), String> {
        let old = detached(state, ctx)?;
        if !state.git.valid(&self.workspace)
            || old.local != self.local
            || old.previous != fresh.previous
            || old.target != fresh.target
            || self.tabs != tabs(state, old)
            || state.remote.contains_path(&fresh.local)
        {
            return Err(CHANGED.into());
        }
        fresh.previous.validate()?;
        fresh.ensure_attached()?;
        let root = fresh.local.clone();
        let label = root.file_name().ok_or(CHANGED)?.to_string_lossy().into_owned();
        // Keep both locations guarded during the transition. In particular,
        // never checkpoint the disconnected workspace as a local session.
        state.remote.retired.push(self.local.clone());
        let old = state.remote.mounted.replace(fresh);
        if !state.activate_folders(vec![(root, label)], None) {
            state.remote.mounted = old;
            state.remote.retired.pop();
            return Err("Could not open the new SSHFS folder. Existing tabs were kept.".into());
        }
        state.close_remote_tabs(&self.local);
        state.toast(
            NotificationLevel::Info,
            "SSHFS reconnected. Reopen remote files from Explorer.",
        );
        Ok(())
    }
}
