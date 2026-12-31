//! Command execution dispatcher wiring menus, Command Palette, keybindings, and buttons.

use std::path::PathBuf;

use egui::Context;
use vsr_core::command::{editor_groups as group, terminal};
use vsr_core::NotificationLevel;
use vsr_lsp::client::Navigation;

use crate::state::{ActivityView, AsyncMessage, Overlay, PanelTab, VsrAppState};
use crate::testing::RunCommand;

/// Executes a VS Code-style command ID against [`VsrAppState`].
pub fn execute_command(state: &mut VsrAppState, ctx: &Context, command_id: &str) {
    match command_id {
        "update.checkForUpdate" => crate::updates::request(ctx),
        "markdown.showPreview" => open_overlay(state, Overlay::MarkdownPreview),
        "markdown.showPreviewToSide" => crate::preview::side::open(state, ctx),
        "extensions.marketplace" => open_overlay(state, Overlay::Marketplace),
        "workbench.view.testing" => open_overlay(state, Overlay::Testing),
        "remote.containers" => open_overlay(state, Overlay::Containers),
        "workbench.action.languageServerTrust" => crate::lsp_host::trust::review(state),
        "workbench.profiles.actions.manageProfiles" => open_overlay(state, Overlay::Profiles),
        "extensions.runLocal" => crate::host::pick(state),
        "extensions.stopLocal" => {
            state.host = Default::default();
            state.toast(NotificationLevel::Info, "Extension host stopped");
        }
        id if id.starts_with("vsrustium.host:") => {
            crate::host::execute(state, &id["vsrustium.host:".len()..])
        }
        "workbench.extensions.installFromFolder" => crate::install::pick(state, ctx),
        "jupyter.openNotebook" => open_overlay(state, Overlay::Notebook),
        "remote.ssh.terminal" | "remote.ssh.folder" => open_overlay(state, Overlay::RemoteSsh),
        "git.openMergeEditor" => open_overlay(state, Overlay::MergeEditor),
        "workbench.files.action.compareWithSaved" => crate::compare_saved::open(state, ctx),
        "editor.emmet.action.expandAbbreviation" => crate::emmet::expand(state),
        "workbench.action.localHistory.restoreViaPicker" => {
            open_overlay(state, Overlay::LocalHistory)
        }
        "workbench.action.tasks.terminate" => crate::tasks::terminate(state),
        "testing.runCurrentFile" => crate::testing::run_current_file(state, ctx),
        "testing.runAtCursor" => crate::testing::run_at_cursor(state, ctx),
        "testing.debugAtCursor" => crate::testing::debug_at_cursor(state, ctx),
        "testing.runAll" => RunCommand::All.execute(state, ctx),
        "testing.reRunLastRun" => RunCommand::Last.execute(state, ctx),
        "testing.reRunFailTests" => RunCommand::Failed.execute(state, ctx),
        "testing.cancelRun" => RunCommand::Cancel.execute(state, ctx),
        "testing.coverage.goToNextMissedLine" => crate::testing::visit_missed(state, ctx, true),
        "testing.coverage.goToPreviousMissedLine" => {
            crate::testing::visit_missed(state, ctx, false)
        }
        "workbench.action.tasks.runTask"
        | "workbench.action.tasks.build"
        | "workbench.action.tasks.test"
        | "workbench.action.tasks.reRunTask" => {
            use crate::tasks::{open, Group};
            match command_id {
                "workbench.action.tasks.reRunTask" => crate::tasks::rerun(state, ctx),
                "workbench.action.tasks.build" => open(state, ctx, Group::Build),
                "workbench.action.tasks.test" => open(state, ctx, Group::Test),
                _ => open(state, ctx, Group::All),
            }
            if crate::tasks::is_open(ctx) {
                state.overlay = Overlay::Tasks;
            }
        }
        "workbench.action.files.newUntitledFile" => {
            ctx.memory_mut(|m| m.stop_text_input());
            state.new_untitled_tab();
        }
        "workbench.action.files.openFile" => {
            if let Some(path) = rfd::FileDialog::new().pick_file() {
                state.open_file(&path);
            }
        }
        "workbench.action.files.openFolder" => {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                crate::multi::guard::open(state, ctx, dir);
            }
        }
        "workbench.action.files.save" | "workbench.action.files.saveAs"
            if crate::preview::side::focused(state) => {}
        "workbench.action.files.save" => {
            if matches!(
                state.active_tab_ref().map(|t| &t.content),
                Some(crate::state::TabContent::Settings)
            ) {
                crate::ui::settings_view::request_save(ctx);
                return;
            }
            if state.active_doc().is_none() {
                return;
            }
            if let Some(id) = state.active_tab {
                let has_path = state.active_tab_ref().and_then(|t| t.file_path()).is_some();
                if has_path {
                    crate::testing::manual_save(state, ctx, id);
                } else if let Some(dest) = rfd::FileDialog::new().save_file() {
                    state.save_tab_as(id, dest);
                }
            }
        }
        "workbench.action.files.saveAs" => {
            if state.active_doc().is_none() {
                return;
            }
            if let Some(id) = state.active_tab {
                if let Some(dest) = rfd::FileDialog::new().save_file() {
                    state.save_tab_as(id, dest);
                }
            }
        }
        "workbench.action.files.saveAll" => {
            crate::ui::overlays::save_all(state);
        }
        "workbench.action.pinEditor" | "workbench.action.unpinEditor" => {
            if let Some(id) = state.active_tab {
                state.set_tab_pinned(id, command_id == "workbench.action.pinEditor");
            }
        }
        "workbench.action.closeActiveEditor" => {
            if crate::preview::side::focused(state) {
                crate::preview::side::close(state);
            } else if let Some(id) = state.active_tab {
                state.request_close_tab(id);
            }
        }
        "workbench.action.closeOtherEditors" => {
            if let Some(id) = state.active_tab {
                state.close_other_tabs(id);
            }
        }
        "workbench.action.closeSavedEditors" => {
            state.close_saved_tabs();
        }
        "workbench.action.closeAllEditors" => state.close_unpinned_tabs(),
        "workbench.action.showWelcomePage" => state.open_welcome_tab(),
        "workbench.action.showCommands" => {
            open_overlay(state, Overlay::CommandPalette);
        }
        "workbench.action.openWorkspace"
        | "workbench.action.addRootFolder"
        | "workbench.action.saveWorkspace"
        | "workbench.action.saveWorkspaceAs" => crate::multi::command(state, ctx, command_id),
        "workbench.action.openRecent" => open_overlay(state, Overlay::RecentFolders),
        "workbench.action.reopenClosedEditor" => state.reopen_closed_file(),
        crate::state::navigation::BACK | crate::state::navigation::FORWARD => {
            state.navigate_history(command_id, ctx);
        }
        crate::app::mru::PREVIOUS | crate::app::mru::LEAST => {
            crate::app::mru::select(state, ctx, command_id);
        }
        "workbench.action.quickOpen" => {
            open_overlay(state, Overlay::QuickOpen);
        }
        "workbench.action.quickOpenInWorkspaceFolder" => {
            let picker = crate::state::quick_open::RootPicker::new(state);
            open_overlay(state, Overlay::QuickOpenRoots(picker));
        }
        "breadcrumbs.focusAndSelect" => {
            let scope = state.active_tab_ref().and_then(|tab| {
                let path = tab.file_path()?;
                crate::state::quick_open::FolderScope::for_file(state, path, path.parent()?)
            });
            if let Some(scope) = scope {
                open_overlay(state, Overlay::QuickOpenFolder(scope));
            } else {
                state.toast(
                    NotificationLevel::Info,
                    "Open a file in a workspace folder to browse its path",
                );
            }
        }
        "workbench.action.gotoLine" => {
            open_overlay(state, Overlay::GoToLine);
        }
        "workbench.action.toggleSidebarVisibility" => {
            state.sidebar_visible = !state.sidebar_visible;
            if state.sidebar_visible {
                state.active_view = state.activity_bar.visible_view(state.active_view);
            } else if !state.terminal_focused && !state.debug_console_focused {
                ctx.memory_mut(|m| m.stop_text_input());
                state.editor_focused = state.active_doc().is_some();
            }
        }
        "workbench.action.togglePanel" => {
            if state.panel_visible {
                state.hide_panel();
            } else {
                state.panel_visible = true;
            }
        }
        "workbench.action.terminal.toggleTerminal" => {
            if state.panel_visible && state.active_panel_tab == PanelTab::Terminal {
                state.hide_panel();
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
        "workbench.action.terminal.focusFind" => crate::ui::panel::terminal_find::open(state),
        "workbench.action.terminal.focusNext" => {
            crate::ui::panel::terminal_actions::focus(state, ctx, true)
        }
        "workbench.action.terminal.focusPrevious" => {
            crate::ui::panel::terminal_actions::focus(state, ctx, false)
        }
        "workbench.action.terminal.rename" => {
            let id = state.terminal_manager.active_id();
            crate::ui::panel::terminal_actions::rename(state, id);
        }
        terminal::SPLIT
        | terminal::UNSPLIT
        | terminal::KILL
        | terminal::SWITCH
        | terminal::NEXT_PANE
        | terminal::PREVIOUS_PANE => {
            crate::ui::panel::terminal_actions::command(state, ctx, command_id);
        }
        "workbench.action.toggleFullScreen" => crate::app::zen::toggle_full_screen(state, ctx),
        crate::app::zen::TOGGLE => crate::app::zen::toggle(state, ctx),
        "workbench.action.splitEditor" => state.toggle_split(),
        "workbench.action.splitEditorRight" | "workbench.action.splitEditorDown" => {
            if !state.split_editor && state.active_tab.is_some() {
                ctx.memory_mut(|memory| memory.stop_text_input());
            }
            state.split_towards(command_id == "workbench.action.splitEditorDown");
        }
        "workbench.action.toggleEditorGroupLayout" => {
            if state.split_editor {
                state.split_towards(!state.split_layout.stacked);
            }
        }
        group::EXPAND
        | group::TOGGLE_SIZES
        | group::RESET
        | group::MAXIMIZE
        | group::LEFT
        | group::RIGHT
        | group::UP
        | group::DOWN => state.arrange_groups(command_id),
        "workbench.action.focusFirstEditorGroup" | "workbench.action.focusSecondEditorGroup" => {
            ctx.memory_mut(|memory| memory.stop_text_input());
            state.focus_group(command_id == "workbench.action.focusSecondEditorGroup");
        }
        "workbench.action.joinAllGroups" => {
            if state.split_editor {
                ctx.memory_mut(|memory| memory.stop_text_input());
                state.join_editors();
                state.focus_group(false);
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
        "workbench.view.explorer" | "workbench.files.action.focusFilesExplorer" => {
            crate::ui::sidebar::focus_explorer(state, ctx);
        }
        "workbench.view.search" | "workbench.action.findInFiles" => {
            crate::ui::sidebar::focus_search(state, ctx, false);
        }
        "filesExplorer.findInFolder" => crate::ui::sidebar::find_in_folder(state, ctx),
        "renameFile" => crate::ui::sidebar::rename_file(state, ctx),
        "workbench.action.replaceInFiles" => {
            crate::ui::sidebar::focus_search(state, ctx, true);
        }
        "workbench.view.scm" => {
            toggle_activity_from_ui(state, ctx, ActivityView::SourceControl);
            state.spawn_git_status();
        }
        "workbench.view.debug" => {
            toggle_activity_from_ui(state, ctx, ActivityView::Debug);
        }
        "workbench.action.debug.start" => {
            state.sidebar_visible = true;
            state.active_view = ActivityView::Debug;
            if !state.dap_host.has_session() {
                state.start_debug_session();
            } else {
                state.toast(NotificationLevel::Info, "A debug session is already active");
            }
        }
        "workbench.action.debug.stop" => {
            if state.dap_host.has_session() || state.task_runner.prelaunch() {
                state.stop_debug_session();
            } else if state.debug.launch.reviewing() {
                state.debug.launch.cancel_review();
                state.debug.status_message = "Launch cancelled.".into();
            } else if state.debug.container.reviewing() {
                state.debug.container.cancel();
                state.debug.status_message = "Container launch cancelled.".into();
            } else {
                state.toast(NotificationLevel::Info, "No active debug session");
            }
        }
        "workbench.action.debug.continue"
        | "workbench.action.debug.stepOver"
        | "workbench.action.debug.stepInto"
        | "workbench.action.debug.stepOut" => {
            if state.dap_host.has_session()
                && state.debug.dap_state == Some(vsr_lsp::DapState::Stopped)
            {
                state.debug_control(match command_id {
                    "workbench.action.debug.continue" => "continue",
                    "workbench.action.debug.stepOver" => "next",
                    "workbench.action.debug.stepInto" => "stepIn",
                    _ => "stepOut",
                });
            } else {
                state.toast(NotificationLevel::Info, "Pause the debugger first");
            }
        }
        "workbench.debug.viewlet.action.toggleBreakpointsActivatedAction" => {
            state.toggle_breakpoints_active()
        }
        "editor.debug.action.toggleBreakpoint" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.toggle_breakpoint(doc.cursor_position().line);
                if let Some(path) = doc.path.clone() {
                    state.sync_breakpoints_for_file(&path);
                }
            }
        }
        "workbench.view.extensions" => {
            toggle_activity_from_ui(state, ctx, ActivityView::Extensions);
        }
        "workbench.actions.view.problems" => {
            state.panel_visible = true;
            state.active_panel_tab = PanelTab::Problems;
        }
        "editor.action.marker.next"
        | "editor.action.marker.prev"
        | "editor.action.marker.nextInFiles"
        | "editor.action.marker.prevInFiles" => {
            crate::state::markers::navigate(
                state,
                ctx,
                command_id.contains(".next"),
                command_id.ends_with("InFiles"),
            );
        }
        "workbench.action.openSettings" | "workbench.action.openSettingsJson" => {
            state.settings_json_requested = command_id == "workbench.action.openSettingsJson";
            state.open_settings_tab();
        }
        "workbench.action.openGlobalKeybindings" => state.open_shortcuts_tab(),
        "workbench.action.openGlobalKeybindingsFile" => crate::keybindings::open(state),
        "workbench.action.importColorTheme" => {
            if let Some(label) = crate::custom_themes::pick(state) {
                match crate::ui::settings_view::save_theme(state, ctx, &label) {
                    Ok(()) => state.set_theme(&label),
                    Err(e) => state.toast(
                        NotificationLevel::Error,
                        format!("Imported {label} but could not save selection: {e}"),
                    ),
                }
            }
        }
        "workbench.action.selectIconTheme" => {
            open_overlay(state, Overlay::IconThemePicker);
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
        "editor.action.addCommentLine" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.add_line_comment();
            }
        }
        "editor.action.removeCommentLine" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.remove_line_comment();
            }
        }
        "editor.action.blockComment" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.toggle_block_comment();
            }
        }
        "editor.action.deleteLines" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.delete_lines();
            }
        }
        "editor.action.jumpToBracket"
        | "editor.action.selectToBracket"
        | "editor.action.smartSelect.expand"
        | "editor.action.smartSelect.shrink"
        | "editor.fold"
        | "editor.unfold" => {
            crate::ui::code_editor::commands::request(state, ctx, command_id);
        }
        id if crate::ui::code_editor::commands::is_fold_chord(id) => {
            crate::ui::code_editor::commands::request(state, ctx, id);
        }
        "editor.action.selectLine" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.select_line();
            }
        }
        "editor.action.insertLineAfter" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.insert_line_below();
            }
        }
        "editor.action.insertLineBefore" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.insert_line_above();
            }
        }
        "editor.action.joinLines" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.join_lines();
            }
        }
        "editor.action.sortLinesAscending"
        | "editor.action.sortLinesDescending"
        | "editor.action.removeDuplicateLines" => {
            use vsr_editor::document::LineAction;
            let action = match command_id {
                "editor.action.sortLinesAscending" => LineAction::SortAscending,
                "editor.action.sortLinesDescending" => LineAction::SortDescending,
                _ => LineAction::RemoveDuplicates,
            };
            if let Some(doc) = state.active_doc_mut() {
                if let Err(error) = doc.transform_lines(action) {
                    state.toast(NotificationLevel::Warning, error.to_string());
                }
            }
        }
        "editor.action.transformToUppercase" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.transform_case(vsr_editor::CaseTransform::Upper);
            }
        }
        "editor.action.transformToLowercase" => {
            if let Some(doc) = state.active_doc_mut() {
                doc.transform_case(vsr_editor::CaseTransform::Lower);
            }
        }
        "editor.action.triggerSuggest" => state.request_completion(),
        "editor.action.formatDocument" => {
            let lsp_dispatched = if let Some(doc) = state.active_doc() {
                if let Some(path) = &doc.path {
                    if state.lsp_host.document_client(path, doc.language).is_some() {
                        let p = path.clone();
                        state.lsp_host.request_formatting(
                            &p,
                            doc.language,
                            doc.id,
                            doc.version,
                            doc.tab_size as u32,
                            doc.insert_spaces,
                        );
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if !lsp_dispatched {
                if let Some(doc) = state.active_doc_mut() {
                    if doc.apply_save_whitespace_rules(true, true) {
                        state.toast(NotificationLevel::Info, "Formatted whitespace");
                    }
                }
            }
        }
        "actions.find" | "editor.action.startFindReplaceAction" | "toggleFindInSelection" => {
            crate::ui::code_editor::find::open(state, command_id);
        }
        "undo" | "redo" => {
            if let Some(doc) = state.active_doc_mut() {
                let changed = if command_id == "undo" { doc.undo() } else { doc.redo() };
                if changed {
                    // Global shortcuts consume the key before the editor sees it.
                    // Reveal the restored primary caret without resetting selections.
                    state.reveal_target = Some((doc.id, doc.version, doc.cursor_position()));
                    state.cursor_blink_epoch = std::time::Instant::now();
                    ctx.request_repaint();
                }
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
        "editor.action.copyLinesUpAction" | "editor.action.copyLinesDownAction" => {
            if let Some(doc) = state.active_doc_mut() {
                if command_id == "editor.action.copyLinesUpAction" {
                    doc.duplicate_lines_up();
                } else {
                    doc.duplicate_lines_down();
                }
                state.reveal_target = Some((doc.id, doc.version, doc.cursor_position()));
            }
        }
        "editor.action.addSelectionToNextFindMatch"
        | "editor.action.selectHighlights"
        | "editor.action.changeAll"
        | "editor.action.insertCursorAbove"
        | "editor.action.insertCursorBelow"
        | "editor.action.insertCursorAtEndOfEachLineSelected" => {
            let Some(doc) = state.active_doc_mut() else { return };
            let above = command_id == "editor.action.insertCursorAbove";
            let original = doc.primary_cursor();
            let result = match command_id {
                "editor.action.addSelectionToNextFindMatch" => doc.try_add_next_occurrence(),
                "editor.action.selectHighlights" | "editor.action.changeAll" => {
                    doc.select_all_occurrences()
                }
                "editor.action.insertCursorAtEndOfEachLineSelected" => {
                    doc.add_cursors_to_line_ends()
                }
                _ => doc.add_vertical_cursors(above),
            };
            match result {
                Ok(true) => {
                    let cursor = match command_id {
                        "editor.action.selectHighlights" | "editor.action.changeAll" => original,
                        "editor.action.insertCursorAbove" => doc.primary_cursor(),
                        _ => doc.cursors.last().copied().unwrap_or_default(),
                    };
                    state.reveal_target =
                        Some((doc.id, doc.version, cursor.head_position(&doc.buffer)));
                    state.cursor_blink_epoch = std::time::Instant::now();
                    state.invalidate_snippet_session();
                    state.completion_popup.open = false;
                    ctx.request_repaint();
                }
                Ok(false) => {}
                Err(error) => state.toast(vsr_core::NotificationLevel::Info, error.to_string()),
            }
        }
        "editor.action.revealDefinition" => state.request_definition(false),
        "editor.action.peekDefinition" => state.request_definition(true),
        "editor.action.goToTypeDefinition" => {
            state.request_navigation(Navigation::TypeDefinition, false)
        }
        "editor.action.peekTypeDefinition" => {
            state.request_navigation(Navigation::TypeDefinition, true)
        }
        "editor.action.goToImplementation" => {
            state.request_navigation(Navigation::Implementation, false)
        }
        "editor.action.peekImplementation" => {
            state.request_navigation(Navigation::Implementation, true)
        }
        "editor.action.findReferences" => {
            state.request_references();
        }
        "editor.action.rename" => {
            let existing_name = state.rename_picker.as_ref().and_then(|picker| {
                (picker.phase == crate::state::RenamePickerPhase::Input
                    && !picker.new_name.trim().is_empty())
                .then(|| picker.new_name.clone())
            });
            if let Some(new_name) = existing_name {
                state.request_rename(new_name);
            } else {
                state.begin_rename();
            }
        }
        "editor.action.quickFix" => {
            state.request_code_actions();
        }
        "editor.action.showCodeLenses" => state.request_code_lenses(ctx),
        "workbench.action.gotoSymbol" => {
            state.show_document_symbols();
        }
        "workbench.action.showAllSymbols" => state.show_workspace_symbols(),
        "editor.action.triggerSignatureHelp" => {
            state.request_signature_help();
        }
        "git.branch" => crate::git_roots::branch::open(state),
        "git.compareWithBranch" => crate::compare_saved::open_branch(state, ctx),
        "git.checkout" => {
            state.spawn_git_status();
            open_overlay(state, Overlay::BranchPicker);
        }
        "git.refresh" => {
            state.spawn_git_discover();
            if state.git.current.stash.open {
                crate::git_roots::stash::refresh(state, ctx);
            }
        }
        "git.stageAll" => {
            spawn_git_op(state, GitOp::StageAll);
        }
        "git.unstageAll" => {
            spawn_git_op(state, GitOp::UnstageAll);
        }
        "git.commit" => {
            let msg = state.git.current.commit_message.trim().to_owned();
            if state.git.current.amend {
                if let Some(root) = state.git.current.root.clone() {
                    let message = (!msg.is_empty()).then_some(msg);
                    open_overlay(state, Overlay::ConfirmAmend { root, message });
                } else {
                    state.toast(NotificationLevel::Warning, "Select a Git repository first");
                }
            } else if msg.is_empty() {
                state.toast(NotificationLevel::Warning, "Enter a commit message first");
            } else {
                spawn_git_op(state, GitOp::Commit(msg));
            }
        }
        "git.fetch" => spawn_git_op(state, GitOp::Fetch),
        "git.pull" => spawn_git_op(state, GitOp::Pull),
        "git.push" => spawn_git_op(state, GitOp::Push),
        "git.stash" | "git.stashApply" | "git.stashPop" => {
            crate::git_roots::stash::open(state, ctx, command_id);
        }
        "workbench.action.quit" => {
            if !crate::multi::guard::intercept_quit(state, ctx, false) {
                // A last edit can arrive before the native Close. Only an
                // explicit "Don't Save" may bypass that final dirty check.
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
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
        if !state.terminal_focused && !state.debug_console_focused {
            state.editor_focused = state.active_doc().is_some();
        }
    } else {
        state.sidebar_visible = true;
        state.active_view = view;
    }
}

/// A shortcut can close a sidebar while its text field still owns keyboard
/// input. Release it immediately so the next editor key is not swallowed.
pub(crate) fn toggle_activity_from_ui(state: &mut VsrAppState, ctx: &Context, view: ActivityView) {
    toggle_activity_view(state, view);
    if !state.sidebar_visible && !state.terminal_focused && !state.debug_console_focused {
        ctx.memory_mut(|m| m.stop_text_input());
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
    Amend(Option<String>),
    Checkout(String),
    Fetch,
    Pull,
    Push,
}

/// Executes a Git mutation on the Tokio runtime and notifies the UI thread on completion.
pub fn spawn_git_op(state: &VsrAppState, op: GitOp) {
    let Some(repo) = state.git.current.root.clone() else {
        return;
    };
    let submitted = match &op {
        GitOp::Commit(message) | GitOp::Amend(Some(message)) => Some(message.clone()),
        GitOp::Amend(None) => Some(String::new()),
        _ => None,
    };
    let session = state.git.session();
    let tx = state.async_tx.clone();
    let repaint = state.repaint_cb.clone();
    let Ok(write) = state.git.current.mutation.clone().try_lock_owned() else {
        let _ = tx.send(AsyncMessage::GitActionDone {
            session,
            root: repo,
            ok: false,
            reload: false,
            submitted: None,
            message: "Wait for the current Git operation to finish.".into(),
        });
        state.request_repaint();
        return;
    };
    state.runtime.spawn(async move {
        let _write = write;
        if session.strong_count() == 0 {
            return;
        }
        let reload = matches!(op, GitOp::Checkout(_));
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
            GitOp::Amend(msg) => match vsr_git::amend_commit(&repo, msg.as_deref()).await {
                Ok(oid) => {
                    let short: String = oid.chars().take(7).collect();
                    (true, format!("Amended {short}"))
                }
                Err(e) => (false, format!("Amend failed: {e}")),
            },
            GitOp::Checkout(branch) => match vsr_git::checkout_branch(&repo, &branch).await {
                Ok(()) => (true, format!("Switched to {}", crate::ui::review::text(&branch))),
                Err(e) => {
                    (false, format!("Checkout failed: {}", crate::ui::review::text(&e.to_string())))
                }
            },
            GitOp::Fetch => match vsr_git::fetch(&repo).await {
                Ok(_) => (true, "Fetched remotes".to_owned()),
                Err(e) => (false, format!("Fetch failed: {e}")),
            },
            GitOp::Pull => match vsr_git::pull(&repo).await {
                Ok(_) => (true, "Pulled latest changes".to_owned()),
                Err(e) => (false, format!("Pull failed: {e}")),
            },
            GitOp::Push => match vsr_git::push(&repo).await {
                Ok(_) => (true, "Pushed to remote".to_owned()),
                Err(e) => (false, format!("Push failed: {e}")),
            },
        };
        let _ = tx.send(AsyncMessage::GitActionDone {
            session,
            root: repo,
            ok,
            message,
            submitted,
            reload,
        });
        if let Some(cb) = &repaint {
            cb();
        }
    });
}

/// Fetches a file diff asynchronously and opens it in a Diff preview tab.
pub fn spawn_git_diff(state: &VsrAppState, rel_path: String, staged: bool) {
    request_diff(state, rel_path, staged, None);
}

pub(crate) fn request_diff(
    state: &VsrAppState,
    rel_path: String,
    staged: bool,
    replace: Option<std::sync::Weak<crate::git_roots::hunk::Preview>>,
) {
    let Some(repo) = state.git.current.root.clone() else {
        return;
    };
    let path: PathBuf = repo.join(&rel_path);
    let session = state.git.session();
    let tx = state.async_tx.clone();
    let repaint = state.repaint_cb.clone();
    state.runtime.spawn(async move {
        let result = crate::git_roots::hunk::load(&repo, &rel_path, staged, session.clone())
            .await
            .map(Box::new)
            .map_err(|e| e.to_string());
        let _ = tx.send(AsyncMessage::GitDiffReady {
            session,
            path,
            rel_path,
            staged,
            replace,
            result,
        });
        if let Some(cb) = &repaint {
            cb();
        }
    });
}

/// Copies text to the OS clipboard using `arboard`, falling back to `egui::Context::copy_text`.
pub fn copy_to_clipboard(ctx: &Context, text: &str) {
    if let Ok(mut cb) = arboard::Clipboard::new() {
        if cb.set_text(text.to_owned()).is_ok() {
            crate::ui::code_editor::forget_line_copy(ctx);
            return;
        }
    }
    ctx.copy_text(text.to_owned());
}

/// Reads text from the OS clipboard via `arboard`.
pub fn read_from_clipboard() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_config::{ContextKeys, KeyEventSpec, Modifiers};

    #[test]
    fn activity_bar_shortcuts_release_hidden_fields_without_stealing_panel_focus(
    ) -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            base.join("config"),
            base.join("data"),
            base.join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let ctx = Context::default();
        state.new_untitled_tab();
        for (command, view, panel) in [
            ("workbench.view.extensions", ActivityView::Extensions, false),
            ("workbench.view.debug", ActivityView::Debug, false),
            ("workbench.view.scm", ActivityView::SourceControl, false),
            ("workbench.view.extensions", ActivityView::Extensions, true),
        ] {
            state.sidebar_visible = true;
            state.active_view = view;
            state.editor_focused = false;
            state.debug_console_focused = panel;
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.text_edit_singleline(&mut String::new()).request_focus();
                });
            });
            assert!(crate::app::editing_text_field(&ctx));
            execute_command(&mut state, &ctx, command);
            assert!(!state.sidebar_visible);
            assert_eq!(crate::app::editing_text_field(&ctx), panel);
            assert_eq!(state.editor_focused, !panel);
        }
        Ok(())
    }

    #[test]
    fn line_actions_dispatch_user_shortcuts_to_the_active_draft_only() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            base.join("config"),
            base.join("data"),
            base.join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let ctx = Context::default();
        let other = state.new_untitled_tab();
        state.active_doc_mut().expect("draft").insert_text("unsaved");
        let file = base.join("lines.txt");
        let original = "β\r\nα\r\nβ";
        std::fs::write(&file, original)?;
        state.open_file(&file).expect("open editor");
        let keys = ContextKeys::new().with_bool("editorTextFocus", true);
        let key = KeyEventSpec::new(Modifiers { ctrl: true, ..Default::default() }, "q");
        for (command, result) in [
            ("editor.action.sortLinesAscending", "α\r\nβ\r\nβ"),
            ("editor.action.sortLinesDescending", "β\r\nβ\r\nα"),
            ("editor.action.removeDuplicateLines", "β\r\nα"),
        ] {
            assert!(!state.keybindings.rules().iter().any(|rule| rule.command.as_str() == command));
            state.keybindings.extend_from_jsonc(&format!(
                r#"[{{"key":"ctrl+q","command":"{command}","when":"editorTextFocus"}}]"#
            ))?;
            let id = state
                .keybindings
                .match_chords_with_context(std::slice::from_ref(&key), &keys)
                .expect("custom keybinding")
                .clone();
            assert_eq!(id.as_str(), command);
            execute_command(&mut state, &ctx, id.as_str());
            assert_eq!(state.active_doc().expect("editor").buffer.text(), result);
            assert_eq!(std::fs::read_to_string(&file)?, original);
        }
        let doc = state.active_doc_mut().expect("editor");
        assert_eq!(doc.history.undo_len(), 3);
        for _ in 0..3 {
            assert!(doc.undo());
        }
        assert_eq!(doc.buffer.text(), original);
        assert!(!doc.is_dirty());
        state.select_tab(other);
        assert_eq!(state.active_doc().expect("draft").buffer.text(), "unsaved");
        Ok(())
    }
}
