//! Floating overlays: Command Palette, Quick Open, Theme Picker, Go To Line, About, FS modals.

use std::path::PathBuf;

use egui::{Align2, Context, CornerRadius, Key, RichText, ScrollArea, Stroke, Ui};
use vsr_config::builtin_themes;
use vsr_core::{builtin_commands, NotificationLevel};

use crate::actions::execute_command;
use crate::state::{Overlay, VsrAppState};

/// Renders whichever overlay is currently open.
pub fn show(state: &mut VsrAppState, ctx: &Context) {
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
        Overlay::ConfirmCloseTab { tab_id } => {
            show_confirm_close_tab(state, ctx, tab_id);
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

    palette_window(ctx, &p, "command_palette", 560.0, |ui| {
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

    palette_window(ctx, &p, "quick_open", 560.0, |ui| {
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

fn show_confirm_close_tab(state: &mut VsrAppState, ctx: &Context, tab_id: u64) {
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
            }
        }
        Decision::DontSave => {
            state.overlay = Overlay::None;
            state.close_tab(tab_id);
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
