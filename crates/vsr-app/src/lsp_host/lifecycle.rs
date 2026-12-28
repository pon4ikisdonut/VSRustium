//! On-demand cleanup of local processes. Idle refers to the editor's open
//! documents, not CPU use or a server's internal background indexing.

use super::{
    default_server_for_language, trust, LspServerState, LspSession, TabContent, VsrAppState,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use vsr_lsp::LspStatus;

struct Process {
    session: LspSession,
    documents: usize,
    status: LspStatus,
}

impl Process {
    fn idle(&self) -> bool {
        self.status == LspStatus::Ready && self.documents == 0
    }

    fn label(&self) -> &'static str {
        match self.status {
            LspStatus::Ready if self.idle() => "Idle",
            LspStatus::Ready => "Active",
            LspStatus::Starting => "Starting",
            LspStatus::ShuttingDown => "Stopping",
            LspStatus::Stopped => "Stopped",
            LspStatus::Failed => "Failed",
        }
    }
}

fn processes(state: &VsrAppState) -> Vec<Process> {
    let host = &state.lsp_host;
    if !host.local_trusted || host.sessions.is_empty() {
        return Vec::new();
    }
    // Include background tabs and dirty buffers even if document sync is
    // between close and open. Count a mirrored editor or tracked path once.
    let tracked = host.documents.iter().map(|(path, lang)| (path.as_path(), *lang));
    let tabs = state.tabs.iter().filter_map(|tab| {
        let TabContent::Editor(doc) = &tab.content else { return None };
        Some((doc.path.as_deref()?, doc.language))
    });
    let mut counts = HashMap::new();
    for (path, lang) in tracked.chain(tabs).collect::<HashSet<_>>() {
        if !host.in_workspace(path) {
            continue;
        }
        let Some(key) = host.routes.key(path, lang) else { continue };
        *counts.entry(key).or_insert(0) += 1;
    }
    let container = host.active_container_language();
    let mut rows: Vec<_> = host
        .sessions
        .keys()
        .filter(|key| Some(key.0) != container)
        .filter_map(|&key| {
            Some(Process {
                session: host.session_at(key)?,
                documents: counts.get(&key).copied().unwrap_or_default(),
                status: host
                    .clients
                    .get(&key)
                    .map_or(LspStatus::Starting, |client| client.status()),
            })
        })
        .collect();
    rows.sort_unstable_by_key(|row| (row.session.language.as_str(), row.session.slot));
    rows
}

/// Recheck both the review and the specific launch. A newly started process
/// can reuse a folder slot while the dialog is still open.
pub(super) fn stop_idle(state: &mut VsrAppState, generation: u64, session: &LspSession) -> bool {
    if !trust::current(state, generation)
        || !processes(state).iter().any(|row| {
            row.idle()
                && row.session.key() == session.key()
                && row.session.token.ptr_eq(&session.token)
        })
    {
        return false;
    }
    // Closing a tab normally drops pending request IDs. Also clear any
    // remaining UI for closed paths, never a live sibling's picker or popup.
    let host = &state.lsp_host;
    let closed = |path: &Path| {
        !host.documents.contains_key(path) && host.in_workspace(path) && host.owns(session, path)
    };
    state.pending_lsp_requests.retain(|_, request| !closed(&request.path));
    state.signature_help.take_if(|popup| closed(&popup.path));
    state.hover_popup.take_if(|popup| closed(&popup.path));
    if state.completion_popup.path.as_deref().is_some_and(closed) {
        state.completion_popup = Default::default();
    }
    state.references_picker.take_if(|picker| closed(&picker.path));
    state.rename_picker.take_if(|picker| closed(&picker.path));
    state.code_action_picker.take_if(|picker| closed(&picker.path));
    state.document_symbol_picker.take_if(|picker| closed(&picker.path));
    state.detach_lsp_session(session);
    state.set_lsp_state(session, LspServerState::Stopped);
    true
}

pub(super) fn show(state: &VsrAppState, ui: &mut egui::Ui) -> Option<LspSession> {
    let rows = processes(state);
    if rows.is_empty() {
        ui.label("No local servers running.");
        return None;
    }
    let mut stop = None;
    for row in rows {
        let key = row.session.key();
        let name = match state.server_state(key) {
            Some(LspServerState::Running { server_name }) => server_name.as_str(),
            _ => default_server_for_language(key.0).map_or("Server", |spec| spec.display_name),
        };
        let server = format!("{name} ({})", key.0.display_name());
        let title = if state.folders.len() == 1 {
            format!("#1 · {server}")
        } else if state.lsp_host.routes.shared(key.0) {
            format!("All {} folders · {server}", state.folders.len())
        } else {
            let Some((_, label)) = state.folders.get(key.1) else { continue };
            // Workspace JSON can contain very long or duplicate display names.
            // Keep the unique folder number visible even in narrow windows.
            let short: String = label.chars().take(128).collect();
            let suffix = if short.len() < label.len() { "…" } else { "" };
            format!("#{} · {server} · {short:?}{suffix}", key.1 + 1)
        };
        ui.push_id((key, row.session.token.as_ptr()), |ui| {
            ui.add(egui::Label::new(egui::RichText::new(&title).strong()).truncate())
                .on_hover_text(title);
            ui.horizontal_wrapped(|ui| {
                let noun = if row.documents == 1 { "file" } else { "files" };
                ui.label(format!("{} · {} open {noun}", row.label(), row.documents));
                if row.idle() && ui.small_button("Stop Idle").clicked() {
                    stop = Some(row.session.clone());
                }
            });
        });
    }
    ui.weak("Stopping an idle server keeps trust. Opening a matching file starts it again.");
    stop
}
