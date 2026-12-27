use egui::{Align2, FontId, Key, TextEdit};
use vsr_lsp::{ExtensionSource, InstalledExtension};

use super::{
    controls, explorer_button, header_bar, icons, section_header, vec2, RichText, ScrollArea,
    Sense, Ui, VsrAppState,
};
use crate::theme::ThemePalette;

pub(super) fn show_extensions(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    ui.spacing_mut().item_spacing.y = 0.0;
    if ui.button("Browse Marketplace...").clicked() {
        crate::actions::open_overlay(state, crate::state::Overlay::Marketplace);
    }
    let mut refresh = false;
    let mut focus = false;
    header_bar(ui, &p, "EXTENSIONS", |ui| {
        let more = explorer_button(ui, &p, '\u{ea7c}', "More Actions…");
        controls::popup(ui, &more, |ui| {
            if ui
                .selectable_label(
                    state.include_vscode_extensions,
                    "Inspect ~/.vscode/extensions (read-only)",
                )
                .clicked()
            {
                state.include_vscode_extensions = !state.include_vscode_extensions;
                refresh = true;
            }
            if ui.button("Install from Folder...").clicked() {
                crate::install::pick(state);
            }
            if ui.button("Run Local Node Extension...").clicked() {
                crate::host::pick(state);
            }
            if ui.button("Focus Search").clicked() {
                focus = true;
            }
        });
        if explorer_button(ui, &p, '\u{eabf}', "Clear Extensions Search").clicked() {
            state.extensions_query.clear();
            focus = true;
        }
        refresh |= explorer_button(ui, &p, '\u{eb37}', "Refresh Extensions").clicked();
    });
    if refresh {
        state.refresh_extensions();
        if state
            .extensions_selected_id
            .as_ref()
            .is_some_and(|id| state.extensions.get(id).is_none())
        {
            state.extensions_selected_id = None;
        }
    }

    ui.add_space(5.0);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 26.0));
    let field = rect.shrink2(vec2(12.0, 0.0));
    ui.painter().rect_filled(field, 3, p.input_bg);
    let search = ui.put(
        field,
        TextEdit::singleline(&mut state.extensions_query)
            .hint_text(RichText::new("Search Local Extensions").size(13.0).color(p.muted_fg))
            .frame(false)
            .vertical_align(egui::Align::Center)
            .margin(egui::Margin::symmetric(6, 0))
            .font(FontId::proportional(13.0))
            .text_color(p.input_fg)
            .desired_width(field.width()),
    );
    if focus {
        search.request_focus();
    }
    if search.has_focus() {
        controls::take_keyboard(state);
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            state.extensions_query.clear();
        }
    }
    controls::focus_border(ui, &p, field, search.has_focus());
    ui.add_space(10.0);

    let matches = state.extensions.search(&state.extensions_query);
    let id = ui.id().with("installed_extensions");
    let mut expanded = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(true);
    let (header, toggle) = section_header(ui, &p, "INSTALLED", expanded, 0.0, true);
    if toggle {
        expanded = !expanded;
        ui.data_mut(|d| d.insert_temp(id, expanded));
    }
    controls::count_badge(ui, &p, header, matches.len());
    if !expanded {
        return;
    }
    if matches.is_empty() {
        let text = if state.extensions_query.trim().is_empty() {
            "No local extensions found."
        } else {
            "No matching extensions."
        };
        super::panel_message(ui, text);
        return;
    }

    let selection_id = ui.id().with("selected_extension_source");
    let mut source = ui.data(|d| d.get_temp::<ExtensionSource>(selection_id));
    if refresh {
        source = None;
    }
    let mut manifest = None;
    let mut launch = None;
    let mut list = ScrollArea::vertical().auto_shrink([false, false]);
    if search.changed() || refresh {
        list = list.vertical_scroll_offset(0.0);
    }
    list.show(ui, |ui| {
        for ext in matches {
            let selected = state.extensions_selected_id.as_deref() == Some(&ext.id)
                && source.is_none_or(|value| value == ext.source);
            if selected {
                source = Some(ext.source);
            }
            let card = extension_row(ui, &p, ext, selected);
            if card.clicked() {
                state.extensions_selected_id = (!selected).then(|| ext.id.clone());
                source = Some(ext.source);
            }
            card.context_menu(|ui| {
                if ext.source == ExtensionSource::VsRustium
                    && ext.manifest.extra.contains_key("main")
                    && ui.button("Run Extension...").clicked()
                {
                    launch = Some(ext.path.clone());
                    ui.close_menu();
                }
                if ui.button("Copy Extension ID").clicked() {
                    ui.ctx().copy_text(ext.id.clone());
                    ui.close_menu();
                }
                if ui.button("Copy Extension Path").clicked() {
                    ui.ctx().copy_text(ext.path.display().to_string());
                    ui.close_menu();
                }
                if ext.source == ExtensionSource::VsRustium && ui.button("Open Manifest").clicked()
                {
                    manifest = Some(ext.path.join("package.json"));
                    ui.close_menu();
                }
            });
            if state.extensions_selected_id.as_deref() == Some(&ext.id)
                && source == Some(ext.source)
            {
                details(ui, &p, ext);
            }
        }
    });
    if let Some(source) = source {
        ui.data_mut(|d| d.insert_temp(selection_id, source));
    }
    if let Some(path) = launch {
        crate::host::run_folder(state, &path);
    }
    if let Some(path) = manifest {
        state.open_file(&path);
    }
}

fn extension_row(
    ui: &mut Ui,
    p: &ThemePalette,
    ext: &InstalledExtension,
    selected: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 70.0), Sense::click());
    let (background, foreground, secondary) = if selected {
        (p.list_active_selection_bg, p.list_active_selection_fg, p.list_active_selection_fg)
    } else {
        (
            if response.hovered() { p.list_hover_bg } else { p.side_bar_bg },
            p.side_bar_fg,
            p.muted_fg,
        )
    };
    ui.painter().rect_filled(rect, 0, background);
    icons::codicon(ui.painter(), rect.left_center() + vec2(30.0, 0.0), '\u{eae6}', 34.0, secondary);
    let text = rect.with_min_x(rect.left() + 57.0).with_max_x(rect.right() - 10.0);
    let painter = ui.painter_at(text);
    for (offset, line, color, size) in [
        (16.0, ext.manifest.title(), foreground, 14.0),
        (35.0, ext.manifest.description.as_str(), foreground, 12.0),
        (54.0, ext.manifest.publisher.as_str(), secondary, 12.0),
    ] {
        painter.text(
            text.left_top() + vec2(0.0, offset),
            Align2::LEFT_CENTER,
            line,
            FontId::proportional(size),
            color,
        );
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("{} {}\n{}", ext.id, ext.manifest.version, ext.manifest.description))
}

fn details(ui: &mut Ui, p: &ThemePalette, ext: &InstalledExtension) {
    let source = match ext.source {
        ExtensionSource::VsRustium => "VSRustium",
        ExtensionSource::VsCodeReadOnly => "VS Code (read-only)",
    };
    let c = &ext.manifest.contributes;
    let contributions = [
        ("Themes", c.themes.len()),
        ("Languages", c.languages.len()),
        ("Commands", c.commands.len()),
        ("Grammars", c.grammars.len()),
        ("Snippets", c.snippets.len()),
        ("Keybindings", c.keybindings.len()),
    ];
    egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 6)).show(ui, |ui| {
        ui.label(
            RichText::new(format!("{}  {}", ext.id, ext.manifest.version))
                .size(12.0)
                .color(p.side_bar_fg),
        );
        ui.label(RichText::new(source).size(12.0).color(p.muted_fg))
            .on_hover_text(ext.path.display().to_string());
        for (name, count) in contributions {
            if count > 0 {
                ui.label(
                    RichText::new(format!("{name} ({count})")).size(12.0).color(p.side_bar_fg),
                );
            }
        }
    });
}
