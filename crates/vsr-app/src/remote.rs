//! Interactive OpenSSH terminals and temporary, Linux-only SSHFS workspaces.
mod mount;
#[cfg(test)]
mod session_tests;
mod workspace;

use egui::{Context, Key};
use mount::Mount;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use vsr_core::NotificationLevel;
use vsr_terminal::TerminalSpawnOptions;
use workspace::Workspace;

use crate::state::{Overlay, VsrAppState};

fn destination_parts(destination: &str) -> Option<(&str, &str)> {
    let (user, host) = destination.split_once('@')?;
    let valid_name = |s: &str| {
        !s.is_empty()
            && !s.starts_with(['-', '.'])
            && !s.ends_with('.')
            && !s.contains("..")
            && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
    };
    if user.len() > 64
        || host.len() > 253
        || !valid_name(user)
        || !(valid_name(host) || host.parse::<std::net::Ipv6Addr>().is_ok())
    {
        return None;
    }
    Some((user, host))
}

fn ssh_options(destination: &str, program: &Path) -> Option<TerminalSpawnOptions> {
    destination_parts(destination)?;
    if !program.is_absolute() {
        return None;
    }
    Some(
        TerminalSpawnOptions::default()
            .with_shell(program.to_str()?)
            .with_args(["--", destination]),
    )
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    let mut requested = None;
    let mut detach = false;
    let modal = egui::Modal::new("remote_ssh_terminal".into()).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 70.).clamp(170., 420.));
        ui.heading("Remote - SSH");
        ui.label("Enter user@host to open a terminal on the remote host.");
        let input = ui.add(
            egui::TextEdit::singleline(&mut state.overlay_query)
                .desired_width(f32::INFINITY)
                .hint_text("user@host"),
        );
        if std::mem::take(&mut state.overlay_focus_requested) {
            input.request_focus();
        }
        let valid = destination_parts(&state.overlay_query).is_some();
        if !valid && !state.overlay_query.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, "Enter user@host without SSH options.");
        }
        ui.label("Use an OpenSSH host alias for custom ports or identity files.");
        let buttons=ui.horizontal(|ui| {
            let connect = ui.add_enabled(valid, egui::Button::new("Open Terminal")).clicked()
                || (input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
            (valid && connect, ui.button("Cancel").clicked())
        })
        .inner;
        if cfg!(target_os="linux") {
            ui.separator();
            ui.strong("Open Remote Folder (SSHFS)");
            if let Some(mount)=&state.remote.mounted {
                ui.label(mount.local.display().to_string());
                if mount.previous.is_empty() && state.workspace_root.as_ref() == Some(&mount.local) {
                    ui.label("Open a local folder before disconnecting.");
                }
                detach=ui.button("Disconnect and close remote tabs").clicked();
            } else if state.remote.pending.is_some() {
                ui.label("Mounting via SSHFS…");
            } else {
                ui.label("Only open trusted projects. Tools run locally and saves update remote files. Requires SSHFS, a known host and key authentication.");
                ui.add(egui::TextEdit::singleline(&mut state.remote.path).hint_text("/home/user/project").desired_width(f32::INFINITY));
                let spec=source(&state.overlay_query,&state.remote.path);
                let ready = Workspace::can_leave(state);
                if let Err(reason) = ready {
                    ui.label(reason);
                }
                if ui.add_enabled(spec.is_some() && ready.is_ok(),egui::Button::new("Mount and open folder")).clicked() {
                    requested=spec;
                }
            }
        }
        buttons
    });
    let close = modal.should_close();
    let (connect, cancel) = modal.inner;
    if !close && !cancel && detach {
        if let Err(err) = disconnect(state) {
            state.toast(NotificationLevel::Error, err);
            return;
        }
    }
    let mounting = requested.is_some();
    if !close && !cancel {
        if let Some(spec) = requested {
            if let Err(error) = begin(state, spec) {
                state.toast(NotificationLevel::Error, error);
                return;
            }
            ctx.request_repaint();
        }
    }
    if close || cancel || connect || mounting || detach {
        ctx.memory_mut(|m| m.stop_text_input());
        state.overlay = Overlay::None;
        let destination = std::mem::take(&mut state.overlay_query);
        if connect && !close && !cancel {
            if let Some(options) =
                vsr_lsp::find_in_path("ssh").and_then(|path| ssh_options(&destination, &path))
            {
                state.start_terminal(options, Some(format!("SSH: {destination}")));
            } else {
                state.toast(
                    NotificationLevel::Error,
                    "Cannot find ssh in an absolute PATH directory.",
                );
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Session {
    path: String,
    pending: Option<Receiver<Result<Mount, String>>>,
    mounted: Option<Mount>,
}

fn source(dest: &str, path: &str) -> Option<String> {
    if !path.starts_with('/') || path.chars().any(char::is_control) {
        return None;
    }
    let (u, h) = destination_parts(dest)?;
    if h.contains(':') {
        Some(format!("{u}@[{h}]:{path}"))
    } else {
        Some(format!("{dest}:{path}"))
    }
}

impl Session {
    pub(crate) fn is_mounted(&self) -> bool {
        self.mounted.is_some()
    }

    pub(crate) fn contains_path(&self, path: &Path) -> bool {
        self.mounted.as_ref().is_some_and(|mount| path.starts_with(&mount.local))
    }

    pub(crate) fn check_write(&self, path: &Path) -> Result<(), String> {
        if let Some(mount) = &self.mounted {
            if path.starts_with(&mount.local) {
                mount.ensure_attached()?;
            }
        }
        Ok(())
    }
}

fn begin(state: &mut VsrAppState, spec: String) -> Result<(), String> {
    if state.remote.pending.is_some() || state.remote.is_mounted() {
        return Err("Disconnect the current SSHFS session first.".into());
    }
    let previous = Workspace::capture(state)?;
    let (tx, rx) = mpsc::channel();
    state.remote.pending = Some(rx);
    state.runtime.spawn_blocking(move || {
        let _ = tx.send(Mount::connect(spec, previous));
    });
    Ok(())
}

fn attach(state: &mut VsrAppState, mount: Mount) -> Result<(), String> {
    if state.remote.is_mounted() || Workspace::capture(state)? != mount.previous {
        return Err("Workspace changed while connecting. Open the remote folder again.".into());
    }
    mount.previous.validate()?;
    mount.ensure_attached()?;
    // Finish the local checkpoint before giving up ownership. Otherwise a
    // recent save could revive an older dirty draft on the return trip.
    if state.hot_exit_enabled {
        crate::session::save(state).map_err(|e| format!("Cannot save the local session: {e}"))?;
    }
    let local = mount.local.clone();
    state.remote.mounted = Some(mount);
    state.open_folder(&local);
    if state.workspace_root.as_ref() != Some(&local) {
        state.remote.mounted = None;
        return Err("Could not open the SSHFS folder.".into());
    }
    state.hot_exit_enabled = false;
    state.session_lock = None;
    state.toast(NotificationLevel::Info, "SSHFS connected. Hot exit disabled until disconnect.");
    Ok(())
}

pub(crate) fn poll(state: &mut VsrAppState, ctx: &Context) {
    let Some(rx) = &state.remote.pending else {
        return;
    };
    let result = match rx.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
            return;
        }
        Err(TryRecvError::Disconnected) => Err("SSHFS worker exited".into()),
    };
    state.remote.pending = None;
    if let Err(err) = result.and_then(|mount| attach(state, mount)) {
        state.toast(NotificationLevel::Error, err);
    }
}

fn disconnect(state: &mut VsrAppState) -> Result<(), String> {
    let Some(mount) = &state.remote.mounted else { return Ok(()) };
    let local = mount.local.clone();
    if state.has_dirty_tabs() {
        return Err("Save your edits before disconnecting.".into());
    }
    // A user can open another local project while the mount is live. Keep
    // that project, but do not leave an active root under a detached mount.
    if state.workspace_root.as_ref() == Some(&local)
        && state.workspace_file.is_none()
        && state.folders.len() == 1
    {
        Workspace::can_leave(state)?;
        let previous = mount.previous.clone();
        previous.restore(state)?;
    } else if state.folders.iter().any(|(p, _)| p.starts_with(&local))
        || state.workspace_id().is_some_and(|p| p.starts_with(&local))
    {
        return Err("Save the workspace and open a local folder before disconnecting.".into());
    }
    let ids: Vec<_> = state
        .tabs
        .iter()
        .filter(|t| t.file_path().is_some_and(|p| p.starts_with(&local)))
        .map(|t| t.id)
        .collect();
    for id in ids {
        state.close_tab(id);
    }
    if let Some(mount) = &mut state.remote.mounted {
        mount.unmount()?;
    }
    state.remote.mounted = None;
    // The desktop loop reacquires the local recovery lock before enabling
    // Hot Exit. Never reuse a stale preference or claim another window's lock.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sshfs_uses_literal_path_and_validated_destination() {
        assert_eq!(source("a@host", "/a b; echo xyz").unwrap(), "a@host:/a b; echo xyz");
        assert_eq!(source("a@::1", "/x").unwrap(), "a@[::1]:/x");
        assert!(source("-o@host", "/a").is_none());
        assert!(source("a@host", "../relative").is_none());
        assert!(source("a@host", "/a\n").is_none());
    }

    #[test]
    fn cleanup_never_deletes_files_in_a_mount_directory() {
        let root = tempfile::tempdir().unwrap();
        let local = root.path().join("mount");
        std::fs::create_dir(&local).unwrap();
        std::fs::write(local.join("keep"), "contents").unwrap();
        drop(Mount::fixture(local.clone(), Workspace::default(), None));
        assert!(local.join("keep").is_file());
    }

    #[test]
    fn ssh_uses_one_literal_destination_argument() {
        for target in ["alice@dev-box", "john.doe@host.example", "a@127.0.0.1", "u@::1"] {
            let path = std::env::current_exe().unwrap();
            assert!(ssh_options(target, Path::new("ssh")).is_none());
            let options = ssh_options(target, &path).unwrap();
            assert_eq!(options.shell.as_deref(), path.to_str());
            assert_eq!(options.args, ["--", target]);
        }
    }

    #[test]
    fn ssh_rejects_options_commands_and_missing_fields() {
        for target in [
            "", "host", "@host", "a@", "a@b@c", "-o@host", "a@-v", "a@b:22", "a@b ls", "a@b\n",
            "a@b;echo", "a@$(cmd)", "a@b\0",
        ] {
            assert!(destination_parts(target).is_none(), "{target:?}");
        }
    }
}
