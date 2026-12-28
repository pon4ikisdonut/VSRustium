//! Session-only permission for local language servers. Never read this decision
//! from workspace settings or recovery data. Docker has its own confirmation.
use super::{default_server_for_language, LspHost, LspServerState, VsrAppState};
use crate::state::Overlay;
use vsr_core::NotificationLevel;

impl LspHost {
    pub(crate) fn invalidate_workspace(&mut self) {
        // Force reset_lsp_folders to stop clients even when a different
        // .code-workspace file names the same directories.
        self.local_trusted = false;
        self.root_path = None;
    }
}

pub(crate) fn needs_review(state: &VsrAppState) -> bool {
    let host = &state.lsp_host;
    if host.local_trusted {
        return false;
    }
    let Some(doc) = state.active_doc() else { return false };
    doc.path.as_deref().is_some_and(|path| host.in_workspace(path))
        && default_server_for_language(doc.language).is_some()
        && host.root_path.as_deref().and_then(|root| host.container_language(root))
            != Some(doc.language)
}

pub(crate) fn review(state: &mut VsrAppState) {
    if state.folders.is_empty() {
        state.toast(NotificationLevel::Info, "Open a folder to manage local language servers.");
        return;
    }
    let generation = state.lsp_host.review_generation;
    crate::actions::open_overlay(state, Overlay::LanguageTrust { generation });
}

fn current(state: &VsrAppState, generation: u64) -> bool {
    let host = &state.lsp_host;
    !state.folders.is_empty()
        && host.review_generation == generation
        && host.root_path.as_ref() == state.folders.first().map(|(root, _)| root)
        && host.routes.same_roots(&state.folders)
}

fn decide(state: &mut VsrAppState, generation: u64, enable: bool) -> Result<(), String> {
    if !current(state, generation) {
        return Err("Workspace changed. Review language server trust again.".into());
    }
    if enable == state.lsp_host.local_trusted {
        return Ok(());
    }
    if enable {
        // Do not approve a directory which was redirected during review.
        for (root, _) in &state.folders {
            if !root.is_dir() || root.canonicalize().as_ref().ok() != Some(root) {
                return Err("A folder changed or is unavailable. Reopen the workspace before enabling local servers.".into());
            }
        }
        state.lsp_host.local_trusted = true;
        let documents = state.lsp_host.documents.clone();
        for (path, lang) in documents {
            state.lsp_host.ensure_for(&path, lang);
        }
    } else {
        state.lsp_host.local_trusted = false;
        let container = state
            .lsp_host
            .root_path
            .as_deref()
            .and_then(|root| state.lsp_host.container_language(root));
        let languages: std::collections::HashSet<_> = state
            .lsp_host
            .sessions
            .keys()
            .chain(state.lsp_host.clients.keys())
            .map(|key| key.0)
            .collect();
        state.clear_lsp_interactions();
        for lang in languages {
            if Some(lang) != container {
                state.lsp_server_failed(lang);
                state.lsp_states.insert(lang, LspServerState::Stopped);
            }
        }
    }
    state.lsp_host.review_generation = generation.wrapping_add(1);
    Ok(())
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &egui::Context, generation: u64) {
    let enabled = state.lsp_host.local_trusted;
    let valid = current(state, generation);
    let response = egui::Modal::new(egui::Id::new(("local-language-trust", generation))).show(ctx, |ui| {
        ui.set_width((ctx.screen_rect().width() - 64.).clamp(170., 480.));
        ui.heading("Local language servers");
        if !valid {
            ui.label("The workspace changed. Close this review and open it again.");
            return ui.button("Close").clicked().then_some(false);
        }
        ui.label("Language servers may read unsaved text and execute project scripts, build steps or plugins on this computer.");
        ui.add_space(6.);
        ui.strong("This applies to all listed folders in this window.");
        egui::ScrollArea::vertical().max_height((ctx.screen_rect().height() * 0.4).max(64.)).show(ui, |ui| {
            for (root, _) in &state.folders {
                ui.add(egui::Label::new(egui::RichText::new(format!("{root:?}")).monospace()).wrap());
            }
            ui.add_space(6.);
            ui.label("Built-in servers can start automatically when installed on PATH.");
            for spec in vsr_lsp::DEFAULT_SERVERS {
                ui.label(format!("{} — {}",spec.language.display_name(),spec.command));
            }
        });
        ui.separator();
        ui.label("Changing folders or restarting clears this choice. Container servers require separate approval.");
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            if ui.button(if enabled { "Cancel" } else { "Keep Off" }).clicked() {
                action = Some(false);
            }
            if ui.button(if enabled { "Stop Local Servers" } else { "Trust and Enable" }).clicked() {
                action = Some(true);
            }
        });
        action
    });
    if response.should_close() || response.inner == Some(false) {
        state.overlay = Overlay::None;
    } else if response.inner == Some(true) {
        state.overlay = Overlay::None;
        if let Err(message) = decide(state, generation, !enabled) {
            state.toast(NotificationLevel::Warning, message);
        } else {
            let text = if enabled {
                "Local language servers stopped."
            } else {
                "Local language servers enabled for this workspace."
            };
            state.toast(NotificationLevel::Info, text);
        }
    }
}

#[cfg(test)]
pub(super) fn approve(state: &mut VsrAppState) {
    decide(state, state.lsp_host.review_generation, true).unwrap();
}

#[cfg(test)]
mod tests;
