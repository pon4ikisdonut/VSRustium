//! Floating overlays: Command Palette, Quick Open, Theme Picker, Go To Line, About, FS modals,
//! and LSP pickers (References, Document Symbols, Rename, Code Actions).

use std::path::PathBuf;

use egui::{Align2, Context, CornerRadius, Key, RichText, ScrollArea, Stroke, Ui};
use vsr_config::builtin_themes;
use vsr_core::{builtin_commands, NotificationLevel};

use crate::actions::execute_command;
use crate::state::{CodeActionOutcome, Overlay, RenamePickerPhase, VsrAppState};

/// Renders whichever overlay is currently open.
pub fn show(state: &mut VsrAppState, ctx: &Context) {
    // LSP pickers take priority over the generic overlay system
    if state.references_picker.is_some() {
        show_references_picker(state, ctx);
        return;
    }
    if state.document_symbol_picker.is_some() {
        show_document_symbol_picker(state, ctx);
        return;
    }
    if state.rename_picker.is_some() {
        show_rename_picker(state, ctx);
        return;
    }
    if state.code_action_picker.is_some() {
        show_code_action_picker(state, ctx);
        return;
    }

    let overlay = state.overlay.clone();
    if matches!(overlay, Overlay::None) {
        return;
    }

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        state.overlay = Overlay::None;
        return;
    }

    match overlay {
        Overlay::None => {}
        Overlay::CommandPalette => show_command_palette(state, ctx),
        Overlay::QuickOpen => show_quick_open(state, ctx),
        Overlay::ThemePicker => show_theme_picker(state, ctx),
        Overlay::GoToLine => show_goto_line(state, ctx),
        Overlay::About => show_about(state, ctx),
        Overlay::CreateEntry { parent_dir, is_dir } => {
            show_create_entry(state, ctx, &parent_dir, is_dir);
        }
        Overlay::RenameEntry { path } => show_rename_entry(state, ctx, &path),
        Overlay::ConfirmDelete { path, is_dir } => {
            show_confirm_delete(state, ctx, &path, is_dir);
        }
        Overlay::ConfirmCloseTab { tab_id, remaining } => {
            show_confirm_close_tab(state, ctx, tab_id, remaining);
        }
        Overlay::ConfirmQuit => {
            show_confirm_quit(state, ctx);
        }
    }
}

fn palette_window(
    ctx: &Context,
    p: &crate::theme::ThemePalette,
    id: &str,
    width: f32,
    content: impl FnOnce(&mut Ui),
) {
    egui::Window::new(id)
        .title_bar(false)
        .resizable(false)
        .collapsible(false)
        .anchor(Align2::CENTER_TOP, [0.0, 48.0])
        .fixed_size([width, 0.0])
        .frame(
            egui::Frame::new()
                .fill(p.side_bar_bg)
                .stroke(Stroke::new(1.0_f32, p.focus_border))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::same(8)),
        )
        .show(ctx, content);
}

fn show_command_palette(state: &mut VsrAppState, ctx: &Context) {
    let p = state.palette.clone();
    let q = state.overlay_query.trim().to_ascii_lowercase();
    let commands: Vec<_> = builtin_commands()
        .into_iter()
        .filter(|c| {
            q.is_empty()
                || c.label().to_ascii_lowercase().contains(&q)
                || c.id.as_str().to_ascii_lowercase().contains(&q)
        })
        .collect();

    if !commands.is_empty() {
        state.overlay_selected_idx = state.overlay_selected_idx.min(commands.len() - 1);
    } else {
        state.overlay_selected_idx = 0;
    }

    let mut run_cmd: Option<String> = None;
    let enter = ctx.input(|i| i.key_pressed(Key::Enter));
    if ctx.input(|i| i.key_pressed(Key::ArrowDown)) && !commands.is_empty() {
        state.overlay_selected_idx = (state.overlay_selected_idx + 1) % commands.len();
    }
    if ctx.input(|i| i.key_pressed(Key::ArrowUp)) && !commands.is_empty() {
        state.overlay_selected_idx =
            (state.overlay_selected_idx + commands.len() - 1) % commands.len();
    }

    palette_window(ctx, &p, "command_palette", 600.0, |ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.overlay_query)
                .hint_text("> Type a command to run...")
                .desired_width(f32::INFINITY),
        );
        if state.overlay_focus_requested {
            resp.request_focus();
            state.overlay_focus_requested = false;
        }
        if enter && !commands.is_empty() {
            run_cmd = Some(commands[state.overlay_selected_idx].id.as_str().to_owned());
        }
        ui.add_space(6.0);
        ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for (idx, cmd) in commands.iter().enumerate() {
                let selected = idx == state.overlay_selected_idx;
                let row = ui.horizontal(|ui| {
                    let resp = ui.selectable_label(selected, RichText::new(cmd.label()).size(12.5));
                    if let Some(hint) = cmd.keybinding_hint {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(hint).size(11.0).monospace().color(p.muted_fg));
                        });
                    }
                    resp
                });
                if row.inner.clicked() {
                    run_cmd = Some(cmd.id.as_str().to_owned());
                }
            }
        });
    });

    if let Some(id) = run_cmd {
        state.overlay = Overlay::None;
        execute_command(state, ctx, &id);
    }
}

fn show_quick_open(state: &mut VsrAppState, ctx: &Context) {
    let p = state.palette.clone();
    let root = state.workspace_root.clone().unwrap_or_default();
    let matches =
        vsr_workspace::fuzzy_filter_files(&state.file_index, &root, &state.overlay_query, 60);

    if !matches.is_empty() {
        state.overlay_selected_idx = state.overlay_selected_idx.min(matches.len() - 1);
    } else {
        state.overlay_selected_idx = 0;
    }

    let enter = ctx.input(|i| i.key_pressed(Key::Enter));
    if ctx.input(|i| i.key_pressed(Key::ArrowDown)) && !matches.is_empty() {
        state.overlay_selected_idx = (state.overlay_selected_idx + 1) % matches.len();
    }
    if ctx.input(|i| i.key_pressed(Key::ArrowUp)) && !matches.is_empty() {
        state.overlay_selected_idx =
            (state.overlay_selected_idx + matches.len() - 1) % matches.len();
    }

    let mut open_path: Option<PathBuf> = None;

    palette_window(ctx, &p, "quick_open", 600.0, |ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.overlay_query)
                .hint_text("Search files by name...")
                .desired_width(f32::INFINITY),
        );
        if state.overlay_focus_requested {
            resp.request_focus();
            state.overlay_focus_requested = false;
        }
        if enter && !matches.is_empty() {
            open_path = Some(matches[state.overlay_selected_idx].path.clone());
        }
        ui.add_space(6.0);
        if matches.is_empty() {
            ui.label(
                RichText::new(if state.workspace_root.is_none() {
                    "Open a folder first to search files."
                } else {
                    "No matching files."
                })
                .size(12.0)
                .color(p.muted_fg),
            );
        } else {
            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (idx, m) in matches.iter().enumerate() {
                    let selected = idx == state.overlay_selected_idx;
                    if ui
                        .selectable_label(selected, RichText::new(&m.relative_path).size(12.5))
                        .clicked()
                    {
                        open_path = Some(m.path.clone());
                    }
                }
            });
        }
    });

    if let Some(path) = open_path {
        state.overlay = Overlay::None;
        state.open_file(&path);
    }
}

fn show_theme_picker(state: &mut VsrAppState, ctx: &Context) {
    let p = state.palette.clone();
    let themes = builtin_themes();
    let ext_themes: Vec<(String, std::path::PathBuf)> = state
        .extensions
        .all_themes()
        .into_iter()
        .map(|(ext, t)| (t.label.clone(), ext.path.join(&t.path)))
        .collect();
    let mut picked: Option<String> = None;
    let mut picked_file: Option<(String, std::path::PathBuf)> = None;

    palette_window(ctx, &p, "theme_picker", 420.0, |ui| {
        ui.label(RichText::new("Select Color Theme").size(13.0).strong().color(p.foreground));
        ui.add_space(6.0);
        ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for theme in &themes {
                let active = theme.name == state.theme.name;
                if ui.selectable_label(active, RichText::new(&theme.name).size(13.0)).clicked() {
                    picked = Some(theme.name.clone());
                }
            }
            if !ext_themes.is_empty() {
                ui.separator();
                ui.label(RichText::new("EXTENSION THEMES").size(10.5).strong().color(p.muted_fg));
                for (label, path) in &ext_themes {
                    let active = label == &state.theme.name;
                    if ui.selectable_label(active, RichText::new(label).size(12.5)).clicked() {
                        picked_file = Some((label.clone(), path.clone()));
                    }
                }
            }
        });
    });

    if let Some(name) = picked {
        state.set_theme(&name);
        state.overlay = Overlay::None;
    } else if let Some((label, path)) = picked_file {
        match vsr_config::load_theme_from_file(&path) {
            Ok(theme) => {
                state.settings.workbench_color_theme = theme.name.clone();
                state.palette = crate::theme::ThemePalette::from_theme(&theme);
                state.theme = theme;
                state.toast(NotificationLevel::Info, format!("Loaded theme {label}"));
            }
            Err(err) => {
                state
                    .toast(NotificationLevel::Error, format!("Theme load failed ({label}): {err}"));
            }
        }
        state.overlay = Overlay::None;
    }
}

fn show_goto_line(state: &mut VsrAppState, ctx: &Context) {
    let p = state.palette.clone();
    let mut jump: Option<usize> = None;

    palette_window(ctx, &p, "goto_line", 360.0, |ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.overlay_query)
                .hint_text("Type a line number to go to...")
                .desired_width(f32::INFINITY),
        );
        if state.overlay_focus_requested {
            resp.request_focus();
            state.overlay_focus_requested = false;
        }
        if ctx.input(|i| i.key_pressed(Key::Enter)) {
            if let Ok(line) = state.overlay_query.trim().parse::<usize>() {
                jump = Some(line);
            }
        }
    });

    if let Some(line_1based) = jump {
        state.overlay = Overlay::None;
        if let Some(doc) = state.active_doc_mut() {
            let target =
                line_1based.saturating_sub(1).min(doc.buffer.len_lines().saturating_sub(1));
            let ch = doc.buffer.line_to_char(target);
            doc.cursors = vec![vsr_editor::Cursor::collapsed(ch)];
            doc.scroll.first_visible_line = target.saturating_sub(5);
        }
    }
}

fn show_about(state: &mut VsrAppState, ctx: &Context) {
    let p = state.palette.clone();
    let mut close = false;
    palette_window(ctx, &p, "about_vsrustium", 420.0, |ui| {
        ui.heading(RichText::new("VSRustium").size(20.0).color(p.foreground));
        ui.label(
            RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                .size(12.5)
                .color(p.accent),
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new("A pure Rust, GPU-accelerated desktop code editor built with eframe/egui, ropey, tree-sitter, portable-pty, and Tokio — zero Electron or JavaScript runtime.")
                .size(12.0)
                .color(p.muted_fg),
        );
        ui.add_space(10.0);
        ui.label(
            RichText::new(format!("Active theme: {}", state.theme.name))
                .size(11.5)
                .color(p.foreground),
        );
        ui.add_space(10.0);
        if ui.button("Close").clicked() {
            close = true;
        }
    });
    if close {
        state.overlay = Overlay::None;
    }
}

fn show_create_entry(
    state: &mut VsrAppState,
    ctx: &Context,
    parent_dir: &std::path::Path,
    is_dir: bool,
) {
    let p = state.palette.clone();
    let label = if is_dir { "New Folder Name" } else { "New File Name" };
    let mut create = false;
    let mut cancel = false;

    palette_window(ctx, &p, "create_entry", 380.0, |ui| {
        ui.label(RichText::new(label).size(12.5).strong());
        ui.label(RichText::new(parent_dir.to_string_lossy()).size(11.0).color(p.muted_fg));
        ui.add_space(4.0);
        let resp = ui
            .add(egui::TextEdit::singleline(&mut state.overlay_query).desired_width(f32::INFINITY));
        if state.overlay_focus_requested {
            resp.request_focus();
            state.overlay_focus_requested = false;
        }
        if ctx.input(|i| i.key_pressed(Key::Enter)) {
            create = true;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Create").clicked() {
                create = true;
            }
            if ui.button("Cancel").clicked() {
                cancel = true;
            }
        });
    });

    if cancel {
        state.overlay = Overlay::None;
        return;
    }
    if create {
        let name = state.overlay_query.trim().to_owned();
        state.overlay = Overlay::None;
        if name.is_empty() {
            return;
        }
        let target = parent_dir.join(name);
        let res = if is_dir {
            vsr_workspace::create_dir(&target)
        } else {
            vsr_workspace::create_file(&target, b"")
        };
        match res {
            Ok(()) => {
                if let (Some(root), Some(tree)) =
                    (state.workspace_root.clone(), &mut state.file_tree)
                {
                    let _ = tree.refresh_dir(&root);
                    state.spawn_file_index(&root);
                }
                if !is_dir {
                    state.open_file(&target);
                }
            }
            Err(err) => {
                state.toast(NotificationLevel::Error, format!("Create failed: {err}"));
            }
        }
    }
}

fn show_rename_entry(state: &mut VsrAppState, ctx: &Context, path: &std::path::Path) {
    let p = state.palette.clone();
    let mut rename = false;
    let mut cancel = false;

    if state.overlay_focus_requested && state.overlay_query.is_empty() {
        if let Some(name) = path.file_name() {
            state.overlay_query = name.to_string_lossy().into_owned();
        }
    }

    palette_window(ctx, &p, "rename_entry", 380.0, |ui| {
        ui.label(RichText::new("Rename").size(12.5).strong());
        let resp = ui
            .add(egui::TextEdit::singleline(&mut state.overlay_query).desired_width(f32::INFINITY));
        if state.overlay_focus_requested {
            resp.request_focus();
            state.overlay_focus_requested = false;
        }
        if ctx.input(|i| i.key_pressed(Key::Enter)) {
            rename = true;
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Rename").clicked() {
                rename = true;
            }
            if ui.button("Cancel").clicked() {
                cancel = true;
            }
        });
    });

    if cancel {
        state.overlay = Overlay::None;
        return;
    }
    if rename {
        let new_name = state.overlay_query.trim().to_owned();
        state.overlay = Overlay::None;
        if new_name.is_empty() {
            return;
        }
        if let Some(parent) = path.parent() {
            let dest = parent.join(new_name);
            match vsr_workspace::rename_entry(path, &dest, false) {
                Ok(()) => {
                    if let (Some(root), Some(tree)) =
                        (state.workspace_root.clone(), &mut state.file_tree)
                    {
                        let _ = tree.refresh_dir(&root);
                        state.spawn_file_index(&root);
                    }
                    state.toast(NotificationLevel::Info, "Renamed");
                }
                Err(err) => {
                    state.toast(NotificationLevel::Error, format!("Rename failed: {err}"));
                }
            }
        }
    }
}

fn show_confirm_delete(
    state: &mut VsrAppState,
    ctx: &Context,
    path: &std::path::Path,
    is_dir: bool,
) {
    let p = state.palette.clone();
    let mut confirm = false;
    let mut cancel = false;

    palette_window(ctx, &p, "confirm_delete", 400.0, |ui| {
        let kind = if is_dir { "folder" } else { "file" };
        ui.label(RichText::new(format!("Delete {kind}?")).size(13.0).strong());
        ui.label(RichText::new(path.to_string_lossy()).size(11.5).color(p.muted_fg));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Delete").clicked() {
                confirm = true;
            }
            if ui.button("Cancel").clicked() {
                cancel = true;
            }
        });
    });

    if cancel {
        state.overlay = Overlay::None;
        return;
    }
    if confirm {
        state.overlay = Overlay::None;
        match vsr_workspace::delete_entry(path, vsr_workspace::DeleteConfirmation::Confirmed) {
            Ok(()) => {
                if let (Some(root), Some(tree)) =
                    (state.workspace_root.clone(), &mut state.file_tree)
                {
                    let _ = tree.refresh_dir(&root);
                    state.spawn_file_index(&root);
                }
                state.spawn_git_status();
                state.toast(NotificationLevel::Info, "Deleted");
            }
            Err(err) => {
                state.toast(NotificationLevel::Error, format!("Delete failed: {err}"));
            }
        }
    }
}

fn show_confirm_close_tab(
    state: &mut VsrAppState,
    ctx: &Context,
    tab_id: u64,
    remaining: Vec<u64>,
) {
    let p = state.palette.clone();
    let title = state
        .tabs
        .iter()
        .find(|t| t.id == tab_id)
        .map(|t| t.title())
        .unwrap_or_else(|| "Untitled".to_owned());

    enum Decision {
        None,
        Save,
        DontSave,
        Cancel,
    }
    let mut decision = Decision::None;

    palette_window(ctx, &p, "confirm_close_tab", 420.0, |ui| {
        ui.label(
            RichText::new(format!("Do you want to save the changes you made to {title}?"))
                .size(13.0)
                .strong()
                .color(p.foreground),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("Your changes will be lost if you don't save them.")
                .size(11.5)
                .color(p.muted_fg),
        );
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() {
                decision = Decision::Save;
            }
            if ui.button("Don't Save").clicked() {
                decision = Decision::DontSave;
            }
            if ui.button("Cancel").clicked() {
                decision = Decision::Cancel;
            }
        });
    });

    match decision {
        Decision::Save => {
            state.overlay = Overlay::None;
            let has_path =
                state.tabs.iter().find(|t| t.id == tab_id).and_then(|t| t.file_path()).is_some();
            let saved = if has_path {
                state.save_tab(tab_id)
            } else if let Some(dest) = rfd::FileDialog::new().save_file() {
                state.save_tab_as(tab_id, dest)
            } else {
                false
            };
            if saved {
                state.close_tab(tab_id);
                state.request_close_tabs(remaining);
            }
        }
        Decision::DontSave => {
            state.overlay = Overlay::None;
            state.close_tab(tab_id);
            state.request_close_tabs(remaining);
        }
        Decision::Cancel => {
            state.overlay = Overlay::None;
        }
        Decision::None => {}
    }
}

fn show_confirm_quit(state: &mut VsrAppState, ctx: &Context) {
    let p = state.palette.clone();
    let dirty_count = state.tabs.iter().filter(|t| t.is_dirty()).count();
    enum Decision {
        None,
        SaveAll,
        DontSave,
        Cancel,
    }
    let mut decision = Decision::None;

    palette_window(ctx, &p, "confirm_quit", 420.0, |ui| {
        ui.label(
            RichText::new(format!("You have {dirty_count} unsaved file(s). Save before quitting?"))
                .size(13.0)
                .strong()
                .color(p.foreground),
        );
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if ui.button("Save All").clicked() {
                decision = Decision::SaveAll;
            }
            if ui.button("Don't Save").clicked() {
                decision = Decision::DontSave;
            }
            if ui.button("Cancel").clicked() {
                decision = Decision::Cancel;
            }
        });
    });

    match decision {
        Decision::SaveAll => {
            state.overlay = Overlay::None;
            let ids: Vec<u64> = state
                .tabs
                .iter()
                .filter(|t| t.is_dirty() && t.file_path().is_some())
                .map(|t| t.id)
                .collect();
            for id in ids {
                state.save_tab(id);
            }
            if !state.has_dirty_tabs() {
                state.should_quit = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        Decision::DontSave => {
            state.overlay = Overlay::None;
            state.should_quit = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        Decision::Cancel => {
            state.overlay = Overlay::None;
        }
        Decision::None => {}
    }
}

// === LSP Pickers ===

/// Helper to extract a display name from a file URI.
fn uri_display_name(uri: &str) -> String {
    crate::lsp_host::file_uri_to_path(uri)
        .and_then(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .or_else(|| Some(p.to_string_lossy().into_owned()))
        })
        .unwrap_or_else(|| uri.to_owned())
}

/// Renders the References picker with click/keyboard jump to locations.
fn show_references_picker(state: &mut VsrAppState, ctx: &Context) {
    let p = state.palette.clone();
    let Some(picker) = state.references_picker.clone() else {
        return;
    };

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        state.references_picker = None;
        return;
    }

    let mut selected_idx = 0usize;
    let mut jump_to: Option<vsr_lsp::LspLocation> = None;

    // Keyboard navigation
    if !picker.loading && !picker.locations.is_empty() {
        if ctx.input(|i| i.key_pressed(Key::ArrowDown)) {
            selected_idx = (selected_idx + 1) % picker.locations.len();
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowUp)) {
            selected_idx = (selected_idx + picker.locations.len() - 1) % picker.locations.len();
        }
        if ctx.input(|i| i.key_pressed(Key::Enter)) {
            jump_to = Some(picker.locations[selected_idx].clone());
        }
    }

    palette_window(ctx, &p, "references_picker", 600.0, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("References").size(13.0).strong().color(p.foreground));
            if picker.loading {
                ui.spinner();
                ui.label(RichText::new("Loading…").size(11.0).color(p.muted_fg));
            } else {
                ui.label(
                    RichText::new(format!("{} result(s)", picker.locations.len()))
                        .size(11.0)
                        .color(p.muted_fg),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("×").clicked() {
                    state.references_picker = None;
                }
            });
        });
        ui.add_space(6.0);

        if let Some(err) = &picker.error {
            ui.colored_label(p.error_fg, err);
            ui.add_space(4.0);
        }

        if picker.loading {
            ui.label(
                RichText::new("Requesting references from language server…")
                    .size(12.0)
                    .color(p.muted_fg),
            );
        } else if picker.locations.is_empty() {
            ui.label(RichText::new("No references found.").size(12.0).color(p.muted_fg));
        } else {
            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (idx, loc) in picker.locations.iter().enumerate() {
                    let selected = idx == selected_idx;
                    let file_name = uri_display_name(&loc.uri);
                    let label = format!("{}:{}", file_name, loc.range.start.line + 1);
                    let detail = format!(
                        "  line {}, col {}",
                        loc.range.start.line + 1,
                        loc.range.start.character + 1
                    );
                    let row = ui.horizontal(|ui| {
                        let resp = ui.selectable_label(
                            selected,
                            RichText::new(&label).size(12.5).monospace(),
                        );
                        ui.label(RichText::new(&detail).size(11.0).color(p.muted_fg));
                        resp
                    });
                    if row.inner.clicked() {
                        jump_to = Some(loc.clone());
                    }
                }
            });
        }
    });

    if let Some(loc) = jump_to {
        state.references_picker = None;
        if let Some(path) = crate::lsp_host::file_uri_to_path(&loc.uri) {
            state.open_file_at(
                &path,
                loc.range.start.line.saturating_add(1),
                loc.range.start.character.saturating_add(1),
            );
        }
    }
}

/// Flattens a hierarchical document symbol tree for display.
fn flatten_symbols(
    symbols: &[vsr_lsp::LspDocumentSymbol],
    depth: usize,
    out: &mut Vec<(usize, vsr_lsp::LspDocumentSymbol)>,
) {
    for symbol in symbols {
        out.push((depth, symbol.clone()));
        if !symbol.children.is_empty() {
            flatten_symbols(&symbol.children, depth + 1, out);
        }
    }
}

/// Renders the Document Symbol picker with click/keyboard jump.
fn show_document_symbol_picker(state: &mut VsrAppState, ctx: &Context) {
    let p = state.palette.clone();
    let Some(picker) = state.document_symbol_picker.clone() else {
        return;
    };

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        state.document_symbol_picker = None;
        return;
    }

    let mut flat: Vec<(usize, vsr_lsp::LspDocumentSymbol)> = Vec::new();
    flatten_symbols(&picker.symbols, 0, &mut flat);

    let mut selected_idx = 0usize;
    let mut jump_to: Option<vsr_lsp::LspDocumentSymbol> = None;

    // Keyboard navigation
    if !picker.loading && !flat.is_empty() {
        if ctx.input(|i| i.key_pressed(Key::ArrowDown)) {
            selected_idx = (selected_idx + 1) % flat.len();
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowUp)) {
            selected_idx = (selected_idx + flat.len() - 1) % flat.len();
        }
        if ctx.input(|i| i.key_pressed(Key::Enter)) {
            jump_to = Some(flat[selected_idx].1.clone());
        }
    }

    palette_window(ctx, &p, "document_symbol_picker", 600.0, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Document Symbols").size(13.0).strong().color(p.foreground));
            if picker.loading {
                ui.spinner();
                ui.label(RichText::new("Loading…").size(11.0).color(p.muted_fg));
            } else {
                ui.label(
                    RichText::new(format!("{} symbol(s)", flat.len())).size(11.0).color(p.muted_fg),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("×").clicked() {
                    state.document_symbol_picker = None;
                }
            });
        });
        ui.add_space(6.0);

        if let Some(err) = &picker.error {
            ui.colored_label(p.error_fg, err);
            ui.add_space(4.0);
        }

        if picker.loading {
            ui.label(
                RichText::new("Requesting document symbols from language server…")
                    .size(12.0)
                    .color(p.muted_fg),
            );
        } else if flat.is_empty() {
            ui.label(
                RichText::new("No symbols found in this document.").size(12.0).color(p.muted_fg),
            );
        } else {
            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (idx, (depth, symbol)) in flat.iter().enumerate() {
                    let selected = idx == selected_idx;
                    let indent = "  ".repeat(*depth);
                    let kind_label = symbol_kind_label(symbol.kind);
                    let label = format!(
                        "{}{} [{}]  line {}",
                        indent,
                        symbol.name,
                        kind_label,
                        symbol.selection_range.start.line + 1
                    );
                    let row = ui.horizontal(|ui| {
                        let resp = ui.selectable_label(
                            selected,
                            RichText::new(&label).size(12.5).monospace(),
                        );
                        if let Some(detail) = &symbol.detail {
                            ui.label(RichText::new(detail).size(10.5).color(p.muted_fg));
                        }
                        resp
                    });
                    if row.inner.clicked() {
                        jump_to = Some(symbol.clone());
                    }
                }
            });
        }
    });

    if let Some(symbol) = jump_to {
        let path = picker.path.clone();
        state.document_symbol_picker = None;
        state.open_file_at(
            &path,
            symbol.selection_range.start.line.saturating_add(1),
            symbol.selection_range.start.character.saturating_add(1),
        );
    }
}

/// Maps an LSP SymbolKind number to a short display label.
fn symbol_kind_label(kind: u32) -> &'static str {
    match kind {
        1 => "File",
        2 => "Module",
        3 => "Namespace",
        4 => "Package",
        5 => "Class",
        6 => "Method",
        7 => "Property",
        8 => "Field",
        9 => "Constructor",
        10 => "Enum",
        11 => "Interface",
        12 => "Function",
        13 => "Variable",
        14 => "Constant",
        15 => "String",
        16 => "Number",
        17 => "Boolean",
        18 => "Array",
        19 => "Object",
        20 => "Key",
        21 => "Null",
        22 => "EnumMember",
        23 => "Struct",
        24 => "Event",
        25 => "Operator",
        26 => "TypeParameter",
        _ => "Symbol",
    }
}

/// Renders the Rename picker with Input / Loading / Preview phases.
/// This is the LSP symbol rename, distinct from the filesystem rename overlay.
fn show_rename_picker(state: &mut VsrAppState, ctx: &Context) {
    let p = state.palette.clone();
    let Some(picker) = state.rename_picker.clone() else {
        return;
    };

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        state.rename_picker = None;
        return;
    }

    let mut request_rename: Option<String> = None;
    let mut apply_rename = false;
    let mut cancel = false;

    palette_window(ctx, &p, "rename_picker", 480.0, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Rename Symbol").size(13.0).strong().color(p.foreground));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("×").clicked() {
                    cancel = true;
                }
            });
        });
        ui.add_space(6.0);

        match picker.phase {
            RenamePickerPhase::Input => {
                ui.label(RichText::new("Enter new name:").size(12.0).color(p.muted_fg));
                ui.add_space(4.0);
                if let Some(rp) = state.rename_picker.as_mut() {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut rp.new_name)
                            .hint_text("New symbol name…")
                            .desired_width(f32::INFINITY),
                    );
                    if state.overlay_focus_requested {
                        resp.request_focus();
                        state.overlay_focus_requested = false;
                    }
                }
                if ctx.input(|i| i.key_pressed(Key::Enter)) {
                    let name = state.rename_picker.as_ref().unwrap().new_name.clone();
                    if !name.trim().is_empty() {
                        request_rename = Some(name);
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Rename").clicked() {
                        let name = state.rename_picker.as_ref().unwrap().new_name.clone();
                        if !name.trim().is_empty() {
                            request_rename = Some(name);
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
                if let Some(err) = &picker.error {
                    ui.add_space(4.0);
                    ui.colored_label(p.error_fg, err);
                }
            }
            RenamePickerPhase::Loading => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(
                        RichText::new(format!(
                            "Computing rename preview for '{}'…",
                            picker.new_name
                        ))
                        .size(12.0)
                        .color(p.muted_fg),
                    );
                });
            }
            RenamePickerPhase::Preview => {
                ui.label(
                    RichText::new(format!("Preview rename to '{}':", picker.new_name))
                        .size(12.0)
                        .strong()
                        .color(p.foreground),
                );
                ui.add_space(4.0);
                if let Some(edit) = &picker.edit {
                    ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                        for doc in &edit.documents {
                            let file_name = doc
                                .path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| doc.path.display().to_string());
                            ui.label(
                                RichText::new(format!("  {file_name}:"))
                                    .size(11.5)
                                    .monospace()
                                    .color(p.accent),
                            );
                            for edit_item in &doc.edits {
                                let old_text = doc
                                    .original_text
                                    .chars()
                                    .skip(edit_item.range.start.character)
                                    .take(
                                        edit_item
                                            .range
                                            .end
                                            .character
                                            .saturating_sub(edit_item.range.start.character),
                                    )
                                    .collect::<String>();
                                ui.label(
                                    RichText::new(format!(
                                        "    line {}: replace '{}' with '{}'",
                                        edit_item.range.start.line + 1,
                                        old_text,
                                        edit_item.new_text
                                    ))
                                    .size(10.5)
                                    .monospace()
                                    .color(p.muted_fg),
                                );
                            }
                        }
                    });
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Apply Rename").clicked() {
                        apply_rename = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
                if let Some(err) = &picker.error {
                    ui.add_space(4.0);
                    ui.colored_label(p.error_fg, err);
                }
            }
        }
    });

    if cancel {
        state.rename_picker = None;
        return;
    }
    if let Some(name) = request_rename {
        state.request_rename(name);
        return;
    }
    if apply_rename {
        match state.apply_rename() {
            Ok(()) => {
                state.toast(NotificationLevel::Info, "Rename applied");
            }
            Err(err) => {
                state.toast(NotificationLevel::Error, format!("Rename failed: {err}"));
            }
        }
    }
}

/// Renders the Code Action picker with visible command-only actions.
fn show_code_action_picker(state: &mut VsrAppState, ctx: &Context) {
    let p = state.palette.clone();
    let Some(picker) = state.code_action_picker.clone() else {
        return;
    };

    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        state.code_action_picker = None;
        return;
    }

    let mut selected_idx = 0usize;
    let mut apply_idx: Option<usize> = None;

    // Keyboard navigation
    if !picker.loading && !picker.actions.is_empty() {
        if ctx.input(|i| i.key_pressed(Key::ArrowDown)) {
            selected_idx = (selected_idx + 1) % picker.actions.len();
        }
        if ctx.input(|i| i.key_pressed(Key::ArrowUp)) {
            selected_idx = (selected_idx + picker.actions.len() - 1) % picker.actions.len();
        }
        if ctx.input(|i| i.key_pressed(Key::Enter)) {
            apply_idx = Some(selected_idx);
        }
    }

    palette_window(ctx, &p, "code_action_picker", 600.0, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Code Actions").size(13.0).strong().color(p.foreground));
            if picker.loading {
                ui.spinner();
                ui.label(RichText::new("Loading…").size(11.0).color(p.muted_fg));
            } else {
                ui.label(
                    RichText::new(format!("{} action(s)", picker.actions.len()))
                        .size(11.0)
                        .color(p.muted_fg),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("×").clicked() {
                    state.code_action_picker = None;
                }
            });
        });
        ui.add_space(6.0);

        if let Some(err) = &picker.error {
            ui.colored_label(p.error_fg, err);
            ui.add_space(4.0);
        }

        if picker.loading {
            ui.label(
                RichText::new("Requesting code actions from language server…")
                    .size(12.0)
                    .color(p.muted_fg),
            );
        } else if picker.actions.is_empty() {
            ui.label(RichText::new("No code actions available.").size(12.0).color(p.muted_fg));
        } else {
            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (idx, action) in picker.actions.iter().enumerate() {
                    let selected = idx == selected_idx;
                    let mut badges = String::new();
                    if action.is_preferred {
                        badges.push_str(" [preferred]");
                    }
                    if let Some(kind) = &action.kind {
                        badges.push_str(&format!(" [{kind}]"));
                    }
                    if action.edit.is_none() && action.command.is_some() {
                        badges.push_str(" [command]");
                    }
                    if let Some(err) = &action.error {
                        badges.push_str(&format!(" [error: {err}]"));
                    }
                    let label = format!("{}{}", action.title, badges);
                    let row = ui.horizontal(|ui| {
                        ui.selectable_label(selected, RichText::new(&label).size(12.5))
                    });
                    if row.inner.clicked() {
                        apply_idx = Some(idx);
                    }
                }
            });
        }
    });

    if let Some(idx) = apply_idx {
        match state.apply_code_action(idx) {
            Ok(CodeActionOutcome::Applied) => {
                state.code_action_picker = None;
                state.toast(NotificationLevel::Info, "Code action applied");
            }
            Ok(CodeActionOutcome::CommandOnly(cmd)) => {
                // Command-only actions surface the command JSON to the user
                state.code_action_picker = None;
                let cmd_str =
                    serde_json::to_string_pretty(&cmd).unwrap_or_else(|_| format!("{cmd:?}"));
                state.toast(
                    NotificationLevel::Info,
                    format!("Command-only action (no edit): {cmd_str}"),
                );
            }
            Ok(CodeActionOutcome::AppliedAndCommand(cmd)) => {
                state.code_action_picker = None;
                let cmd_str =
                    serde_json::to_string_pretty(&cmd).unwrap_or_else(|_| format!("{cmd:?}"));
                state.toast(
                    NotificationLevel::Info,
                    format!("Code action applied; command: {cmd_str}"),
                );
            }
            Err(err) => {
                state.toast(NotificationLevel::Error, format!("Code action failed: {err}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vsr_core::{Position, Range};
    use vsr_lsp::LspDocumentSymbol;

    #[test]
    fn symbol_kind_label_maps_known_kinds() {
        assert_eq!(symbol_kind_label(12), "Function");
        assert_eq!(symbol_kind_label(13), "Variable");
        assert_eq!(symbol_kind_label(5), "Class");
        assert_eq!(symbol_kind_label(6), "Method");
        assert_eq!(symbol_kind_label(999), "Symbol");
    }

    #[test]
    fn flatten_symbols_produces_depth_first_list() {
        let child = LspDocumentSymbol {
            name: "child_fn".to_owned(),
            detail: None,
            kind: 12,
            range: Range::new(Position::new(1, 0), Position::new(1, 10)),
            selection_range: Range::new(Position::new(1, 3), Position::new(1, 11)),
            children: Vec::new(),
        };
        let parent = LspDocumentSymbol {
            name: "parent_fn".to_owned(),
            detail: Some("fn parent()".to_owned()),
            kind: 12,
            range: Range::new(Position::new(0, 0), Position::new(2, 1)),
            selection_range: Range::new(Position::new(0, 3), Position::new(0, 12)),
            children: vec![child],
        };
        let mut flat = Vec::new();
        flatten_symbols(&[parent], 0, &mut flat);
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[0].0, 0); // depth 0
        assert_eq!(flat[0].1.name, "parent_fn");
        assert_eq!(flat[1].0, 1); // depth 1
        assert_eq!(flat[1].1.name, "child_fn");
    }

    #[test]
    fn uri_display_name_extracts_file_name() {
        let name = uri_display_name("file:///home/user/project/src/main.rs");
        assert_eq!(name, "main.rs");
    }

    #[test]
    fn uri_display_name_handles_invalid_uri() {
        let name = uri_display_name("not-a-file-uri");
        assert_eq!(name, "not-a-file-uri");
    }
}
