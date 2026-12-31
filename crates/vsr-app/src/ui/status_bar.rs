//! Compact, width-aware status items and per-editor pickers.

use egui::{pos2, vec2, Align2, Color32, FontId, Rect, Response, Sense, Ui};
use vsr_core::{LanguageId, LineEnding, LspServerState};
use vsr_editor::EncodingInfo;

use crate::actions::execute_command;
use crate::state::{PanelTab, VsrAppState};
use crate::ui::icons;

fn item(ui: &mut Ui, icon: Option<char>, text: &str, color: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(text.into(), FontId::proportional(12.), color);
    let gap = if icon.is_some() && !text.is_empty() { 4. } else { 0. };
    let width = 12. + galley.size().x.ceil() + if icon.is_some() { 14. + gap } else { 0. };
    let (r, resp) = ui.allocate_exact_size(vec2(width, 22.), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(r, 0, color.gamma_multiply(0.13));
    }
    let mut x = r.left() + 6.;
    if let Some(icon) = icon {
        icons::codicon(ui.painter(), pos2(x + 7., r.center().y), icon, 14., color);
        x += 14. + gap;
    }
    ui.painter().galley(pos2(x, r.center().y - galley.size().y / 2.), galley, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn picker(ui: &Ui, response: Response, title: &str, contents: impl FnOnce(&mut Ui)) {
    let id = response.id.with(title);
    if response.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    egui::popup_above_or_below_widget(
        ui,
        id,
        &response.on_hover_text(title),
        egui::AboveOrBelow::Above,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_width(220.);
            ui.label(egui::RichText::new(title).size(12.).strong());
            ui.separator();
            egui::ScrollArea::vertical().max_height(310.).show(ui, contents);
        },
    );
}

fn change_language(state: &mut VsrAppState, language: LanguageId) {
    let Some(active) = state.active_tab else { return };
    let Some(tab) = state.tabs.iter_mut().find(|tab| tab.id == active) else { return };
    let crate::state::TabContent::Editor(doc) = &mut tab.content else { return };
    if doc.language == language {
        return;
    }
    let old = doc.language;
    doc.language = language;
    doc.diagnostics.clear();
    if let Some(path) = &doc.path {
        state.lsp_host.did_close(path, old);
        state.lsp_host.ensure_for(path, language);
        state.lsp_host.open_document(doc);
    }
    state.highlighter.remove_document(doc.id);
    state.invalidate_snippet_session();
    state.signature_help = None;
    state.completion_popup = Default::default();
    state.hover_popup = None;
}

fn editor_items(ui: &mut Ui, state: &mut VsrAppState, fg: Color32) {
    let Some(doc) = state.active_doc() else { return };
    let language = doc.language;
    let position = doc.cursor_position();
    let selections: usize = doc.cursors.iter().map(|c| c.len_chars()).sum();
    let mut location = format!("Ln {}, Col {}", position.line + 1, position.character + 1);
    if doc.cursors.len() > 1 {
        location = format!("{} selections", doc.cursors.len());
    }
    if selections > 0 {
        location.push_str(&format!(" ({selections} selected)"));
    }
    let encoding = doc.encoding;
    let ending = doc.line_ending();
    let indent = if doc.insert_spaces { "Spaces" } else { "Tab Size" };
    let indent = format!("{indent}: {}", doc.tab_size);
    let width = ui.available_width();
    let label = item(ui, Some('\u{eac4}'), language.display_name(), fg);
    picker(ui, label, "Select Language Mode", |ui| {
        for &lang in crate::theme::ALL_LANGUAGES {
            if ui.selectable_label(lang == language, lang.display_name()).clicked() {
                change_language(state, lang);
            }
        }
    });
    if width > 395. {
        let eol = item(ui, None, ending.label(), fg);
        picker(ui, eol, "Select End of Line Sequence", |ui| {
            for mode in [LineEnding::Lf, LineEnding::Crlf] {
                if ui.selectable_label(mode == ending, mode.label()).clicked() {
                    if let Some(doc) = state.active_doc_mut() {
                        doc.set_line_ending(mode);
                    }
                }
            }
        });
        let enc = item(ui, None, encoding.label(), fg);
        picker(ui, enc, "Select Encoding for Saving", |ui| {
            for mode in [EncodingInfo::Utf8, EncodingInfo::Utf8Bom] {
                if ui.selectable_label(mode == encoding, mode.label()).clicked() {
                    if let Some(doc) = state.active_doc_mut() {
                        doc.encoding = mode;
                    }
                }
            }
        });
    }
    if width > 480. {
        let tab = item(ui, None, &indent, fg);
        picker(ui, tab, "Select Indentation", |ui| {
            if let Some(doc) = state.active_doc_mut() {
                ui.selectable_value(&mut doc.insert_spaces, true, "Indent Using Spaces");
                ui.selectable_value(&mut doc.insert_spaces, false, "Indent Using Tabs");
                ui.separator();
                for n in 1..=8 {
                    ui.selectable_value(&mut doc.tab_size, n, format!("Tab Size: {n}"));
                }
            }
        });
    }
    if ui.available_width() > 120.
        && item(ui, None, &location, fg).on_hover_text("Go to Line/Column (Ctrl+G)").clicked()
    {
        execute_command(state, ui.ctx(), "workbench.action.gotoLine");
    }
}

/// Keep the entire height available for status items at either density.
pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let inset = crate::app::surface::inset(state, ui.ctx());
    let p = &state.palette;
    let fg = p.status_bar_fg;
    let bg =
        if state.workspace_root.is_some() { p.status_bar_bg } else { p.status_bar_no_folder_bg };
    let height = if inset { crate::app::surface::STATUS } else { 22. };
    let (_, bar) = ui.allocate_space(vec2(ui.available_width(), height));
    ui.painter().rect_filled(bar, 0, bg);
    if !inset {
        ui.painter().hline(
            bar.x_range(),
            bar.top() + 0.5,
            egui::Stroke::new(1.0_f32, p.status_bar_border),
        );
    }
    let local = Rect::from_min_size(
        bar.min + vec2(if inset { 8. } else { 0. }, 0.),
        vec2(34., bar.height()),
    );
    let left_start = pos2(local.right() + 3., bar.top());
    let local_resp = ui.interact(local, ui.id().with("workspace"), Sense::click());
    if inset {
        if local_resp.hovered() {
            ui.painter().rect_filled(local.shrink(3.), 4, p.list_hover_bg);
        }
    } else {
        ui.painter().rect_filled(
            local,
            0,
            if local_resp.hovered() { p.focus_border } else { p.accent },
        );
    }
    icons::codicon(
        ui.painter(),
        local.center(),
        '\u{eb3a}',
        16.,
        if inset { fg } else { p.accent_foreground },
    );
    picker(ui, local_resp, "Workspace", |ui| {
        if ui.button("Open Folder…").clicked() {
            execute_command(state, ui.ctx(), "workbench.action.files.openFolder");
        }
        let mut open = None;
        for folder in state.recent_workspaces.entries().iter().take(10) {
            if ui
                .selectable_label(
                    state.workspace_id() == Some(&folder.path),
                    crate::ui::review::text(&folder.name).as_ref(),
                )
                .on_hover_text(crate::ui::review::text(&folder.path.to_string_lossy()).into_owned())
                .clicked()
            {
                open = Some(folder.path.clone());
            }
        }
        if let Some(folder) = open {
            crate::multi::guard::open(state, ui.ctx(), folder);
        }
    });
    let mut left = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("left")
            .max_rect(Rect::from_min_max(left_start, bar.max))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    left.spacing_mut().item_spacing.x = 0.;
    if state.git.current.root.is_some() {
        let branch = state.git.current.snapshot.status.branch.as_deref().unwrap_or("HEAD");
        let mut label = crate::ui::review::visible(branch, 24);
        if !state.git.current.snapshot.status.is_clean() {
            label.push('*');
        }
        let response = item(&mut left, Some('\u{ea68}'), &label, fg)
            .on_hover_text(format!("{}\nSwitch Branch…", crate::ui::review::text(branch)));
        if response.clicked() {
            execute_command(state, ui.ctx(), "git.checkout");
        }
        response.context_menu(|ui| {
            if ui.button("Show Source Control").clicked() {
                execute_command(state, ui.ctx(), "workbench.view.scm");
                ui.close_menu();
            }
        });
        let git = &state.git.current.snapshot.status;
        let counts = if git.ahead + git.behind > 0 {
            format!("{}↓ {}↑", git.behind, git.ahead)
        } else {
            String::new()
        };
        if item(&mut left, Some('\u{ea77}'), &counts, fg)
            .on_hover_text("Refresh Source Control")
            .clicked()
        {
            state.spawn_git_status();
        }
    }
    let (errors, warnings) = state.total_diagnostics();
    let err = item(&mut left, Some('\u{ea87}'), &errors.to_string(), fg)
        .on_hover_text("Show Problems (Ctrl+Shift+M)");
    let warn = item(&mut left, Some('\u{ea6c}'), &warnings.to_string(), fg)
        .on_hover_text("Show Problems (Ctrl+Shift+M)");
    if err.clicked() || warn.clicked() {
        execute_command(state, ui.ctx(), "workbench.actions.view.problems");
    }
    if crate::lsp_host::trust::needs_review(state) {
        let label = if left.available_width() > 380. { "LSP off" } else { "" };
        if item(&mut left, Some('\u{ea75}'), label, fg)
            .on_hover_text("Local language servers are off. Manage Language Server Trust…")
            .clicked()
        {
            execute_command(state, ui.ctx(), "workbench.action.languageServerTrust");
        }
    } else if let Some(server) = state.active_doc().and_then(|d| state.server_for_document(d)) {
        let tooltip = match server {
            LspServerState::Running { server_name } => Some(server_name.as_str()),
            LspServerState::Starting => Some("Starting language server…"),
            LspServerState::Failed { error } => Some(error.as_str()),
            _ => None,
        };
        if let Some(tip) = tooltip {
            let busy = matches!(server, LspServerState::Running { .. })
                && state
                    .active_doc()
                    .and_then(|d| state.lsp_host.document_client(d.path.as_deref()?, d.language))
                    .is_some_and(|client| client.has_background_work());
            let label = if busy && left.available_width() > 425. { "Working…" } else { "" };
            if item(&mut left, Some('\u{eba2}'), label, fg)
                .on_hover_ui(|ui| {
                    ui.label(tip);
                    if busy {
                        ui.label("The language server is loading the project. Results may be incomplete.");
                    }
                })
                .clicked() {
                state.panel_visible = true;
                state.active_panel_tab = PanelTab::Output;
                state.host.output.select(None);
            }
        }
    }
    let mut right = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("right")
            .max_rect(Rect::from_min_max(
                pos2(left.cursor().left() + 4., bar.top()),
                bar.max - vec2(if inset { 12. } else { 5. }, 0.),
            ))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    right.spacing_mut().item_spacing.x = 0.;
    let bell = item(
        &mut right,
        Some(if state.status_toast.is_some() { '\u{eb9a}' } else { '\u{eaa2}' }),
        "",
        fg,
    );
    picker(&right, bell, "Notifications", |ui| {
        let logs = state.log_buffer.snapshot();
        let mut messages = logs.iter().rev().filter(|l| l.target == "notify").take(20).peekable();
        if messages.peek().is_none() {
            ui.label("No new notifications");
        }
        for entry in messages {
            ui.label(egui::RichText::new(&entry.timestamp).weak().small());
            ui.label(&entry.message);
            ui.separator();
        }
        if ui.button("Show Output").clicked() {
            state.panel_visible = true;
            state.active_panel_tab = PanelTab::Output;
            state.host.output.select(None);
        }
    });
    editor_items(&mut right, state, fg);
    if let Some(toast) = &state.status_toast {
        let rect = Rect::from_min_max(left.cursor().left_top(), right.cursor().right_bottom());
        if rect.width() > 20. {
            ui.painter_at(rect).text(
                rect.left_center(),
                Align2::LEFT_CENTER,
                &toast.message,
                FontId::proportional(12.),
                fg,
            );
        }
        ui.ctx().request_repaint_after(
            toast.expires_at.saturating_duration_since(std::time::Instant::now()),
        );
    }
}
