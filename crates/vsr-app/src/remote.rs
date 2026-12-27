//! Interactive OpenSSH sessions. Authentication stays inside the terminal.
use egui::{Context, Key};
use vsr_terminal::TerminalSpawnOptions;

use crate::state::{Overlay, VsrAppState};

fn ssh_options(destination: &str) -> Option<TerminalSpawnOptions> {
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
    Some(TerminalSpawnOptions::default().with_shell("ssh").with_args(["--", destination]))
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
        let options = ssh_options(&state.overlay_query);
        if options.is_none() && !state.overlay_query.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, "Enter user@host without SSH options.");
        }
        ui.label("Use an OpenSSH host alias for custom ports or identity files.");
        let buttons=ui.horizontal(|ui| {
            let connect = ui.add_enabled(options.is_some(), egui::Button::new("Open Terminal")).clicked()
                || (input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
            (options.filter(|_| connect), ui.button("Cancel").clicked())
        })
        .inner;
        if cfg!(target_os="linux") {
            ui.separator();
            ui.strong("Open Remote Folder (SSHFS)");
            if let Some(mount)=&state.remote.mounted {
                ui.label(mount.local.display().to_string());
                detach=ui.button("Disconnect and close remote tabs").clicked();
            } else if state.remote.pending.is_some() {
                ui.label("Mounting via SSHFS…");
            } else {
                ui.label("Only open trusted projects. Tools run locally and saves update remote files. Requires SSHFS, a known host and key authentication.");
                ui.add(egui::TextEdit::singleline(&mut state.remote.path).hint_text("/home/user/project").desired_width(f32::INFINITY));
                let spec=source(&state.overlay_query,&state.remote.path);
                if state.has_dirty_tabs() {
                    ui.label("Save edits before switching workspace.");
                }
                if ui.add_enabled(spec.is_some() && !state.has_dirty_tabs(),egui::Button::new("Mount and open folder")).clicked() {
                    requested=spec;
                }
            }
        }
        buttons
    });
    let close = modal.should_close();
    let (options, cancel) = modal.inner;
    if !close && !cancel && detach {
        if let Err(err) = disconnect(state) {
            state.toast(NotificationLevel::Error, err);
            return;
        }
    }
    let mounting = requested.is_some();
    if !close && !cancel {
        if let Some(spec) = requested {
            let (tx, rx) = mpsc::channel();
            let previous = state.workspace_root.clone();
            let hot = state.hot_exit_enabled;
            state.remote.pending = Some(rx);
            state.runtime.spawn_blocking(move || {
                let _ = tx.send(Mount::connect(spec, previous, hot));
            });
            ctx.request_repaint();
        }
    }
    if close || cancel || options.is_some() || mounting || detach {
        ctx.memory_mut(|m| m.stop_text_input());
        state.overlay = Overlay::None;
        let destination = std::mem::take(&mut state.overlay_query);
        if !close && !cancel {
            if let Some(options) = options {
                state.start_terminal(options, Some(format!("SSH: {destination}")));
            }
        }
    }
}

use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use vsr_core::NotificationLevel;

#[derive(Default)]
pub(crate) struct Session {
    path: String,
    pending: Option<Receiver<Result<Mount, String>>>,
    mounted: Option<Mount>,
}
struct Mount {
    local: PathBuf,
    previous: Option<PathBuf>,
    hot_exit: bool,
    attached: bool,
}

fn source(dest: &str, path: &str) -> Option<String> {
    ssh_options(dest)?;
    if !path.starts_with('/') || path.chars().any(char::is_control) {
        return None;
    }
    let (u, h) = dest.split_once('@')?;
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
}
impl Mount {
    fn connect(source: String, previous: Option<PathBuf>, hot_exit: bool) -> Result<Self, String> {
        let local = std::env::temp_dir().canonicalize().map_err(|e| e.to_string())?.join(format!(
            "vsrustium-sshfs-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_micros()
        ));
        let builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        builder.create(&local).map_err(|e| e.to_string())?;
        let mut mount = Self { local, previous, hot_exit, attached: false };
        let output=Command::new("sshfs").args(["-o","BatchMode=yes,StrictHostKeyChecking=yes,ConnectTimeout=12,transform_symlinks,noexec,nosuid,nodev"]).arg(source).arg(&mount.local).output().map_err(|e|format!("Cannot run sshfs: {e}"))?;
        if !output.status.success() {
            return Err(format!("SSHFS mount failed: {}", String::from_utf8_lossy(&output.stderr)));
        }
        mount.attached = true;
        Ok(mount)
    }
    fn unmount(&mut self) -> Result<(), String> {
        if self.attached {
            let output = Command::new("fusermount3")
                .args(["-u", "--"])
                .arg(&self.local)
                .output()
                .map_err(|e| format!("Cannot run fusermount3: {e}"))?;
            if !output.status.success() {
                return Err(format!(
                    "Unmount failed at {}: {}",
                    self.local.display(),
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
            self.attached = false;
        }
        Ok(())
    }
}
impl Drop for Mount {
    fn drop(&mut self) {
        if let Err(e) = self.unmount() {
            tracing::warn!("{e}");
        } else {
            // Never recurse into a mount point.
            let _ = std::fs::remove_dir(&self.local);
        }
    }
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
    match result {
        Ok(mount) if state.workspace_root == mount.previous && !state.has_dirty_tabs() => {
            state.open_folder(&mount.local);
            if state.workspace_root.as_ref() == Some(&mount.local) {
                state.hot_exit_enabled = false;
                state.remote.mounted = Some(mount);
                state.toast(
                    NotificationLevel::Info,
                    "SSHFS connected. Hot exit disabled until disconnect.",
                );
            }
        }
        Ok(_) => state.toast(
            NotificationLevel::Error,
            "Workspace changed while connecting. Retry after saving edits.",
        ),
        Err(err) => state.toast(NotificationLevel::Error, err),
    }
}
fn disconnect(state: &mut VsrAppState) -> Result<(), String> {
    let Some(mount) = &state.remote.mounted else { return Ok(()) };
    let local = mount.local.clone();
    if state.has_dirty_tabs() {
        return Err("Save your edits before disconnecting.".into());
    }
    if state.workspace_root.as_ref().is_some_and(|p| p.starts_with(&local)) {
        let Some(previous) = mount.previous.clone().filter(|p| p.is_dir()) else {
            return Err("Open a local folder before disconnecting.".into());
        };
        state.open_folder(&previous);
        if state.workspace_root.as_ref() != Some(&previous) {
            return Err("Could not reopen the local folder.".into());
        }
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
        state.hot_exit_enabled = mount.hot_exit;
    }
    state.remote.mounted = None;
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
        drop(Mount { local: local.clone(), hot_exit: true, previous: None, attached: false });
        assert!(local.join("keep").is_file());
    }

    #[test]
    fn ssh_uses_one_literal_destination_argument() {
        for target in ["alice@dev-box", "john.doe@host.example", "a@127.0.0.1", "u@::1"] {
            let options = ssh_options(target).unwrap();
            assert_eq!(options.shell.as_deref(), Some("ssh"));
            assert_eq!(options.args, ["--", target]);
        }
    }

    #[test]
    fn ssh_rejects_options_commands_and_missing_fields() {
        for target in [
            "", "host", "@host", "a@", "a@b@c", "-o@host", "a@-v", "a@b:22", "a@b ls", "a@b\n",
            "a@b;echo", "a@$(cmd)", "a@b\0",
        ] {
            assert!(ssh_options(target).is_none(), "{target:?}");
        }
    }
}
