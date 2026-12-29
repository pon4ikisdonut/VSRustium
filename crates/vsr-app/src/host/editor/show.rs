//! Acknowledge navigation in the editor already shared with a running command.
//! Never resolve a path supplied by the extension or load another document.
use super::scalar;
use crate::{
    host::{configuration, process::Answer, EditTarget},
    state::Overlay,
    VsrAppState,
};
use anyhow::{anyhow, ensure, Result};
use serde::Deserialize;
use vsr_editor::Cursor;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(in crate::host) struct Show {
    id: u8,
    version: u64,
    dirty: bool,
    selection: Option<(usize, usize)>,
    preserve_focus: bool,
}

impl Show {
    pub(in crate::host) fn respond(
        self,
        state: &mut VsrAppState,
        ctx: &egui::Context,
        seq: u64,
    ) -> Result<()> {
        let command =
            state.host.picker.as_mut().ok_or_else(|| anyhow!("Unexpected editor request"))?;
        ensure!(
            !command.cancelled && command.count < 4 && self.id == command.count + 1,
            "Stale editor request"
        );
        command.count = self.id;
        let shown = self.apply(state, ctx).is_ok();
        if !shown {
            // A caught rejection must not authorize later edits against this snapshot.
            state.host.picker.as_mut().unwrap().cancelled = true;
        }
        state.host.process.as_ref().ok_or_else(|| anyhow!("Extension stopped"))?.choose(
            seq,
            self.id,
            Answer::Shown(shown),
        )?;
        ctx.request_repaint();
        Ok(())
    }

    fn apply(&self, state: &mut VsrAppState, ctx: &egui::Context) -> Result<()> {
        ensure!(
            state.host.workspace.as_ref().is_some_and(|scope| scope.matches(state))
                && state.host.source.is_some()
                && state.host.command_settings.is_some()
                && state.host.command_settings == configuration::snapshot(state)
                && state.host.pending.as_ref().is_some_and(|p| {
                    !p.activation
                        && p.test.is_none()
                        && p.tree.is_none()
                        && p.started.elapsed().as_secs() < 20
                        && p.target.as_ref().is_some_and(|target| target.matches(state))
                })
                && state.overlay == Overlay::None
                && !state.find_bar.open
                && !state.lsp_picker_open()
                && !ctx.memory(|m| m.any_popup_open()),
            "Extension editor context changed"
        );
        let doc = state.active_doc_mut().ok_or_else(|| anyhow!("No active editor"))?;
        ensure!(
            doc.path.as_ref().is_some_and(|path| path.is_absolute())
                && doc.version == self.version
                && doc.is_dirty() == self.dirty,
            "Stale or non-file editor"
        );
        if let Some((a, b)) = self.selection {
            ensure!(a <= b, "Reversed extension range");
            let start = scalar(&doc.buffer, a)?;
            let end = scalar(&doc.buffer, b)?;
            doc.cursors = vec![Cursor::selection(start, end)];
            doc.history.break_coalesce();
        }
        state.reveal_target = Some((doc.id, doc.version, doc.cursor_position()));
        if self.selection.is_some() {
            state.invalidate_snippet_session();
            // Further dialogs and the final edit now belong to this selection.
            let target = EditTarget::capture(state);
            state.host.pending.as_mut().unwrap().target = target;
        }
        if !self.preserve_focus {
            ctx.memory_mut(|m| m.stop_text_input());
            state.editor_focused = true;
            state.terminal_focused = false;
            state.debug_console_focused = false;
        }
        state.cursor_blink_epoch = std::time::Instant::now();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{payload, snapshot_tests::isolated, Workspace};
    use serde_json::json;
    use std::fs;

    #[test]
    fn show_text_document_validates_original_snapshot_without_opening_a_path() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut state = isolated(tmp.path())?;
        let path = tmp.path().join("input.txt");
        fs::write(&path, "a🚀\r\nβ\n終")?;
        state.open_file(&path).unwrap();
        let doc = state.active_doc().unwrap();
        let version = doc.version;
        let cursors = doc.cursors.clone();
        let reveal = state.reveal_target;
        let (_, pending) = payload(&state, json!({"command":"show"}), None)?;
        state.host.workspace = Some(Workspace::capture(&state));
        state.host.source = Some(tmp.path().to_owned());
        state.host.command_settings = configuration::snapshot(&state);
        state.host.pending = Some(pending);
        let mut request =
            Show { id: 1, version, dirty: false, selection: None, preserve_focus: true };
        for invalid in [(0, 2), (0, 4), (0, 9), (3, 1)] {
            request.selection = Some(invalid);
            assert!(request.apply(&mut state, &ctx).is_err());
        }
        request.selection = Some((1, 6));
        request.version += 1;
        assert!(request.apply(&mut state, &ctx).is_err());
        request.version = version;
        request.dirty = true;
        assert!(request.apply(&mut state, &ctx).is_err());
        request.dirty = false;
        state.workspace_root = Some(tmp.path().to_owned());
        assert!(request.apply(&mut state, &ctx).is_err());
        state.workspace_root = None;
        assert_eq!(state.reveal_target, reveal);
        assert_eq!(state.active_doc().unwrap().cursors, cursors);
        assert!(serde_json::from_value::<Show>(json!({
            "id":1,"version":version,"dirty":false,"preserveFocus":false,"path":"other"
        }))
        .is_err());
        // The open buffer is authoritative even when disk contents have changed.
        fs::write(&path, "replacement")?;
        request.apply(&mut state, &ctx)?;
        let doc = state.active_doc().unwrap();
        assert_eq!(doc.cursors, [Cursor::selection(1, 5)]);
        assert_eq!(doc.buffer.text(), "a🚀\r\nβ\n終");
        assert!(!doc.is_dirty());
        Ok(())
    }
}
