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
    let modal = egui::Modal::new("remote_ssh_terminal".into()).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 70.).clamp(170., 420.));
        ui.heading("Open SSH Terminal");
        ui.label("The terminal runs on the remote host. Workspace files stay local.");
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
        ui.horizontal(|ui| {
            let connect = ui.add_enabled(options.is_some(), egui::Button::new("Connect")).clicked()
                || (input.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)));
            (options.filter(|_| connect), ui.button("Cancel").clicked())
        })
        .inner
    });
    let close = modal.should_close();
    let (options, cancel) = modal.inner;
    if close || cancel || options.is_some() {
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

#[cfg(test)]
mod tests {
    use super::*;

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
