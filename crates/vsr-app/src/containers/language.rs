//! Separate, one-shot approval for a language server in an already pinned container.
//! Opening the dialog, trusting a folder or selecting a terminal never starts one.

#[cfg(all(test, target_os = "linux"))]
pub(super) mod live;
#[cfg(test)]
mod tests;
pub(super) mod transport;

use super::{Action, Config, Dialog, Intent, Route, Ui, VsrAppState};
use serde_json::Value;
use std::path::{Path, PathBuf};
use vsr_core::{DocumentId, LanguageId, LspServerState};
use vsr_lsp::default_server_for_language;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mount {
    pub(super) folder: String,
    pub(super) user: String,
}

impl Mount {
    // Expand only complete path segments, once. Never interpret a folder name
    // as a variable or let it add fields to Docker's comma-separated --mount.
    fn resolve_folder(root: &Path, path: &str) -> Option<String> {
        let mut folder = String::new();
        for segment in path.strip_prefix('/')?.split('/') {
            let part = if segment == "${localWorkspaceFolderBasename}" {
                root.file_name()?.to_str()?
            } else {
                segment
            };
            if matches!(part, "" | "." | "..")
                || folder.len() + 1 + part.len() >= 4096
                || part.contains(['\\', '$', ':', ',', '"'])
                || crate::ui::review::text(part) != part
            {
                return None;
            }
            folder.push('/');
            folder.push_str(part);
        }
        Some(folder)
    }

    fn workspace_folder(root: &Path, config: &Value) -> Result<String, String> {
        let (folder, mount) = match (config.get("workspaceFolder"), config.get("workspaceMount")) {
            // The CLI may mount a parent Git repository instead. This is only
            // a candidate for review: inspect_mount must find the exact bind.
            (None, None) => {
                return Self::resolve_folder(root, "/workspaces/${localWorkspaceFolderBasename}")
                    .ok_or_else(|| "Cannot derive a safe default container path. Set workspaceFolder and workspaceMount explicitly.".into());
            }
            (Some(Value::String(folder)), Some(Value::String(mount))) => (folder, mount),
            _ => {
                return Err("Set workspaceFolder and workspaceMount together as strings, or omit both for the default project mount.".into());
            }
        };
        let folder = Self::resolve_folder(root, folder).ok_or(
            "Set workspaceFolder to an absolute Linux directory such as /workspace or /workspaces/${localWorkspaceFolderBasename}. Use the variable only as a whole path segment.",
        )?;
        // The CLI expands the source before Docker parses its CSV fields.
        // Keep this subset unquoted and reject multiple spellings of a key.
        if root.to_str().is_none_or(|s| s.contains([',', '"', '\r', '\n'])) {
            return Err(
                "Use a UTF-8 project path without commas, quotes or line breaks in workspaceMount."
                    .into(),
            );
        }
        let (mut kind, mut source, mut target, mut consistency) = (None, None, None, None);
        for field in mount.split(',') {
            let (key, value) =
                field.split_once('=').ok_or("Expected key=value fields in workspaceMount.")?;
            let slot = match key {
                "type" => &mut kind,
                "source" | "src" => &mut source,
                "target" | "dst" | "destination" => &mut target,
                "consistency" => &mut consistency,
                _ => {
                    return Err("Only type, source, target and optional consistency are supported in workspaceMount.".into());
                }
            };
            if slot.replace(value).is_some() {
                return Err(
                    "Specify each workspaceMount field only once, including aliases.".into()
                );
            }
        }
        if kind != Some("bind") || source != Some("${localWorkspaceFolder}") {
            return Err(
                "Set type=bind and source=${localWorkspaceFolder} in workspaceMount.".into()
            );
        }
        if !matches!(consistency, None | Some("default" | "consistent" | "cached" | "delegated")) {
            return Err(
                "Use default, consistent, cached or delegated for workspaceMount consistency."
                    .into(),
            );
        }
        if target.and_then(|path| Self::resolve_folder(root, path)).as_ref() != Some(&folder) {
            return Err(format!(
                "Set the workspaceMount target to match workspaceFolder ({folder})."
            ));
        }
        Ok(folder)
    }

    pub(super) fn parse(root: &Path, bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "Expected UTF-8 devcontainer.json")?;
        let config = vsr_config::parse_jsonc_value(text)
            .map_err(|_| "Review the JSON in devcontainer.json before starting a container tool")?;
        if ["dockerComposeFile", "service", "remoteEnv"].iter().any(|key| config.get(key).is_some())
        {
            return Err(
                "Container tools require a single container without Compose or remoteEnv.".into()
            );
        }
        let folder = Self::workspace_folder(root, &config)?;
        let user = config
            .get("remoteUser")
            .and_then(Value::as_str)
            .filter(|user| {
                !user.is_empty()
                    && !user.starts_with('-')
                    && user.len() <= 128
                    && user.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })
            .ok_or("Set remoteUser to an explicit Linux user name or numeric UID.")?;
        Ok(Self { folder, user: user.to_owned() })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Launch {
    route: Route,
    mount: Mount,
    language: LanguageId,
    document: DocumentId,
    file: PathBuf,
}

impl Launch {
    pub(crate) fn language(&self) -> LanguageId {
        self.language
    }

    pub(crate) fn label(&self) -> String {
        let name = default_server_for_language(self.language).map_or("LSP", |s| s.display_name);
        format!("{name} · Dev Container {}", &self.route.id[..12])
    }

    fn project(state: &VsrAppState, root: &Path) -> Result<(), String> {
        if !cfg!(target_os = "linux")
            || state.remote.is_mounted()
            || state.workspace_file.is_some()
            || state.folders.len() != 1
            || state.folders[0].0 != root
            || state.workspace_root.as_deref() != Some(root)
        {
            return Err(
                "Open a single local project folder on Linux to use a container language server."
                    .into(),
            );
        }
        Ok(())
    }

    fn review(
        state: &VsrAppState,
        root: &Path,
        config: &Config,
        selected: Option<&str>,
    ) -> Result<Self, String> {
        Self::project(state, root)?;
        let route = state
            .container_shell
            .as_ref()
            .filter(|r| r.root == root && Some(r.id.as_str()) == selected)
            .ok_or("First choose Use for New Terminals for this running container.")?;
        if Route::connect(root, &route.id, config)? != *route {
            return Err("Container configuration changed. Reconnect the terminal route and review it again.".into());
        }
        let mount = config.language.clone()?;
        let doc = state.active_doc().ok_or("Select a source file in this project.")?;
        let file = doc
            .path
            .as_ref()
            .filter(|path| path.starts_with(root) && path.to_str().is_some())
            .ok_or("Select a saved source file inside the mounted project folder.")?;
        if default_server_for_language(doc.language).is_none() {
            return Err("Select a source file with a built-in language server command.".into());
        }
        if state.lsp_host.container_language(root).is_some_and(|lang| lang != doc.language) {
            return Err("Only one language can use this route. Choose Use Host Language Server for the previous language first.".into());
        }
        Ok(Self {
            route: route.clone(),
            mount,
            language: doc.language,
            document: doc.id,
            file: file.clone(),
        })
    }

    pub(crate) fn verify_current(&self, state: &VsrAppState) -> Result<(), String> {
        Self::project(state, &self.route.root)?;
        if state.container_shell.as_ref() != Some(&self.route)
            || !state.active_doc().is_some_and(|doc| {
                doc.id == self.document
                    && doc.path.as_ref() == Some(&self.file)
                    && doc.language == self.language
            })
        {
            return Err(
                "The active document or container changed. Review the language server again."
                    .into(),
            );
        }
        Ok(())
    }
}

impl Dialog {
    pub(super) fn language_status(&self, ui: &mut Ui, state: &VsrAppState, root: &Path) -> bool {
        let Some(lang) = state.lsp_host.container_language(root) else { return false };
        ui.separator();
        ui.strong(format!("{} language server", lang.display_name()));
        match state.lsp_states.get(&lang) {
            Some(LspServerState::Running { server_name }) => {
                ui.label(server_name);
            }
            Some(LspServerState::Starting) => {
                ui.label("Checking the mount and starting the server…");
            }
            Some(LspServerState::Failed { error }) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            _ => {
                ui.label("Container server stopped. Review and confirm to start again.");
            }
        }
        ui.weak("Local fallback is off for this folder in this window.");
        ui.button("Use Host Language Server").clicked()
    }

    pub(super) fn language_controls(
        &mut self,
        ui: &mut Ui,
        state: &VsrAppState,
        root: &Path,
    ) -> Intent {
        let Some(config) = &self.config else { return Intent::None };
        if !self.trust
            || self.confirm.is_some()
            || self.job.is_some()
            || !self
                .list
                .as_ref()
                .is_some_and(|list| Action::Route.allowed(list, self.selected.as_deref()))
        {
            self.language_review = None;
            return Intent::None;
        }
        ui.separator();
        ui.strong("Language server for the active file");
        let plan = match Launch::review(state, root, config, self.selected.as_deref()) {
            Ok(plan) => plan,
            Err(reason) => {
                self.language_review = None;
                ui.weak(reason);
                return Intent::None;
            }
        };
        let Some(spec) = default_server_for_language(plan.language) else { return Intent::None };
        if self.language_review.as_ref() != Some(&plan) {
            self.language_review = None;
            if ui.button(format!("Run {} in Container…", spec.command)).clicked() {
                self.language_review = Some(plan);
            }
            return Intent::None;
        }
        ui.label(format!("Container {}", plan.route.id));
        ui.label(format!("{} → {}", root.display(), plan.mount.folder));
        ui.monospace(format!(
            "{} {}  (user {})",
            spec.command,
            spec.args.join(" "),
            plan.mount.user
        ));
        ui.label(format!(
            "This starts a program installed in the container. It can run project code and change mounted files. It receives all open {} files in this folder, including unsaved edits. This replaces any local server for this language.", plan.language.display_name()
        ));
        let mut intent = Intent::None;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Confirm Language Server").clicked() {
                self.language_review = None;
                intent = Intent::Language(Box::new(plan));
            } else if ui.button("Cancel").clicked() {
                self.language_review = None;
            }
        });
        intent
    }
}
