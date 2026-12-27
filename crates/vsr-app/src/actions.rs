//! Command execution dispatcher wiring menus, Command Palette, keybindings, and buttons.

use std::path::PathBuf;

use egui::Context;
use vsr_core::NotificationLevel;

use crate::state::{ActivityView, AsyncMessage, Overlay, PanelTab, VsrAppState};

/// Executes a VS Code-style command ID against [`VsrAppState`].
pub fn execute_command(state: &mut VsrAppState, ctx: &Context, command_id: &str) {
    match command_id {
        "workbench.action.files.newUntitledFile" => {
            state.new_untitled_tab();
        }
        "workbench.action.files.openFile" => {
            if let Some(path) = rfd::FileDialog::new().pick_file() {
                state.open_file(&path);
            }
        }
        "workbench.action.files.openFolder" => {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                state.open_folder(&dir);
            }
        }
        "workbench.action.files.save" => {
            if let Some(id) = state.active_tab {
                let has_path = state.active_tab_ref().and_then(|t| t.file_path()).is_some();
                if has_path {
                    state.save_tab(id);
                } else if let Some(dest) = rfd::FileDialog::new().save_file() {
                    state.save_tab_as(id, dest);
                }
            }
        }
        "workbench.action.files.saveAs" => {
            if let Some(id) = state.active_tab {
                if let Some(dest) = rfd::FileDialog::new().save_file() {
                    state.save_tab_as(id, dest);
                }
            }
        }
        "workbench.action.files.saveAll" => {
            let ids: Vec<u64> = state
                .tabs
                .iter()
                .filter(|t| t.is_dirty() && t.file_path().is_some())
                .map(|t| t.id)
                .collect();
            for id in ids {
                state.save_tab(id);
            }
        }
        "workbench.action.closeActiveEditor" => {
            if let Some(id) = state.active_tab {
                state.close_tab(id);
            }
        }
        "workbench.action.closeAllEditors" => {
            let ids: Vec<u64> = state.tabs.iter().map(|t| t.id).collect();
            for id in ids {
                state.close_tab(id);
            }
        }
        "workbench.action.showCommands" => {
            open_overlay(state, Overlay::CommandPalette);
        }
        "workbench.action.quickOpen" => {
            open_overlay(state, Overlay::QuickOpen);
        }
        "workbench.action.gotoLine" => {
            open_overlay(state, Overlay::GoToLine);
        }
        "workbench.action.toggleSidebarVisibility" => {
            state.sidebar_visible = !state.sidebar_visible;
        }
        "workbench.action.togglePanel" => {
            state.panel_visible = !state.panel_visible;
        }
        "workbench.action.terminal.toggleTerminal" => {
            if state.panel_visible && state.active_panel_tab == PanelTab::Terminal {
                state.panel_visible = false;
            } else {
                state.panel_visible = true;
                state.active_panel_tab = PanelTab::Terminal;
                if state.terminal_manager.is_empty() {
                    state.spawn_terminal_tab();
                } else {
                    state.terminal_focused = true;
                }
            }
        }
        "workbench.action.terminal.new" => {
            state.spawn_terminal_tab();
        }
        "workbench.action.toggleFullScreen" => {
            state.full_screen = !state.full_screen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(state.full_screen));
        }
        "workbench.action.splitEditor" => {
            state.split_editor = !state.split_editor;
            if state.split_editor && state.secondary_tab.is_none() {
                state.secondary_tab = state.active_tab;
            }
        }
        "workbench.action.zoomIn" => {
            state.settings.editor_font_size = (state.settings.editor_font_size + 1.0).min(36.0);
        }
        "workbench.action.zoomOut" => {
            state.settings.editor_font_size = (state.settings.editor_font_size - 1.0).max(8.0);
        }
        "workbench.action.zoomReset" => {
            state.settings.editor_font_size = 14.0;
        }
        "workbench.view.explorer" => {
            toggle_activity_view(state, ActivityView::Explorer);
        }
        "workbench.view.search" => {
            toggle_activity_view(state, ActivityView::Search);
        }
        "workbench.view.scm" => {
            toggle_activity_view(state, ActivityView::SourceControl);
            state.spawn_git_status();
        }
        "workbench.view.debug" => {
            toggle_activity_view(state, ActivityView::Debug);
        }
        "workbench.view.extensions" => {
            toggle_activity_view(state, ActivityView::Extensions);
        }
        "workbench.actions.view.problems" => {
            state.panel_visible = true;
            state.active_panel_tab = PanelTab::Problems;
        }
        "workbench.action.openSettings" | "workbench.action.openSettingsJson" => {
            state.open_settings_tab();
        }
        "workbench.action.openGlobalKeybindings" => {
            let kb = state.paths.keybindings_path();
            if kb.is_file() {
                state.open_file(&kb);
            } else {
                state.toast(
                    NotificationLevel::Info,
                    format!("No custom keybindings yet at {}", kb.display()),
                );
            }
        }
        "workbench.action.selectTheme" => {
            open_overlay(state, Overlay::ThemePicker);
        }
        "workbench.action.showAboutDialog" => {
            open_overlay(state, Overlay::About);
        }
        "editor.action.commentLine" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.toggle_line_comment();
            }
        }
        "editor.action.formatDocument" => {
            if let Some(doc) = state.active_doc_mut() {
                let text = doc.buffer.text();
                let formatted = text.lines().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n");
                let with_nl = if text.ends_with('\n') || formatted.is_empty() {
                    format!("{formatted}\n")
                } else {
                    formatted
                };
                if with_nl != text {
                    doc.replace_all_text(&with_nl);
                    state.toast(NotificationLevel::Info, "Formatted whitespace");
                }
            }
        }
        "actions.find" => {
            state.find_bar.open = true;
            state.find_bar.show_replace = false;
            state.find_bar.request_focus = true;
        }
        "editor.action.startFindReplaceAction" => {
            state.find_bar.open = true;
            state.find_bar.show_replace = true;
            state.find_bar.request_focus = true;
        }
        "undo" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.undo();
            }
        }
        "redo" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.redo();
            }
        }
        "editor.action.selectAll" => {
            if let Some(doc) = state.active_doc_mut() {
                let end = doc.buffer.len_chars();
                doc.cursors =
                    vec![vsr_editor::Cursor { anchor: 0, head: end, preferred_col: None }];
            }
        }
        "editor.action.toggleWordWrap" => {
            state.settings.editor_word_wrap = match state.settings.editor_word_wrap {
                vsr_config::WordWrap::Off => vsr_config::WordWrap::On,
                _ => vsr_config::WordWrap::Off,
            };
        }
        "editor.action.toggleMinimap" => {
            state.settings.editor_minimap_enabled = !state.settings.editor_minimap_enabled;
        }
        "editor.action.moveLinesUpAction" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.move_lines_up();
            }
        }
        "editor.action.moveLinesDownAction" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.move_lines_down();
            }
        }
        "editor.action.copyLinesDownAction" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.duplicate_lines_down();
            }
        }
        "editor.action.revealDefinition" => {
            state.toast(
                NotificationLevel::Info,
                "Go to Definition requires an active LSP session (Phase 2 wiring)",
            );
        }
        "git.refresh" => {
            state.spawn_git_status();
        }
        "git.stageAll" => {
            spawn_git_op(state, GitOp::StageAll);
        }
        "git.unstageAll" => {
            spawn_git_op(state, GitOp::UnstageAll);
        }
        "git.commit" => {
            let msg = state.git_commit_message.trim().to_owned();
            if msg.is_empty() {
                state.toast(NotificationLevel::Warning, "Enter a commit message first");
            } else {
                state.git_commit_message.clear();
                spawn_git_op(state, GitOp::Commit(msg));
            }
        }
        "workbench.action.quit" => {
            state.should_quit = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        other => {
            state.toast(NotificationLevel::Info, format!("Command not implemented yet: {other}"));
        }
    }
}

/// Switches sidebar view, or collapses sidebar if clicking the already-active icon.
pub fn toggle_activity_view(state: &mut VsrAppState, view: ActivityView) {
    if state.sidebar_visible && state.active_view == view {
        state.sidebar_visible = false;
    } else {
        state.sidebar_visible = true;
        state.active_view = view;
    }
}

/// Opens an overlay and resets its filter query and selection cursor.
pub fn open_overlay(state: &mut VsrAppState, overlay: Overlay) {
    state.overlay = overlay;
    state.overlay_query.clear();
    state.overlay_selected_idx = 0;
    state.overlay_focus_requested = true;
}

/// Async Git operations invoked from Source Control UI.
#[derive(Debug, Clone)]
pub enum GitOp {
    Stage(String),
    Unstage(String),
    Discard(String),
    StageAll,
    UnstageAll,
    Commit(String),
}

/// Executes a Git mutation on the Tokio runtime and notifies the UI thread on completion.
pub fn spawn_git_op(state: &VsrAppState, op: GitOp) {
    let Some(repo) = state.git_repo_root.clone() else {
        return;
    };
    let tx = state.async_tx.clone();
    let repaint = state.repaint_cb.clone();
    state.runtime.spawn(async move {
        let (ok, message) = match op {
            GitOp::Stage(rel) => match vsr_git::stage(&repo, &rel).await {
                Ok(()) => (true, format!("Staged {rel}")),
                Err(e) => (false, format!("Stage failed: {e}")),
            },
            GitOp::Unstage(rel) => match vsr_git::unstage(&repo, &rel).await {
                Ok(()) => (true, format!("Unstaged {rel}")),
                Err(e) => (false, format!("Unstage failed: {e}")),
            },
            GitOp::Discard(rel) => match vsr_git::discard_changes(&repo, &rel).await {
                Ok(()) => (true, format!("Discarded {rel}")),
                Err(e) => (false, format!("Discard failed: {e}")),
            },
            GitOp::StageAll => match vsr_git::stage_all(&repo).await {
                Ok(()) => (true, "Staged all changes".to_owned()),
                Err(e) => (false, format!("Stage all failed: {e}")),
            },
            GitOp::UnstageAll => match vsr_git::unstage_all(&repo).await {
                Ok(()) => (true, "Unstaged all changes".to_owned()),
                Err(e) => (false, format!("Unstage all failed: {e}")),
            },
            GitOp::Commit(msg) => match vsr_git::commit(&repo, &msg).await {
                Ok(oid) => {
                    let short: String = oid.chars().take(7).collect();
                    (true, format!("Committed {short}"))
                }
                Err(e) => (false, format!("Commit failed: {e}")),
            },
        };
        let _ = tx.send(AsyncMessage::GitActionDone { ok, message });
        if let Some(cb) = &repaint {
            cb();
        }
    });
}

/// Fetches a file diff asynchronously and opens it in a Diff preview tab.
pub fn spawn_git_diff(state: &VsrAppState, rel_path: String, staged: bool) {
    let Some(repo) = state.git_repo_root.clone() else {
        return;
    };
    let path: PathBuf = repo.join(&rel_path);
    let tx = state.async_tx.clone();
    let repaint = state.repaint_cb.clone();
    state.runtime.spawn(async move {
        let result = vsr_git::file_diff(&repo, &rel_path, staged).await.map_err(|e| e.to_string());
        let _ = tx.send(AsyncMessage::GitDiffReady { path, rel_path, staged, result });
        if let Some(cb) = &repaint {
            cb();
        }
    });
}

/// Copies text to the OS clipboard using `arboard`, falling back to `egui::Context::copy_text`.
pub fn copy_to_clipboard(ctx: &Context, text: &str) {
    if let Ok(mut cb) = arboard::Clipboard::new() {
        if cb.set_text(text.to_owned()).is_ok() {
            return;
        }
    }
    ctx.copy_text(text.to_owned());
}

/// Reads text from the OS clipboard via `arboard`.
pub fn read_from_clipboard() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}
