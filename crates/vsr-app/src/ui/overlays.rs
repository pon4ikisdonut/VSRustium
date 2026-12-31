//! Floating overlays: Command Palette, Quick Open, Theme Picker, Go To Line, About, FS modals,
//! and LSP pickers (References, Document Symbols, Rename, Code Actions).

mod definition;
mod lens;
mod quick_input;
mod symbols;

use egui::{Align2, Context, CornerRadius, Key, RichText, ScrollArea, Stroke, Ui};
use vsr_core::NotificationLevel;

use crate::state::{CodeActionOutcome, Overlay, RenamePickerPhase, VsrAppState};
use crate::ui::review::text as review_text;

pub(crate) fn cancel_theme_preview(state: &mut VsrAppState) {
    if let Some(original) = state.theme_before_preview.take() {
        state.palette = crate::theme::ThemePalette::for_settings(&original, &state.settings);
        state.theme = original;
    }
}

/// Renders whichever overlay is currently open.
pub fn show(state: &mut VsrAppState, ctx: &Context) {
    if !matches!(state.overlay, Overlay::QuickOpen | Overlay::QuickOpenFolder(_)) {
        state.file_ranking.clear();
    }
    if state.overlay != Overlay::Notebook {
        crate::notebook::dismiss(ctx);
    }
    if state.overlay != Overlay::Containers {
        crate::containers::dismiss(ctx);
    }
    if !matches!(state.overlay, Overlay::CompareSaved { .. }) {
        crate::compare_saved::dismiss(ctx);
    }
    if state.overlay != Overlay::StashDiff {
        crate::git_roots::stash::inspect::dismiss(ctx);
    }
    if state.overlay != Overlay::ThemePicker {
        cancel_theme_preview(state);
    }
    if state.overlay != Overlay::None {
        state.lens_picker = None;
        state.workspace_symbols = None;
    }
    if state.overlay == Overlay::ConfirmWorkspace {
        crate::multi::guard::show(state, ctx);
        return;
    }
    // LSP pickers take priority over the generic overlay system
    if state.lens_picker.is_some() {
        lens::show(state, ctx);
        return;
    }
    if state.workspace_symbols.is_some() {
        symbols::show(state, ctx);
        return;
    }
    if state.definition_picker.is_some() {
        definition::show(state, ctx);
        return;
    }
    if state.references_picker.is_some() {
        show_references_picker(state, ctx);
        return;
    }
    if state.document_symbol_picker.is_some() {
        quick_input::show(state, ctx);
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

    if !matches!(
        overlay,
        Overlay::Containers
            | Overlay::Profiles
            | Overlay::Testing
            | Overlay::ExtensionTrust
            | Overlay::ExtensionQuickPick
            | Overlay::Marketplace
            | Overlay::Notebook
            | Overlay::RemoteSsh
            | Overlay::Tasks
            | Overlay::MergeEditor
            | Overlay::CompareSaved { .. }
            | Overlay::StashDiff
            | Overlay::CreateBranch
            | Overlay::RenameTerminal(_)
            | Overlay::ConfirmKillTerminal { .. }
    ) && ctx.input(|i| i.key_pressed(Key::Escape))
    {
        cancel_theme_preview(state);
        quick_input::release_focus(ctx);
        state.file_ranking.clear();
        state.overlay = Overlay::None;
        if let Overlay::RenameEntry { path } | Overlay::RenameWorkspaceFolder { path } = overlay {
            end_entry_rename(state, ctx, &path, &path);
        }
        return;
    }

    match overlay {
        Overlay::None | Overlay::ConfirmWorkspace => {}
        Overlay::MarkdownPreview => crate::preview::show(state, ctx),
        Overlay::Marketplace => crate::marketplace::show(state, ctx),
        Overlay::Testing => crate::testing::show(state, ctx),
        Overlay::ExtensionTrust => crate::host::review::show(state, ctx),
        Overlay::ExtensionQuickPick => crate::host::picker::show(state, ctx),
        Overlay::Containers => crate::containers::show(state, ctx),
        Overlay::LanguageTrust { generation } => {
            crate::lsp_host::trust::show(state, ctx, generation)
        }
        Overlay::Profiles => crate::profiles::show(state, ctx),
        Overlay::Notebook => crate::notebook::show(state, ctx),
        Overlay::RemoteSsh => crate::remote::show(state, ctx),
        Overlay::MergeEditor => crate::merge::show(state, ctx),
        Overlay::CreateBranch => crate::git_roots::branch::show(state, ctx),
        Overlay::RenameTerminal(id) => super::panel::terminal_actions::show_rename(state, ctx, id),
        Overlay::ConfirmKillTerminal { id, title, active } => {
            super::panel::terminal_actions::show_kill(state, ctx, id, &title, active);
        }
        Overlay::LocalHistory => crate::history::show(state, ctx),
        Overlay::CompareSaved { tab_id } => crate::compare_saved::show(state, ctx, tab_id),
        Overlay::StashDiff => crate::git_roots::stash::inspect::show(state, ctx),
        Overlay::Tasks => {
            crate::tasks::show(state, ctx);
            if !crate::tasks::is_open(ctx) {
                state.overlay = Overlay::None;
            }
        }
        Overlay::CommandPalette
        | Overlay::QuickOpen
        | Overlay::QuickOpenRoots(_)
        | Overlay::QuickOpenFolder(_)
        | Overlay::RecentFolders
        | Overlay::ThemePicker
        | Overlay::IconThemePicker
        | Overlay::BranchPicker
        | Overlay::SwitchTerminal(_)
        | Overlay::GoToLine => quick_input::show(state, ctx),
        Overlay::About => show_about(state, ctx),
        Overlay::CreateEntry { parent_dir, is_dir } => {
            show_create_entry(state, ctx, &parent_dir, is_dir);
        }
        Overlay::RenameEntry { path } => show_rename_entry(state, ctx, &path, false),
        Overlay::RenameWorkspaceFolder { path } => show_rename_entry(state, ctx, &path, true),
        Overlay::ConfirmDelete { path, is_dir } => {
            show_confirm_delete(state, ctx, &path, is_dir);
        }
        Overlay::ConfirmCloseTab { tab_id, remaining, .. } => {
            show_confirm_close_tab(state, ctx, tab_id, remaining);
        }
        Overlay::ConfirmAmend { root, message } => {
            let repo = &state.git.current;
            if repo.root.as_ref() != Some(&root)
                || !repo.amend
                || repo.commit_message.trim() != message.as_deref().unwrap_or_default()
            {
                state.overlay = Overlay::None;
                state.toast(
                    NotificationLevel::Warning,
                    "Git selection changed. Review the commit again.",
                );
                return;
            }
            let prompt = format!(
                "Amend the last commit in {}? This rewrites the current commit and changes its ID.",
                root.display()
            );
            if let Some(confirmed) = super::sidebar::confirmation_modal(
                ctx,
                egui::Id::new("confirm_amend"),
                &state.palette,
                "Amend",
                &prompt,
            ) {
                state.overlay = Overlay::None;
                if confirmed {
                    crate::actions::spawn_git_op(state, crate::actions::GitOp::Amend(message));
                }
            }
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
        let name = state.overlay_query.clone();
        state.overlay = Overlay::None;
        if name.is_empty() {
            return;
        }
        match state.create_explorer_entry(parent_dir, &name, is_dir) {
            Ok(target) => {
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

#[derive(Clone, PartialEq)]
struct RenameSource {
    workspace: Option<std::path::PathBuf>,
    path: std::path::PathBuf,
    directory: bool,
}

fn rename_source(state: &VsrAppState, path: &std::path::Path, label: bool) -> Option<RenameSource> {
    let node = state.file_tree.as_ref()?.find_node(path)?;
    // A changed workspace may turn a former child folder into a root.
    if state.roots().contains(&node.path) != label {
        return None;
    }
    Some(RenameSource {
        workspace: state.workspace_id().cloned(),
        path: node.path.clone(),
        directory: node.is_dir,
    })
}

fn rename_field() -> egui::Id {
    egui::Id::new("rename-entry-name")
}

fn end_entry_rename(
    state: &mut VsrAppState,
    ctx: &Context,
    from: &std::path::Path,
    to: &std::path::Path,
) {
    ctx.memory_mut(|m| m.surrender_focus(rename_field()));
    ctx.data_mut(|d| {
        d.remove::<RenameSource>(rename_field());
        d.remove::<usize>(rename_field());
    });
    super::sidebar::finish_rename(state, ctx, from, to);
}

fn show_rename_entry(
    state: &mut VsrAppState,
    ctx: &Context,
    path: &std::path::Path,
    workspace_label: bool,
) {
    let p = state.palette.clone();
    let mut rename = false;
    let mut cancel = false;

    // Capture the source and populate the draft once, even if the first
    // layout pass cannot focus the field yet.
    if std::mem::take(&mut state.overlay_focus_requested) {
        let Some(source) = rename_source(state, path, workspace_label) else {
            state.overlay = Overlay::None;
            end_entry_rename(state, ctx, path, path);
            state.toast(NotificationLevel::Warning, "The Explorer entry changed. Select it again.");
            return;
        };
        if workspace_label {
            if let Some((_, name)) = state.folders.iter().find(|(folder, _)| folder == path) {
                state.overlay_query.clone_from(name);
            }
        } else if let Some(name) = path.file_name() {
            state.overlay_query = name.to_string_lossy().into_owned();
        }
        let name = state.overlay_query.as_str();
        let selected = if source.directory || workspace_label {
            name
        } else {
            path.file_stem().and_then(|stem| stem.to_str()).unwrap_or(name)
        };
        ctx.data_mut(|d| {
            d.insert_temp(rename_field(), source);
            d.insert_temp(rename_field(), selected.chars().count());
        });
    }

    palette_window(ctx, &p, "rename_entry", 380.0, |ui| {
        let title = if workspace_label { "Rename Workspace Folder" } else { "Rename" };
        ui.label(RichText::new(title).size(12.5).strong());
        if workspace_label {
            ui.weak("Only the label changes. Use Save Workspace to keep it.");
            ui.weak("Update named folder references in tasks and launch configurations manually.");
        }
        // A disabled sizing pass can surrender focus. Set the selection
        // before TextEdit processes the first interactive batch, including a
        // possible Enter following the new name.
        if ui.is_enabled() && !ui.is_sizing_pass() {
            if let Some(end) = ui.data_mut(|d| d.remove_temp::<usize>(rename_field())) {
                use egui::text::{CCursor, CCursorRange};
                let mut field = egui::text_edit::TextEditState::default();
                field
                    .cursor
                    .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(end))));
                field.store(ctx, rename_field());
                ui.memory_mut(|m| m.request_focus(rename_field()));
            }
            rename = ui.memory(|m| m.has_focus(rename_field()))
                && ui.input_mut(|i| {
                    !i.events.iter().any(|e| matches!(e, egui::Event::Ime(_)))
                        && i.consume_key(egui::Modifiers::NONE, Key::Enter)
                });
        } else {
            ctx.request_repaint();
        }
        ui.add(
            egui::TextEdit::singleline(&mut state.overlay_query)
                .id(rename_field())
                .desired_width(f32::INFINITY),
        );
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
        end_entry_rename(state, ctx, path, path);
        return;
    }
    if rename {
        let new_name = std::mem::take(&mut state.overlay_query);
        state.overlay = Overlay::None;
        let source = ctx.data(|d| d.get_temp::<RenameSource>(rename_field()));
        let mut destination = path.to_owned();
        if source.is_none() || source != rename_source(state, path, workspace_label) {
            state.toast(NotificationLevel::Warning, "The Explorer entry changed. Select it again.");
        } else if workspace_label {
            if let Err(err) = state.rename_workspace_folder(path, &new_name) {
                state.toast(NotificationLevel::Error, err.to_string());
            }
        } else {
            match state.rename_explorer_entry(path, &new_name) {
                Ok(()) => {
                    destination.set_file_name(&new_name);
                    state.toast(NotificationLevel::Info, "Renamed");
                }
                Err(err) => state.toast(NotificationLevel::Error, format!("Rename failed: {err}")),
            }
        }
        end_entry_rename(state, ctx, path, &destination);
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
        ui.label(RichText::new(review_text(&path.to_string_lossy())).size(11.5).color(p.muted_fg));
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
        match state.delete_explorer_entry(path, is_dir) {
            Ok(()) => {
                state.spawn_git_status();
                state.toast(NotificationLevel::Info, "Deleted");
            }
            Err(err) => {
                state.toast(NotificationLevel::Error, format!("Delete failed: {err}"));
            }
        }
    }
}

// Keep the parent visible for identically named editors, even when a long
// common prefix would otherwise occupy the entire label. Never use the
// displayed (escaped and possibly shortened) text as a Save As destination.
fn review_document(ui: &mut Ui, tab: &crate::state::EditorTab, color: egui::Color32) {
    let path = tab.file_path();
    let full = path.map_or_else(|| tab.title(), |p| p.to_string_lossy().into_owned());
    let full = review_text(&full);
    let tail = path.and_then(|p| p.strip_prefix(p.parent()?.parent()?).ok());
    let short = tail.filter(|_| {
        full.len() > 512
            || ui
                .painter()
                .layout_no_wrap(full.to_string(), egui::FontId::proportional(11.5), color)
                .size()
                .x
                > ui.available_width()
    });
    let label = match short {
        Some(path) => {
            format!("…{}{}", std::path::MAIN_SEPARATOR, review_text(&path.to_string_lossy()))
        }
        None => full.to_string(),
    };
    ui.add(egui::Label::new(RichText::new(label).size(11.5).color(color)).truncate()).on_hover_ui(
        |ui| {
            ui.set_max_width((ui.ctx().screen_rect().width() - 48.).clamp(120., 520.));
            ui.add(egui::Label::new(full.as_ref()).wrap());
        },
    );
}

fn show_confirm_close_tab(
    state: &mut VsrAppState,
    ctx: &Context,
    tab_id: u64,
    remaining: Vec<u64>,
) {
    let p = state.palette.clone();
    let tab = state.tabs.iter().find(|t| t.id == tab_id);
    let title = tab.map_or_else(|| "Untitled".to_owned(), |t| t.title());

    enum Decision {
        None,
        Save,
        DontSave,
        Cancel,
    }
    let mut decision = Decision::None;

    let width = (ctx.screen_rect().width() - 40.).clamp(180., 420.);
    palette_window(ctx, &p, "confirm_close_tab", width, |ui| {
        ui.set_width(width);
        ScrollArea::vertical()
            .id_salt(("close-title", tab_id))
            .max_height((ctx.screen_rect().height() * 0.25).clamp(40., 100.))
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "Do you want to save the changes you made to {}?",
                            review_text(&title)
                        ))
                        .size(13.0)
                        .strong()
                        .color(p.foreground),
                    )
                    .wrap(),
                );
            });
        if let Some(tab) = tab.filter(|t| t.file_path().is_some()) {
            review_document(ui, tab, p.muted_fg);
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new("Your changes will be lost if you don't save them.")
                .size(11.5)
                .color(p.muted_fg),
        );
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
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
            if save_before_close(state, tab_id, choose_destination) {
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

fn choose_destination(title: &str) -> Option<std::path::PathBuf> {
    rfd::FileDialog::new().set_file_name(title).save_file()
}

fn save_before_close(
    state: &mut VsrAppState,
    id: u64,
    choose: impl FnOnce(&str) -> Option<std::path::PathBuf>,
) -> bool {
    let Some(tab) = state.tabs.iter().find(|t| t.id == id) else {
        return false;
    };
    if tab.file_path().is_some() {
        return state.save_tab(id);
    }
    let Some(dest) = choose(&tab.title()) else {
        return false;
    };
    if dest.file_name().is_none() {
        state.toast(NotificationLevel::Error, "Choose a file name to save this document.");
        return false;
    }
    // A second Save As must not overwrite an earlier tab in this batch.
    let canonical = dest.canonicalize().ok();
    if state.tabs.iter().filter_map(|tab| tab.file_path()).any(|path| {
        path == dest
            || canonical
                .as_ref()
                .is_some_and(|target| path.canonicalize().ok().as_ref() == Some(target))
    }) {
        state.toast(
            NotificationLevel::Error,
            "That file is already open. Choose a different destination.",
        );
        return false;
    }
    state.save_tab_as(id, dest)
}

/// Save All has the same destination and conflict rules whether the window
/// stays open or closes. Cancellation stops the batch. Unsaved tabs stay dirty.
pub(crate) fn save_all(state: &mut VsrAppState) -> bool {
    save_all_with(state, choose_destination)
}

fn save_all_with(
    state: &mut VsrAppState,
    mut choose: impl FnMut(&str) -> Option<std::path::PathBuf>,
) -> bool {
    let ids: Vec<_> = state.tabs.iter().filter(|tab| tab.is_dirty()).map(|tab| tab.id).collect();
    ids.into_iter().all(|id| save_before_close(state, id, &mut choose)) && !state.has_dirty_tabs()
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

    let width = (ctx.screen_rect().width() - 40.).clamp(180., 420.);
    palette_window(ctx, &p, "confirm_quit", width, |ui| {
        ui.set_width(width);
        ui.label(
            RichText::new(format!("You have {dirty_count} unsaved file(s). Save before quitting?"))
                .size(13.0)
                .strong()
                .color(p.foreground),
        );
        ScrollArea::vertical().max_height(ctx.screen_rect().height() * 0.32).show(ui, |ui| {
            for tab in state.tabs.iter().filter(|tab| tab.is_dirty()) {
                review_document(ui, tab, p.muted_fg);
            }
        });
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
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
            if save_all(state) && !crate::multi::guard::intercept_quit(state, ctx, false) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        Decision::DontSave => {
            state.overlay = Overlay::None;
            if !crate::multi::guard::intercept_quit(state, ctx, true) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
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

// Only retain the most recent request per picker, so new requests start at the top.
fn picker_selection(ctx: &Context, kind: &str, request_id: u64, len: usize) -> (usize, bool) {
    let id = egui::Id::new(("lsp_selection", kind));
    let previous =
        ctx.data(|d| d.get_temp::<(u64, usize)>(id)).filter(|(request, _)| *request == request_id);
    let old = previous.map_or(0, |(_, index)| index);
    let index = quick_input::navigation(ctx, 14)(old, len);
    ctx.data_mut(|d| d.insert_temp(id, (request_id, index)));
    (index, previous.is_none() || index != old)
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

    let (selected_idx, moved) =
        picker_selection(ctx, "locations", picker.request_id, picker.locations.len());
    let mut jump_to = (!picker.loading
        && !picker.locations.is_empty()
        && ctx.input(|i| i.key_pressed(Key::Enter)))
    .then(|| picker.locations[selected_idx].clone());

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
                    let label = format!("{}:{}", file_name, loc.range.start.line.saturating_add(1));
                    let detail = format!(
                        "  line {}, col {}",
                        loc.range.start.line.saturating_add(1),
                        loc.range.start.character.saturating_add(1)
                    );
                    let row = ui.horizontal(|ui| {
                        let resp = ui.selectable_label(
                            selected,
                            RichText::new(&label).size(12.5).monospace(),
                        );
                        ui.label(RichText::new(&detail).size(11.0).color(p.muted_fg));
                        resp
                    });
                    if selected && moved {
                        row.response.scroll_to_me(None);
                    }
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
fn flatten_symbols<'a>(
    symbols: &'a [vsr_lsp::LspDocumentSymbol],
    depth: usize,
    out: &mut Vec<(usize, &'a vsr_lsp::LspDocumentSymbol)>,
) {
    // Keep both traversal memory and the picker size independent of server input.
    let mut stack = vec![symbols.iter()];
    while let Some(level) = stack.last_mut() {
        let Some(symbol) = level.next() else {
            stack.pop();
            continue;
        };
        if out.len() >= 10_000 {
            break;
        }
        out.push((depth.saturating_add(stack.len() - 1), symbol));
        if stack.len() < 64 && !symbol.children.is_empty() {
            stack.push(symbol.children.iter());
        }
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
    let Some(picker) = state.rename_picker.as_mut() else {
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
                {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut picker.new_name)
                            .hint_text("New symbol name…")
                            .desired_width(f32::INFINITY),
                    );
                    if state.overlay_focus_requested {
                        resp.request_focus();
                        state.overlay_focus_requested = false;
                    }
                }
                if ctx.input(|i| i.key_pressed(Key::Enter)) {
                    let name = picker.new_name.clone();
                    if !name.trim().is_empty() {
                        request_rename = Some(name);
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Rename").clicked() {
                        let name = picker.new_name.clone();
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
                            review_text(&picker.new_name)
                        ))
                        .size(12.0)
                        .color(p.muted_fg),
                    );
                });
            }
            RenamePickerPhase::Preview => {
                ui.label(
                    RichText::new(format!(
                        "Preview rename to '{}':",
                        review_text(&picker.new_name)
                    ))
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
                                RichText::new(format!("  {}:", review_text(&file_name)))
                                    .size(11.5)
                                    .monospace()
                                    .color(p.accent),
                            );
                            for (edit_item, old_text) in doc.preview_edits() {
                                ui.label(
                                    RichText::new(format!(
                                        "    line {}: replace '{}' with '{}'",
                                        edit_item.range.start.line.saturating_add(1),
                                        review_text(old_text),
                                        review_text(&edit_item.new_text)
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
                    ui.colored_label(p.error_fg, review_text(err).into_owned());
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

    let (selected_idx, moved) =
        picker_selection(ctx, "actions", picker.request_id, picker.actions.len());
    let mut apply_idx =
        (!picker.loading && !picker.actions.is_empty() && ctx.input(|i| i.key_pressed(Key::Enter)))
            .then_some(selected_idx);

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
                    if selected && moved {
                        row.response.scroll_to_me(None);
                    }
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
pub(crate) mod tests {
    use super::*;
    use vsr_core::{Position, Range};
    use vsr_lsp::LspDocumentSymbol;

    /// Read the actual confirmation and click a visible control in a narrow window.
    pub(crate) fn click_confirmation(
        state: &mut VsrAppState,
        ctx: &Context,
        height: f32,
        buttons: &[&str],
        target: &str,
    ) -> String {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300., height));
        let mut frame = |events| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            ctx.run(input, |ctx| show(state, ctx))
        };
        let _ = frame(vec![]);
        let _ = frame(vec![]);
        let output = frame(vec![]);
        let labels = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => {
                    Some((t.galley.text(), t.visual_bounding_rect().center(), s.clip_rect))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let visible = |name: &str| {
            let (_, pos, clip) = labels
                .iter()
                .find(|(text, _, _)| *text == name)
                .unwrap_or_else(|| panic!("missing control {name}: {labels:?}"));
            assert!(screen.contains(*pos) && clip.contains(*pos), "clipped control {name}");
            *pos
        };
        for name in buttons {
            visible(name);
        }
        let pos = visible(target);
        let _ = frame(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            let _ = frame(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        labels.into_iter().map(|(text, _, _)| text).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn close_review_distinguishes_same_names_and_saves_only_the_confirmed_raw_path(
    ) -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        ctx.style_mut(|style| style.animation_time = 0.);
        let base = root.join("long-shared-prefix-".repeat(4));
        let name = "雪\u{202e}.txt";
        let first = base.join("one\u{2067}").join(name);
        let second = base.join("two\u{061c}").join(name);
        for path in [&first, &second] {
            std::fs::create_dir_all(path.parent().expect("directory"))?;
            std::fs::write(path, "disk")?;
            state.open_file(path).expect("editor");
            state.active_doc_mut().expect("editor").insert_text("draft ");
        }
        let selected = state.active_tab;
        state.overlay = Overlay::ConfirmQuit;
        let quit =
            click_confirmation(&mut state, &ctx, 300., &["Save All", "Don't Save"], "Cancel");
        assert!(quit.contains(r"one\u{2067}") && quit.contains(r"two\u{61c}"), "{quit}");
        assert_eq!(state.overlay, Overlay::None);
        assert_eq!(state.active_tab, selected);
        state.close_unpinned_tabs();
        let buttons = ["Save", "Don't Save", "Cancel"];
        let save = click_confirmation(&mut state, &ctx, 300., &buttons, "Save");
        assert!(save.contains(r"one\u{2067}") && !save.contains("two"), "{save}");
        assert_eq!(std::fs::read_to_string(&first)?, "draft disk");
        assert_eq!(state.active_tab, selected);
        let cancel = click_confirmation(&mut state, &ctx, 300., &buttons, "Cancel");
        assert!(cancel.contains(r"two\u{61c}") && !cancel.contains("one"), "{cancel}");
        for shown in [&quit, &save, &cancel] {
            assert!(shown.contains(r"雪\u{202e}.txt"), "{shown}");
            assert!(!shown.contains(['\u{202e}', '\u{2067}', '\u{061c}']));
            assert!(!shown.contains("long-shared-prefix"));
        }
        assert_eq!(state.active_tab, selected);
        assert!(state.active_doc().expect("editor").is_dirty());
        assert_eq!(std::fs::read_to_string(&second)?, "disk");
        state.close_unpinned_tabs();
        click_confirmation(&mut state, &ctx, 300., &buttons, "Don't Save");
        assert_eq!(state.overlay, Overlay::None);
        assert!(!state.has_dirty_tabs());
        assert_eq!(std::fs::read_to_string(second)?, "disk");
        Ok(())
    }

    #[test]
    fn close_review_preserves_the_original_suggested_save_as_name() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let mut state = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        ctx.style_mut(|style| style.animation_time = 0.);
        let id = state.new_untitled_tab();
        let name = "Черновик\n\u{202e}.txt";
        let doc = state.active_doc_mut().expect("draft");
        doc.untitled_name = name.into();
        doc.insert_text("original");
        state.request_close_tab(id);
        let shown = click_confirmation(&mut state, &ctx, 300., &["Save", "Don't Save"], "Cancel");
        assert!(shown.contains(r"Черновик\u{a}\u{202e}.txt") && !shown.contains('\u{202e}'));
        let dest = root.join("雪\u{200f}.txt");
        assert!(save_before_close(&mut state, id, |suggested| {
            assert_eq!(suggested, name);
            Some(dest.clone())
        }));
        assert_eq!(std::fs::read_to_string(&dest)?, "original");
        assert_eq!(state.active_tab, Some(id));
        Ok(())
    }

    #[test]
    fn review_escapes_paths_and_lsp_edits_without_changing_the_confirmed_operation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let mut state =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        ctx.style_mut(|style| style.animation_time = 0.);
        let labels = |state: &mut VsrAppState| {
            let frame = |state: &mut VsrAppState| {
                ctx.run(egui::RawInput::default(), |ctx| show(state, ctx))
            };
            let _ = frame(state);
            let output = frame(state);
            output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let path = root.join("имя\u{202e}.txt");
        let old = "a\u{2067}b";
        let new = "с\u{200f}д\n雪";
        std::fs::write(&path, old).unwrap();
        state.overlay = Overlay::ConfirmDelete { path: path.clone(), is_dir: false };
        let shown = labels(&mut state);
        assert!(shown.contains(r"имя\u{202e}.txt") && !shown.contains('\u{202e}'), "{shown}");
        assert_eq!(state.overlay, Overlay::ConfirmDelete { path: path.clone(), is_dir: false });
        state.overlay = Overlay::None;

        state.open_file(&path).unwrap();
        let doc = state.active_doc().unwrap();
        let path = doc.path.clone().unwrap();
        let edit =
            vsr_core::TextEdit::new(Range::new(Position::new(0, 0), Position::new(0, 3)), new);
        let changes = [(vsr_lsp::path_to_file_uri(&path), vec![edit])].into();
        let plan = state
            .validate_workspace_edit(
                &vsr_lsp::LspWorkspaceEdit { changes },
                &[(path.clone(), doc.version)].into(),
            )
            .unwrap();
        let name = "λ\u{061c}new";
        state.rename_picker = Some(crate::state::RenamePickerState {
            path: path.clone(),
            document_version: doc.version,
            new_name: name.into(),
            request_id: None,
            phase: RenamePickerPhase::Preview,
            edit: Some(plan),
            error: None,
        });
        let shown = labels(&mut state);
        for expected in [r"λ\u{61c}new", r"имя\u{202e}.txt", r"a\u{2067}b", r"с\u{200f}д\u{a}雪"]
        {
            assert!(shown.contains(expected), "{shown}");
        }
        assert!(!shown.contains(['\u{061c}', '\u{202e}', '\u{2067}', '\u{200f}']));
        assert_eq!(state.rename_picker.as_ref().unwrap().new_name, name);
        assert_eq!(state.active_doc().unwrap().buffer.text(), old);
        state.apply_rename().unwrap();
        assert_eq!(state.active_doc().unwrap().buffer.text(), new);
        assert_eq!(std::fs::read_to_string(path).unwrap(), old);
    }

    #[test]
    fn save_all_handles_mixed_documents_without_closing_or_losing_focus() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let mut state =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
        let first = root.join("named.txt");
        let second = root.join("новый файл.txt");
        std::fs::write(&first, "").unwrap();
        state.open_file(&first).unwrap();
        state.active_doc_mut().unwrap().insert_text("saved once");
        let untitled = state.new_untitled_tab();
        state.active_doc_mut().unwrap().insert_text("черновик");
        let mut prompts = Vec::new();
        assert!(!save_all_with(&mut state, |name| {
            prompts.push(name.to_string());
            Some(std::path::PathBuf::new())
        }));
        assert_eq!(prompts.len(), 1);
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "saved once");
        assert_eq!(state.active_tab, Some(untitled));
        assert!(state.active_doc().unwrap().path.is_none() && state.has_dirty_tabs());
        assert!(save_all_with(&mut state, |_| Some(second.clone())));
        assert!(save_all_with(&mut state, |_| panic!("a clean tab has no prompt")));
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "черновик");
        assert_eq!(state.active_tab, Some(untitled));
        assert!(!state.should_quit && !state.has_dirty_tabs());
        state.active_doc_mut().unwrap().insert_text(" 2");
        crate::actions::execute_command(
            &mut state,
            &egui::Context::default(),
            "workbench.action.files.saveAll",
        );
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "черновик 2");
        assert_eq!(state.tabs.len(), 2);
        assert!(!state.should_quit && !state.has_dirty_tabs());
    }

    #[test]
    fn quit_save_all_preserves_untitled_tabs_on_cancel_error_and_collision() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        state.paths.data_dir = dir.path().join("data");
        for text in ["first", "second"] {
            state.new_untitled_tab();
            state.active_doc_mut().unwrap().paste_text(text);
        }
        let first = dir.path().join("first.txt");
        let second = dir.path().join("second.txt");
        let mut picks = [Some(first.clone()), None].into_iter();
        assert!(!save_all_with(&mut state, |_| picks.next().unwrap()));
        assert!(picks.next().is_none());
        assert!(!save_all_with(&mut state, |_| Some(first.clone())));
        assert!(!save_all_with(&mut state, |_| Some(dir.path().to_owned())));
        assert!(state.has_dirty_tabs());
        assert_eq!(state.tabs.len(), 2);
        assert!(save_all_with(&mut state, |_| Some(second.clone())));
        assert_eq!(std::fs::read_to_string(first).unwrap(), "first");
        assert_eq!(std::fs::read_to_string(second).unwrap(), "second");
        assert!(!state.has_dirty_tabs());
    }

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
        let tree = [parent];
        flatten_symbols(&tree, 0, &mut flat);
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[0].0, 0); // depth 0
        assert_eq!(flat[0].1.name, "parent_fn");
        assert_eq!(flat[1].0, 1); // depth 1
        assert_eq!(flat[1].1.name, "child_fn");
        let mut deep = tree[0].clone();
        for _ in 0..80 {
            deep = LspDocumentSymbol { children: vec![deep], ..tree[0].clone() };
        }
        let nested = [deep];
        let mut limited = Vec::new();
        flatten_symbols(&nested, 0, &mut limited);
        assert_eq!(limited.len(), 64);
        assert_eq!(limited.last().unwrap().0, 63);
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
