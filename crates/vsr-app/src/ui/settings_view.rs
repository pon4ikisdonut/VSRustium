//! Interactive VS Code-style Settings tab (`Ctrl+,`) + raw `settings.json` editor.

use egui::{Color32, RichText, ScrollArea, Stroke, Ui};
use vsr_config::{builtin_themes, AutoSave, LineNumbers, Settings, WordWrap};
use vsr_core::NotificationLevel;

use crate::state::VsrAppState;

/// Renders the interactive Settings UI tab inside the editor area.
pub fn show(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    let mut changed = false;

    egui::Frame::new()
        .fill(p.editor_bg)
        .inner_margin(egui::Margin::symmetric(28, 20))
        .show(ui, |ui| {
            ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_max_width(820.0);

                ui.horizontal(|ui| {
                    ui.heading(RichText::new("Settings").size(22.0).color(p.foreground));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Save settings.json").clicked() {
                            state.persist_settings();
                        }
                        if let Some(vscode_path) = state.vscode_settings_detected.clone() {
                            if ui
                                .button("Import VS Code Settings")
                                .on_hover_text(format!("Read-only import from {}", vscode_path.display()))
                                .clicked()
                            {
                                match Settings::load_from_file(&vscode_path) {
                                    Ok(imported) => {
                                        let theme_name = imported.workbench_color_theme.clone();
                                        state.settings = imported;
                                        state.set_theme(&theme_name);
                                        state.apply_settings_to_open_docs();
                                        state.toast(
                                            NotificationLevel::Info,
                                            "Imported settings from VS Code (unsaved until you click Save)",
                                        );
                                    }
                                    Err(err) => {
                                        state.toast(
                                            NotificationLevel::Error,
                                            format!("Import failed: {err}"),
                                        );
                                    }
                                }
                            }
                        }
                    });
                });

                ui.label(
                    RichText::new(format!("User settings file: {}", state.paths.settings_path().display()))
                        .size(11.5)
                        .color(p.muted_fg),
                );
                ui.add_space(14.0);
                ui.separator();
                ui.add_space(10.0);

                // Workbench section
                ui.label(RichText::new("Workbench").size(15.0).strong().color(p.accent));
                ui.add_space(6.0);

                setting_row(ui, &p, "Workbench: Color Theme", "Specifies the color theme used in the workbench.", |ui| {
                    let current = state.theme.name.clone();
                    egui::ComboBox::from_id_salt("settings_theme")
                        .selected_text(&current)
                        .show_ui(ui, |ui| {
                            for theme in builtin_themes() {
                                if ui.selectable_label(theme.name == current, &theme.name).clicked() {
                                    state.set_theme(&theme.name);
                                    changed = true;
                                }
                            }
                        });
                });

                ui.add_space(12.0);
                ui.label(RichText::new("Text Editor").size(15.0).strong().color(p.accent));
                ui.add_space(6.0);

                setting_row(ui, &p, "Editor: Font Size", "Controls the font size in pixels.", |ui| {
                    if ui
                        .add(egui::Slider::new(&mut state.settings.editor_font_size, 9.0..=32.0).step_by(1.0))
                        .changed()
                    {
                        changed = true;
                    }
                });

                setting_row(ui, &p, "Editor: Tab Size", "The number of spaces a tab is equal to.", |ui| {
                    if ui
                        .add(egui::Slider::new(&mut state.settings.editor_tab_size, 1..=8))
                        .changed()
                    {
                        changed = true;
                    }
                });

                setting_row(ui, &p, "Editor: Insert Spaces", "Insert spaces when pressing Tab.", |ui| {
                    if ui.checkbox(&mut state.settings.editor_insert_spaces, "Enabled").changed() {
                        changed = true;
                    }
                });

                setting_row(ui, &p, "Editor: Word Wrap", "Controls how lines should wrap.", |ui| {
                    egui::ComboBox::from_id_salt("settings_wrap")
                        .selected_text(format!("{:?}", state.settings.editor_word_wrap))
                        .show_ui(ui, |ui| {
                            for opt in [WordWrap::Off, WordWrap::On, WordWrap::WordWrapColumn, WordWrap::Bounded] {
                                if ui
                                    .selectable_value(&mut state.settings.editor_word_wrap, opt, format!("{opt:?}"))
                                    .changed()
                                {
                                    changed = true;
                                }
                            }
                        });
                });

                setting_row(ui, &p, "Editor: Line Numbers", "Controls display of line numbers.", |ui| {
                    egui::ComboBox::from_id_salt("settings_ln")
                        .selected_text(format!("{:?}", state.settings.editor_line_numbers))
                        .show_ui(ui, |ui| {
                            for opt in [LineNumbers::On, LineNumbers::Off, LineNumbers::Relative, LineNumbers::Interval] {
                                if ui
                                    .selectable_value(&mut state.settings.editor_line_numbers, opt, format!("{opt:?}"))
                                    .changed()
                                {
                                    changed = true;
                                }
                            }
                        });
                });

                setting_row(ui, &p, "Editor: Minimap Enabled", "Controls whether the minimap is shown.", |ui| {
                    if ui.checkbox(&mut state.settings.editor_minimap_enabled, "Enabled").changed() {
                        changed = true;
                    }
                });

                setting_row(ui, &p, "Editor: Minimap Max Column", "Maximum column at which the minimap may be shown.", |ui| {
                    if ui
                        .add(egui::DragValue::new(&mut state.settings.editor_minimap_max_column).range(1..=10_000))
                        .changed()
                    {
                        changed = true;
                    }
                });

                setting_row(ui, &p, "Editor: Minimap Scale", "Controls the rendering scale of the minimap.", |ui| {
                    egui::ComboBox::from_id_salt("settings_minimap_scale")
                        .selected_text(state.settings.editor_minimap_scale.to_string())
                        .show_ui(ui, |ui| {
                            for opt in [1u8, 2, 3] {
                                if ui
                                    .selectable_value(
                                        &mut state.settings.editor_minimap_scale,
                                        opt,
                                        opt.to_string(),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                }
                            }
                        });
                });

                setting_row(ui, &p, "Editor: Format On Save", "Format a file on save.", |ui| {
                    if ui.checkbox(&mut state.settings.editor_format_on_save, "Enabled").changed() {
                        changed = true;
                    }
                });

                ui.add_space(12.0);
                ui.label(RichText::new("Files & Terminal").size(15.0).strong().color(p.accent));
                ui.add_space(6.0);

                setting_row(ui, &p, "Files: Auto Save", "Controls auto save of dirty editors.", |ui| {
                    egui::ComboBox::from_id_salt("settings_autosave")
                        .selected_text(format!("{:?}", state.settings.files_auto_save))
                        .show_ui(ui, |ui| {
                            for opt in [AutoSave::Off, AutoSave::AfterDelay, AutoSave::OnFocusChange, AutoSave::OnWindowChange] {
                                if ui
                                    .selectable_value(&mut state.settings.files_auto_save, opt, format!("{opt:?}"))
                                    .changed()
                                {
                                    changed = true;
                                }
                            }
                        });
                });

                setting_row(ui, &p, "Terminal: Integrated Font Size", "Font size in pixels for the integrated terminal.", |ui| {
                    if ui
                        .add(egui::Slider::new(&mut state.settings.terminal_integrated_font_size, 9.0..=28.0).step_by(1.0))
                        .changed()
                    {
                        changed = true;
                    }
                });

                ui.add_space(18.0);
                ui.separator();
                ui.add_space(10.0);

                ui.label(RichText::new("Raw settings.json (JSONC)").size(14.0).strong().color(p.foreground));
                ui.add_space(6.0);

                egui::Frame::new()
                    .fill(p.input_bg)
                    .stroke(Stroke::new(1.0_f32, p.input_border))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut state.raw_settings_draft)
                                .font(egui::TextStyle::Monospace)
                                .desired_rows(12)
                                .desired_width(f32::INFINITY)
                                .frame(false),
                        );
                    });

                if let Some(err) = &state.raw_settings_error {
                    ui.colored_label(Color32::from_rgb(0xF1, 0x4C, 0x4C), err);
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Apply & Save Raw JSON").clicked() {
                        match Settings::from_jsonc(&state.raw_settings_draft) {
                            Ok(parsed) => {
                                let theme_name = parsed.workbench_color_theme.clone();
                                state.settings = parsed;
                                state.set_theme(&theme_name);
                                state.raw_settings_error = None;
                                state.persist_settings();
                            }
                            Err(err) => {
                                state.raw_settings_error = Some(format!("JSONC error: {err}"));
                            }
                        }
                    }
                    if ui.button("Reset to Defaults").clicked() {
                        state.settings = Settings::default();
                        state.set_theme("Default Dark Modern");
                        state.apply_settings_to_open_docs();
                        state.raw_settings_draft = state
                            .settings
                            .to_json_pretty()
                            .unwrap_or_else(|_| "{}".to_owned());
                    }
                });
            });
        });

    if changed {
        state.apply_settings_to_open_docs();
        state.raw_settings_draft =
            state.settings.to_json_pretty().unwrap_or_else(|_| state.raw_settings_draft.clone());
    }
}

fn setting_row(
    ui: &mut Ui,
    p: &crate::theme::ThemePalette,
    title: &str,
    description: &str,
    control: impl FnOnce(&mut Ui),
) {
    ui.add_space(4.0);
    ui.label(RichText::new(title).size(13.0).strong().color(p.foreground));
    ui.label(RichText::new(description).size(11.5).color(p.muted_fg));
    ui.add_space(2.0);
    control(ui);
    ui.add_space(6.0);
}
