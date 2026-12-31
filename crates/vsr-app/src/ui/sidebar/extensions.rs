mod recommendations;

use egui::{Align2, FontId, Key, TextEdit};
use std::sync::{Arc, OnceLock};
use vsr_lsp::{ExtensionSource, InstalledExtension};

use super::{
    controls, explorer_button, header_bar, icons, section_header, vec2, RichText, ScrollArea,
    Sense, Ui, VsrAppState,
};
use crate::{
    host::{on_language, on_workspace, trees::activation},
    install::dependencies::{Declarations, Report, Snapshot, Status},
    install::workspace::{disabled_label, Scope},
    marketplace::{self, Action},
    theme::ThemePalette,
};

pub(super) fn show_extensions(state: &mut VsrAppState, ui: &mut Ui) {
    let p = state.palette.clone();
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut refresh = false;
    let mut focus = false;
    header_bar(ui, &p, "Extensions", |ui| {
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
                crate::install::pick(state, ui.ctx());
            }
            if ui.button("Run Local Node Extension...").clicked() {
                crate::host::pick(state);
            }
            if state.host.trees.count() > 0 && ui.button("Show Extension Views").clicked() {
                state.active_view = crate::state::ActivityView::ExtensionViews;
                state.host.trees.open_sole();
            }
            if ui.button("Focus Search").clicked() {
                focus = true;
            }
            if ui.button("Show Recommended Extensions").clicked() {
                state.extensions_query = "@recommended".to_owned();
                focus = true;
            }
            if ui.button("Review Workspace Recommendations").clicked() {
                state.extensions_query = "@recommended:workspace".to_owned();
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

    if marketplace::busy(ui.ctx()) {
        ui.horizontal(|ui| {
            ui.add_space(12.);
            ui.spinner();
            ui.weak("Working on extensions…");
        });
    }

    ui.add_space(5.0);
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), 26.0));
    let field = rect.shrink2(vec2(12.0, 0.0));
    ui.painter().rect_filled(field, 3, p.input_bg);
    let search = ui.put(
        field,
        TextEdit::singleline(&mut state.extensions_query)
            .hint_text(RichText::new("Search Extensions").size(13.0).color(p.muted_fg))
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
    marketplace::dependency::back(state, ui);
    let jump = ui
        .data_mut(|d| d.remove_temp::<bool>(egui::Id::new("jump_to_extension")))
        .unwrap_or_default();
    let changed = search.changed() || focus || refresh || jump;
    search.on_hover_text("Filter extensions with @recommended, @installed, @enabled, @disabled or @id:publisher.name.\nUse @recommended:workspace to review recommendation conflicts.");
    ui.add_space(6.);
    egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 0)).show(ui, |ui| {
        let label = RichText::new("Browse Marketplace…").color(p.accent_foreground).size(13.);
        if ui
            .add_sized([ui.available_width(), 24.], egui::Button::new(label).fill(p.accent))
            .clicked()
        {
            crate::actions::open_overlay(state, crate::state::Overlay::Marketplace);
        }
    });
    ui.add_space(8.);

    let mut list = ScrollArea::vertical().auto_shrink([false, false]);
    if changed {
        list = list.vertical_scroll_offset(0.0);
    }
    list.show(ui, |ui| {
        let query = state.extensions_query.trim().to_ascii_lowercase();
        let only = recommendations::only(&query);
        if !only {
            installed(state, ui, &p, refresh);
        }
        if let Some(id) = recommendations::show(state, ui, &query, refresh) {
            marketplace::lookup(state, ui.ctx(), &id);
        }
    });
}

fn installed(state: &mut VsrAppState, ui: &mut Ui, p: &ThemePalette, refresh: bool) {
    let matches = state.extensions.search(&state.extensions_query);
    let id = ui.id().with("installed_extensions");
    let mut expanded = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(true);
    let (header, toggle) = section_header(ui, p, "INSTALLED", expanded, 40.0, true);
    if toggle {
        expanded = !expanded;
        ui.data_mut(|d| d.insert_temp(id, expanded));
    }
    controls::count_badge(ui, p, header, matches.len());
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

    let selection_id = egui::Id::new("selected_extension_source");
    let mut source = ui.data(|d| d.get_temp::<ExtensionSource>(selection_id));
    if refresh {
        source = None;
    }
    let mut manifest = None;
    let mut launch = None;
    let languages = on_language::offers(state);
    let markers = on_workspace::offers(state);
    let marker_location = on_workspace::location(state);
    let mut check_marker = None;
    let views = activation::offers(state);
    let mut open_view = None;
    let mut activate = None;
    let mut manage = None;
    let mut navigation = None;
    let mut selected_id = state.extensions_selected_id.clone();
    ui.scope(|ui| {
        for ext in matches {
            let owned = crate::install::managed(&state.paths.data_dir, ext);
            let selected = selected_id.as_deref() == Some(&ext.id)
                && source.is_none_or(|value| value == ext.source);
            if selected {
                source = Some(ext.source);
            }
            let card = extension_row(ui, p, ext, selected, disabled_label(&state.extensions, ext));
            if card.clicked() {
                selected_id = (!selected).then(|| ext.id.clone());
                source = Some(ext.source);
            }
            card.context_menu(|ui| {
                if ext.source == ExtensionSource::VsRustium
                    && state.extensions.is_enabled(ext)
                    && ext.manifest.extra.contains_key("main")
                    && ui.button("Run Extension...").clicked()
                {
                    launch = Some(ext.path.clone());
                    ui.close_menu();
                }
                if owned {
                    if let Some(action) = management_buttons(state, ui, ext) {
                        manage = Some((ext.clone(), action));
                        ui.close_menu();
                    }
                    ui.separator();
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
            if let Some(offer) = languages.get(ext.path.as_path()).filter(|_| owned) {
                let ready = !on_language::busy(state) && !marketplace::busy(ui.ctx());
                let label = format!("Activate for {}…", offer.language);
                egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 3)).show(ui, |ui| {
                    if ui.add_enabled(ready, egui::Button::new(label))
                        .on_disabled_hover_text("Wait for the current extension operation to finish.")
                        .on_hover_text(format!(
                            "Review onLanguage:{} for {}\n{}\nRuns local Node.js with your permissions only after approval.",
                            offer.language.as_str(), ext.id, offer.file.display()
                        ))
                        .clicked()
                    {
                        activate = Some((ext.id.clone(), offer.language));
                    }
                });
            }
            if let Some(files) = markers.get(ext.path.as_path()).filter(|_| owned) {
                let ready = !on_language::busy(state) && !marketplace::busy(ui.ctx());
                egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 3)).show(ui, |ui| {
                    if let Some((label, path)) = &marker_location {
                        ui.add(egui::Label::new(RichText::new(label).weak()).truncate())
                            .on_hover_text(format!("{label}\n{path}\nOpen a file in another folder to change this selection."));
                    }
                    for &file in files {
                        if ui.add_enabled(ready, egui::Button::new(format!("Check {file}…")).wrap())
                            .on_hover_text(format!(
                                "Check workspaceContains:{file} for {}. If the file exists, review activation before running Node.js.{}", ext.id,
                                marker_location.as_ref().map(|(_, path)| format!("\n{path}")).unwrap_or_default()
                            ))
                            .on_disabled_hover_text("Wait for the current extension operation to finish.")
                            .clicked() {
                            check_marker = Some((ext.id.clone(), file.to_owned()));
                        }
                    }
                });
            }
            if let Some(offers) = views.get(ext.path.as_path()).filter(|_| owned) {
                let ready = !on_language::busy(state) && !marketplace::busy(ui.ctx());
                egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 3)).show(ui, |ui| {
                    for offer in offers {
                        let label = format!("Open Tree · {}…", offer.name);
                        if ui.add_enabled(ready, egui::Button::new(label).wrap())
                            .on_hover_text(format!(
                                "Review onView:{} for {}\nOpens an extension tree in Extension Views. Runs local Node.js with your permissions only after approval.",
                                offer.id, ext.id
                            ))
                            .on_disabled_hover_text("Wait for the current extension operation to finish.")
                            .clicked()
                        {
                            open_view = Some((ext.id.clone(), offer.id.to_owned()));
                        }
                    }
                });
            }
            if selected_id.as_deref() == Some(&ext.id) && source == Some(ext.source) {
                let (action, link) = details(state, ui, p, ext, owned, refresh);
                navigation = link;
                if let Some(action) = action {
                    manage = Some((ext.clone(), action));
                }
            }
        }
    });
    state.extensions_selected_id = selected_id;
    if let Some(source) = source {
        ui.data_mut(|d| d.insert_temp(selection_id, source));
    }
    if let Some(path) = launch {
        crate::host::run_folder(state, &path);
    }
    if let Some((package, language)) = activate {
        on_language::activate(state, &package, language);
    }
    if let Some((package, file)) = check_marker {
        on_workspace::check(state, &package, &file);
    }
    if let Some((package, id)) = open_view {
        activation::activate(state, &package, &id);
    }
    if let Some(path) = manifest {
        state.open_file(&path);
    }
    if let Some((ext, action)) = manage {
        marketplace::manage(state, ui.ctx(), ext, action);
    }
    if let Some(link) = navigation {
        if let Err(error) = link.and_then(|link| link.open(state, ui.ctx())) {
            state.toast(vsr_core::NotificationLevel::Warning, error.to_string());
        }
    }
}

fn extension_row(
    ui: &mut Ui,
    p: &ThemePalette,
    ext: &InstalledExtension,
    selected: bool,
    disabled: Option<&str>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 70.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }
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
    let status = match ext.source {
        ExtensionSource::VsCodeReadOnly => Some("VS Code"),
        ExtensionSource::VsRustium => disabled,
    };
    let mut version = format!("{} · {}", ext.manifest.version, ext.manifest.publisher);
    if let Some(status) = status {
        version = format!("{status} · {version}");
    }
    for (offset, line, color, size) in [
        (16.0, ext.manifest.title(), foreground, 14.0),
        (35.0, ext.manifest.description.as_str(), foreground, 12.0),
        (54.0, version.as_str(), secondary, 12.0),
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

fn management_buttons(
    state: &VsrAppState,
    ui: &mut Ui,
    ext: &InstalledExtension,
) -> Option<Action> {
    let mut action = None;
    ui.add_enabled_ui(!marketplace::busy(ui.ctx()), |ui| {
        if ui.button(if ext.enabled { "Disable" } else { "Enable" })
            .on_hover_text("Change this package for the entire profile. Workspace exclusions still apply.")
            .clicked() {
            action = Some(Action::Toggle);
        }
        let local = state.extensions.workspace_disabled(ext);
        let label = if local { "Enable (Workspace)" } else { "Disable (Workspace)" };
        let target = Scope::target(state);
        let reason = state.extension_scope_error.as_deref().or_else(|| target.err());
        let button = ui.add_enabled(reason.is_none(), egui::Button::new(label));
        if let Some(reason) = reason {
            button.on_disabled_hover_text(reason);
        } else if let Ok(path) = target {
            let help = if local {
                "Remove only this workspace's exclusion. Profile restrictions remain. No code will run."
            } else {
                "Disable here and stop the current host if it uses this package."
            };
            if button.on_hover_text(format!("{help}\n{}", path.display())).clicked() {
                action = Some(Action::ToggleWorkspace);
            }
        }
        if ui.button("Uninstall…").clicked() {
            action = Some(Action::Uninstall);
        }
        if ui
            .button("Check for Updates…")
            .on_hover_text("Send this extension ID to Open VSX to check for a newer version")
            .clicked()
        {
            action = Some(Action::Check);
        }
    });
    action
}

type Navigate = anyhow::Result<marketplace::dependency::Link>;

type Inspection = Arc<OnceLock<Result<Report, String>>>;

fn dependencies(
    state: &VsrAppState,
    ui: &mut Ui,
    ext: &InstalledExtension,
    refresh: bool,
) -> Option<Navigate> {
    if !Declarations::present(&ext.manifest) {
        return None;
    }
    // Reuse the selected package's result only while the same card is visible.
    // A refresh or any completed install, update, toggle or uninstall invalidates it.
    let slot = egui::Id::new("selected_extension_dependencies");
    let key = egui::Id::new((
        &ext.path,
        &ext.id,
        &ext.manifest.version,
        marketplace::registry_revision(ui.ctx()),
        &state.workspace_file,
        &state.workspace_root,
        state.folders.len(),
    ));
    let pass = ui.ctx().cumulative_pass_nr();
    let previous = ui.data(|d| d.get_temp::<(egui::Id, u64, Inspection)>(slot));
    let job = match previous {
        Some((old, seen, job)) if old == key && seen + 1 >= pass && !refresh => job,
        _ => {
            let snapshot =
                Snapshot::capture(&state.paths.data_dir, &state.extensions, &ext.manifest);
            let job = Inspection::default();
            let pending = Arc::downgrade(&job);
            let ctx = ui.ctx().clone();
            state.runtime.spawn_blocking(move || {
                let report = snapshot.resolve().map_err(|error| format!("{error:#}"));
                if let Some(output) = pending.upgrade() {
                    let _ = output.set(report);
                    ctx.request_repaint();
                }
            });
            job
        }
    };
    ui.data_mut(|d| d.insert_temp(slot, (key, pass, job.clone())));
    let report = match job.get() {
        None => {
            ui.weak("Checking dependencies…");
            return None;
        }
        Some(Err(message)) => {
            ui.colored_label(ui.visuals().warn_fg_color, message);
            return None;
        }
        Some(Ok(report)) => report,
    };
    let mut action = None;
    let available = !marketplace::busy(ui.ctx());
    for (title, items, optional) in
        [("Dependencies", &report.required, false), ("Extension Pack", &report.pack, true)]
    {
        if items.is_empty() {
            continue;
        }
        ui.add_space(4.);
        ui.strong(format!("{title} ({})", items.len()));
        if optional {
            ui.weak("Optional · install separately");
        } else if items.iter().any(|item| item.status == Status::Code) {
            ui.weak("The local host runs one extension. Dependency code stays inactive.");
        }
        for item in items {
            let remote = matches!(item.status, Status::Missing | Status::External);
            let width = ui.available_width().max(1.);
            let id = ui.painter().layout(
                item.id.clone(),
                FontId::proportional(13.),
                state.palette.side_bar_fg,
                width,
            );
            let (_, rect) =
                ui.allocate_space(vec2(width, id.size().y + if remote { 62. } else { 48. }));
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let mut row = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt((&ext.path, title, &item.id, remote))
                    .max_rect(rect.shrink2(vec2(0., 3.))),
            );
            row.set_clip_rect(rect.intersect(ui.clip_rect()));
            row.add(egui::Label::new(id));
            let status = match &item.via {
                Some(parent) => format!("{} · via {parent}", item.status.label()),
                None => item.status.label().to_owned(),
            };
            let color = if item.status.available() {
                state.palette.muted_fg
            } else {
                ui.visuals().warn_fg_color
            };
            row.add(egui::Label::new(RichText::new(&status).size(12.).color(color)).truncate())
                .on_hover_text(&status);
            row.add_space(3.);
            if remote {
                row.weak("open-vsx.org");
                if row
                    .add_enabled(available, egui::Button::new("Search Open VSX"))
                    .on_hover_text(format!(
                        "Look up {} on open-vsx.org. Installation requires separate confirmation.",
                        item.id
                    ))
                    .clicked()
                {
                    action = Some(marketplace::dependency::Link::capture(
                        state,
                        ui.ctx(),
                        ext,
                        report,
                        item,
                        optional,
                    ));
                }
            } else if !item.id.eq_ignore_ascii_case(&ext.id)
                && row.button("Show Extension").clicked()
            {
                action = Some(marketplace::dependency::Link::capture(
                    state,
                    ui.ctx(),
                    ext,
                    report,
                    item,
                    optional,
                ));
            }
        }
    }
    action
}

fn details(
    state: &VsrAppState,
    ui: &mut Ui,
    p: &ThemePalette,
    ext: &InstalledExtension,
    owned: bool,
    refresh: bool,
) -> (Option<Action>, Option<Navigate>) {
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
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.label(
                RichText::new(format!("{}  {}", ext.id, ext.manifest.version))
                    .size(12.0)
                    .color(p.side_bar_fg),
            );
            ui.label(RichText::new(source).size(12.0).color(p.muted_fg))
                .on_hover_text(ext.path.display().to_string());
            let mut action = None;
            if owned {
                ui.add_space(4.);
                if let Some(error) = &state.extension_scope_error {
                    ui.colored_label(ui.visuals().warn_fg_color, error);
                } else if let Some(status) = disabled_label(&state.extensions, ext) {
                    ui.weak(status);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.;
                    action = management_buttons(state, ui, ext);
                });
                ui.add_space(4.);
            }
            for (name, count) in contributions {
                if count > 0 {
                    ui.label(
                        RichText::new(format!("{name} ({count})")).size(12.0).color(p.side_bar_fg),
                    );
                }
            }
            (action, dependencies(state, ui, ext, refresh))
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ActivityView, Overlay};
    use egui::{Context, Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use std::{
        fs,
        time::{Duration, Instant},
    };

    fn frame(ctx: &Context, app: &mut VsrAppState, events: Vec<Event>) -> FullOutput {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(840., 540.))),
                events,
                ..RawInput::default()
            },
            |ctx| {
                egui::SidePanel::left("sidebar")
                    .frame(egui::Frame::NONE)
                    .exact_width(206.)
                    .show(ctx, |ui| super::super::show(app, ui));
                if app.overlay == Overlay::Marketplace {
                    marketplace::show(app, ctx);
                } else if app.overlay == Overlay::ExtensionTrust {
                    crate::host::review::show(app, ctx);
                }
            },
        )
    }

    fn click(ctx: &Context, app: &mut VsrAppState, label: &str) {
        frame(ctx, app, vec![]);
        let output = frame(ctx, app, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    let center = t.visual_bounding_rect().center();
                    assert!(s.clip_rect.contains(center), "clipped button {label}");
                    Some(center)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing extension button {label}"));
        frame(ctx, app, vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            frame(
                ctx,
                app,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
    }

    fn wait_for_change(ctx: &Context, app: &mut VsrAppState) {
        let start = Instant::now();
        // Allow the optional live registry request to reach curl's 45 second timeout.
        let timeout = if std::env::var_os("VSRUSTIUM_TEST_OPEN_VSX").is_some() { 50 } else { 8 };
        while marketplace::busy(ctx) {
            assert!(
                start.elapsed() < Duration::from_secs(timeout),
                "extension operation timed out"
            );
            marketplace::poll_background(app, ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn contains(output: &FullOutput, label: &str) -> bool {
        output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == label))
    }

    fn wait_for_text(ctx: &Context, app: &mut VsrAppState, label: &str) -> FullOutput {
        let start = Instant::now();
        loop {
            let output = frame(ctx, app, vec![]);
            if contains(&output, label) {
                return output;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "missing text {label}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn tree_offer_requires_a_review_and_opens_only_the_approved_provider() -> anyhow::Result<()> {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let source = root.join("source");
        fs::create_dir(&source)?;
        fs::write(
            source.join("package.json"),
            serde_json::json!({
                "publisher":"demo","name":"orbit","version":"1.0.0","main":"index.cjs",
                "activationEvents":["onView:demo.orbit"],
                "contributes":{"views":{"explorer":[{"id":"demo.orbit","name":"Orbit"}]}}
            })
            .to_string(),
        )?;
        fs::write(
            source.join("index.cjs"),
            r#"
            const v = require('vscode'), assert = require('node:assert/strict');
            exports.activate = async () => {
                assert.equal(await v.window.activeTextEditor.edit(
                    b => b.insert(new v.Position(0,0),'unapproved')), false);
                v.window.registerTreeDataProvider('unrelated', {
                    getChildren() { assert.fail('wrong provider'); }, getTreeItem() {}
                });
                v.window.registerTreeDataProvider('demo.orbit', {
                    getChildren() {
                        assert.equal(v.window.activeTextEditor, undefined);
                        return ['Saturn'];
                    },
                    getTreeItem(name) { return new v.TreeItem(name); }
                });
            };
        "#,
        )?;
        crate::install::install_folder(&source, &paths.data_dir, None, None)?;
        let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        app.new_untitled_tab();
        app.active_doc_mut().unwrap().insert_text("draft");
        app.active_view = ActivityView::Extensions;
        app.sidebar_visible = true;
        app.refresh_extensions();
        let button = "Open Tree · Orbit…";
        wait_for_text(&ctx, &mut app, button);
        assert!(!on_language::busy(&app) && app.host.owner.is_none());
        let review = |app: &mut VsrAppState| {
            click(&ctx, app, button);
            let start = Instant::now();
            while app.overlay != Overlay::ExtensionTrust {
                crate::host::poll(app, &ctx);
                assert!(start.elapsed() < Duration::from_secs(8), "review missing");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(app.host.owner.is_none() && app.host.trees.count() == 0);
            wait_for_text(&ctx, app, "Trust and Open View");
        };
        review(&mut app);
        click(&ctx, &mut app, "Cancel");
        assert!(app.host.owner.is_none() && !on_language::busy(&app));
        if std::env::var("VSRUSTIUM_TEST_NODE").as_deref() == Ok("1") {
            review(&mut app);
            click(&ctx, &mut app, "Trust and Open View");
            let start = Instant::now();
            loop {
                crate::host::poll(&mut app, &ctx);
                if contains(&frame(&ctx, &mut app, vec![]), "Saturn") {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "missing tree: {:?}",
                    app.status_toast.as_ref().map(|message| &message.message)
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(app.active_view, ActivityView::ExtensionViews);
            assert_eq!(app.host.owner.as_deref(), Some("demo.orbit"));
            assert_eq!(app.host.trees.count(), 2);
            assert_eq!(app.active_doc().unwrap().buffer.text(), "draft");
        }
        Ok(())
    }

    #[test]
    fn workspace_file_check_in_narrow_extensions_panel_is_manual_and_cancellable(
    ) -> anyhow::Result<()> {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let workspace = root.join("project");
        let source = root.join("package");
        fs::create_dir(&workspace)?;
        fs::create_dir(&source)?;
        fs::write(
            source.join("package.json"),
            serde_json::json!({
                "publisher":"demo","name":"marker","version":"1.0.0","main":"index.cjs",
                "activationEvents":["workspaceContains:Cargo.toml","workspaceContains:*.toml"]
            })
            .to_string(),
        )?;
        fs::write(source.join("index.cjs"), "throw Error('must never run')")?;
        crate::install::install_folder(&source, &paths.data_dir, None, None)?;
        let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        app.active_view = ActivityView::Extensions;
        app.sidebar_visible = true;
        app.workspace_root = Some(workspace.clone());
        app.folders.push((workspace.clone(), "Local".into()));
        app.refresh_extensions();
        let label = "Check Cargo.toml…";
        wait_for_text(&ctx, &mut app, label);
        assert!(!on_language::busy(&app));
        fs::write(workspace.join("Cargo.toml"), "[package]")?;
        let output = frame(&ctx, &mut app, vec![]);
        assert!(!contains(&output, "Check *.toml…") && !on_language::busy(&app));
        click(&ctx, &mut app, label);
        let start = Instant::now();
        while app.overlay != Overlay::ExtensionTrust {
            crate::host::poll(&mut app, &ctx);
            assert!(start.elapsed() < Duration::from_secs(8), "review missing");
            std::thread::sleep(Duration::from_millis(5));
        }
        wait_for_text(&ctx, &mut app, "Trust and Activate");
        assert!(app.host.owner.is_none());
        click(&ctx, &mut app, "Cancel");
        assert!(app.host.owner.is_none() && !on_language::busy(&app));

        fs::create_dir(root.join("other"))?;
        let project = root.join("named.code-workspace");
        fs::write(&project, r#"{"folders":[{"path":"other"},{"path":"project","name":"API"}]}"#)?;
        (app.folders, app.saved_folders) = crate::multi::read(&project)?;
        app.workspace_root = Some(app.folders[0].0.clone());
        app.workspace_file = Some(project);
        app.refresh_extensions();
        assert!(!contains(&frame(&ctx, &mut app, vec![]), label));
        app.open_file(&workspace.join("Cargo.toml")).unwrap();
        let output = wait_for_text(&ctx, &mut app, "Folder: API");
        assert!(contains(&output, label) && !on_language::busy(&app));
        click(&ctx, &mut app, label);
        let start = Instant::now();
        while app.overlay != Overlay::ExtensionTrust {
            crate::host::poll(&mut app, &ctx);
            assert!(start.elapsed() < Duration::from_secs(8), "multi-root review missing");
            std::thread::sleep(Duration::from_millis(5));
        }
        wait_for_text(&ctx, &mut app, "Trust and Activate");
        click(&ctx, &mut app, "Cancel");
        assert!(app.host.owner.is_none() && !on_language::busy(&app));
        Ok(())
    }

    #[test]
    fn language_offer_in_a_narrow_sidebar_only_requests_review_after_a_click() -> anyhow::Result<()>
    {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let workspace = root.join("workspace");
        let source = root.join("source");
        fs::create_dir(&workspace)?;
        fs::create_dir(&source)?;
        fs::write(
            source.join("package.json"),
            serde_json::json!({
                "publisher":"demo","name":"language","version":"1.0.0",
                "main":"index.cjs", "activationEvents":["onLanguage:rust"]
            })
            .to_string(),
        )?;
        fs::write(source.join("index.cjs"), "throw Error('must never run')")?;
        crate::install::install_folder(&source, &paths.data_dir, None, None)?;
        let file = workspace.join("main.rs");
        fs::write(&file, "fn main() {}")?;
        let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        app.workspace_root = Some(workspace.clone());
        app.folders.push((workspace, "Workspace".into()));
        app.active_view = ActivityView::Extensions;
        app.extensions_selected_id = Some("demo.language".into());
        app.refresh_extensions();
        let label = "Activate for Rust…";
        assert!(!contains(&frame(&ctx, &mut app, vec![]), label));
        app.open_file(&file).unwrap();
        wait_for_text(&ctx, &mut app, label);
        assert!(!on_language::busy(&app));
        app.active_doc_mut().unwrap().language = vsr_core::LanguageId::Go;
        assert!(!contains(&frame(&ctx, &mut app, vec![]), label));
        app.active_doc_mut().unwrap().language = vsr_core::LanguageId::Rust;
        click(&ctx, &mut app, label);
        assert!(on_language::busy(&app));
        assert!(app.host.owner.is_none() && app.host.commands.is_empty());
        crate::host::before_disable(&mut app, "demo.language");
        assert!(!on_language::busy(&app));
        Ok(())
    }

    #[test]
    fn review_and_follow_package_links_without_installing_or_activating_other_extensions() {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let mut app =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).unwrap();
        app.active_view = ActivityView::Extensions;
        let review = |app: &mut VsrAppState, name: &str, dependencies: &[&str]| {
            let source = root.join(name);
            fs::create_dir(&source).unwrap();
            fs::write(
                source.join("package.json"),
                serde_json::json!({
                    "name":name, "publisher":"demo", "version":"1.0.0",
                    "extensionDependencies":dependencies, "extensionPack":["demo.optional"]
                })
                .to_string(),
            )
            .unwrap();
            marketplace::review_folder(app, &ctx, source);
            wait_for_change(&ctx, app);
        };
        let install = |app: &mut VsrAppState| {
            click(&ctx, app, "Install");
            wait_for_change(&ctx, app);
            click(&ctx, app, "Close");
        };
        let inspect = |app: &mut VsrAppState, status: &str| {
            app.extensions_selected_id = Some("demo.graph".into());
            app.extensions_query = "@id:demo.graph".into();
            let output = wait_for_text(&ctx, app, status);
            assert!(contains(&output, "Dependencies (1)"));
            assert!(contains(&output, "Demo.Tools"));
            assert!(contains(&output, "Extension Pack (1)"));
            assert_eq!(app.overlay, Overlay::None);
            assert!(!marketplace::busy(&ctx));
            output
        };
        review(&mut app, "graph", &["Demo.Tools"]);
        let preview = wait_for_text(&ctx, &mut app, "Required dependencies (1)");
        assert!(contains(&preview, "Demo.Tools"));
        assert!(app.extensions.extensions().is_empty());
        install(&mut app);
        let output = inspect(&mut app, "Missing");
        assert!(contains(&output, "Search Open VSX"));
        assert!(contains(&output, "open-vsx.org"));
        assert_eq!(app.extensions.extensions().len(), 1);
        review(&mut app, "tools", &[]);
        install(&mut app);
        inspect(&mut app, "Installed");
        click(&ctx, &mut app, "Show Extension");
        assert_eq!(app.extensions_query, "@id:demo.tools");
        assert_eq!(app.extensions_selected_id.as_deref(), Some("demo.tools"));
        click(&ctx, &mut app, "Disable");
        wait_for_change(&ctx, &mut app);
        click(&ctx, &mut app, "Back to demo.graph");
        assert_eq!(app.extensions_query, "@id:demo.graph");
        assert_eq!(app.extensions_selected_id.as_deref(), Some("demo.graph"));
        wait_for_text(&ctx, &mut app, "Disabled (Profile)");
        click(&ctx, &mut app, "Show Extension");
        click(&ctx, &mut app, "Enable");
        wait_for_change(&ctx, &mut app);
        click(&ctx, &mut app, "Back to demo.graph");
        wait_for_text(&ctx, &mut app, "Installed");
        click(&ctx, &mut app, "Show Extension");
        click(&ctx, &mut app, "Uninstall…");
        click(&ctx, &mut app, "Uninstall");
        wait_for_change(&ctx, &mut app);
        click(&ctx, &mut app, "Close");
        click(&ctx, &mut app, "Back to demo.graph");
        let output = wait_for_text(&ctx, &mut app, "Missing");
        assert!(!contains(&output, "Show Extension"));
        assert!(app.extensions.local("demo.optional").is_none());
        assert!(app.host.commands.is_empty());
    }

    #[test]
    fn workspace_recommendation_conflicts_are_read_only_in_a_narrow_sidebar() -> anyhow::Result<()>
    {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let mut app = VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths)?;
        app.active_view = ActivityView::Extensions;
        app.extensions = vsr_lsp::ExtensionRegistry::new();
        let workspace = root.join("team.code-workspace");
        let request = r#"{"folders":[{"path":"app","name":"Workspace"}],
            "extensions":{"recommendations":["demo.tools",],}}"#;
        fs::write(&workspace, request)?;
        let folder = root.join("app");
        fs::create_dir_all(folder.join(".vscode"))?;
        let exclusion = folder.join(".vscode/extensions.json");
        let block = r#"{"unwantedRecommendations":["DEMO.tools"]}"#;
        fs::write(&exclusion, block)?;
        app.workspace_file = Some(workspace.clone());
        app.folders = vec![(folder, "Workspace".into())];
        app.extensions_query = "@recommended".into();
        let normal = wait_for_text(&ctx, &mut app, "RECOMMENDED");
        for label in ["CONFLICTS", "demo.tools", "Search Open VSX"] {
            assert!(!contains(&normal, label));
        }
        app.extensions_query = "@recommended:workspace @id:demo.tools".into();
        wait_for_text(&ctx, &mut app, "CONFLICTS");
        click(&ctx, &mut app, "CONFLICTS");
        click(&ctx, &mut app, "demo.tools");
        let details = frame(&ctx, &mut app, vec![]);
        for label in ["Recommended by", "Workspace file", "Excluded by", "Folder · Workspace"] {
            assert!(contains(&details, label), "missing {label}");
        }
        assert!(!contains(&details, "Search Open VSX"));
        assert_eq!(app.overlay, Overlay::None);
        assert!(!marketplace::busy(&ctx));
        assert_eq!(fs::read_to_string(&workspace)?, request);
        assert_eq!(fs::read_to_string(&exclusion)?, block);
        // The current, possibly unsaved folder list wins over folders in the file.
        app.folders.clear();
        let visible = wait_for_text(&ctx, &mut app, "Search Open VSX");
        assert!(contains(&visible, "demo.tools"));
        assert!(!contains(&visible, "Excluded by"));
        assert!(!marketplace::busy(&ctx));
        Ok(())
    }

    #[test]
    fn workspace_recommendations_in_a_narrow_sidebar_stay_local_until_clicked() {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut app = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        app.paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        app.extensions = vsr_lsp::ExtensionRegistry::new();
        app.active_view = ActivityView::Extensions;
        fs::create_dir(root.join(".vscode")).unwrap();
        let path = root.join(".vscode/extensions.json");
        fs::write(&path, r#"{"recommendations":["demo.tools"]}"#).unwrap();
        app.folders = vec![(root.to_path_buf(), "Frontend".into())];
        let output = wait_for_text(&ctx, &mut app, "demo.tools");
        assert!(contains(&output, "INSTALLED"));
        assert!(contains(&output, "From Frontend"));
        click(&ctx, &mut app, "RECOMMENDED");
        assert!(!contains(&frame(&ctx, &mut app, vec![]), "demo.tools"));
        app.extensions_query = "@recommended TOOLS".to_owned();
        let output = wait_for_text(&ctx, &mut app, "demo.tools");
        assert!(!contains(&output, "INSTALLED"));
        fs::write(&path, r#"{"recommendations":["GitHub.github-vscode-theme"]}"#).unwrap();
        app.folders[0].1 = "Backend".into();
        app.extensions_query = "@recommended".to_owned();
        let output = wait_for_text(&ctx, &mut app, "From Backend");
        assert!(!contains(&output, "demo.tools"));
        assert!(contains(&output, "Search Open VSX"));
        assert_eq!(app.overlay, Overlay::None);
        assert!(!marketplace::busy(&ctx));
        if std::env::var_os("VSRUSTIUM_TEST_OPEN_VSX").is_some() {
            click(&ctx, &mut app, "Search Open VSX");
            assert_eq!(app.overlay, Overlay::Marketplace);
            wait_for_change(&ctx, &mut app);
            let result = wait_for_text(&ctx, &mut app, "Install…");
            assert!(contains(&result, "@id:GitHub.github-vscode-theme"));
            click(&ctx, &mut app, "Install…");
            click(&ctx, &mut app, "Cancel");
        }
        assert!(!app.paths.extensions_dir().exists());
        assert!(app.extensions.extensions().is_empty());
    }

    #[test]
    fn workspace_buttons_keep_global_state_and_ignore_completion_after_a_folder_switch(
    ) -> anyhow::Result<()> {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        let a = root.join("a");
        let b = root.join("b");
        let source = root.join("source");
        for folder in [&a, &b, &source] {
            fs::create_dir(folder)?;
        }
        fs::write(
            source.join("package.json"),
            serde_json::json!({
                "publisher":"demo","name":"blue","version":"1.0.0",
                "contributes":{"themes":[{"label":"Demo Blue","path":"theme.json"}]}
            })
            .to_string(),
        )?;
        fs::write(source.join("theme.json"), r##"{"colors":{"editor.background":"#010203"}}"##)?;
        let ext =
            crate::install::install_folder(&source, &paths.data_dir, None, None)?.package.unwrap();
        let mut app =
            VsrAppState::new_with_paths(Some(a.clone()), crate::LogBuffer::default(), paths)?;
        app.active_view = ActivityView::Extensions;
        app.extensions_selected_id = Some(ext.id.clone());
        app.set_theme("Demo Blue");
        app.raw_settings_draft = "unsaved".into();
        click(&ctx, &mut app, "Disable (Workspace)");
        wait_for_change(&ctx, &mut app);
        assert!(app.extensions.workspace_disabled(&ext));
        assert!(app.extensions.local(&ext.id).unwrap().enabled);
        assert_ne!(app.theme.name, "Demo Blue");
        assert_eq!(app.raw_settings_draft, "unsaved");
        wait_for_text(&ctx, &mut app, "Disabled (Workspace)");
        click(&ctx, &mut app, "Disable");
        wait_for_change(&ctx, &mut app);
        wait_for_text(&ctx, &mut app, "Disabled (Profile and Workspace)");
        click(&ctx, &mut app, "Enable (Workspace)");
        wait_for_change(&ctx, &mut app);
        wait_for_text(&ctx, &mut app, "Disabled (Profile)");
        assert!(!app.extensions.workspace_disabled(&ext));
        assert!(app.extensions.all_themes().is_empty());
        click(&ctx, &mut app, "Enable");
        wait_for_change(&ctx, &mut app);
        assert_eq!(app.extensions.all_themes().len(), 1);
        click(&ctx, &mut app, "Disable (Workspace)");
        app.open_folder(&b);
        wait_for_change(&ctx, &mut app);
        assert!(!app.extensions.workspace_disabled(&ext));
        assert!(app.status_toast.as_ref().unwrap().message.contains("previous workspace"));
        app.open_folder(&a);
        assert!(app.extensions.workspace_disabled(&ext));
        app.activate_folders(vec![(a, "A".into()), (b, "B".into())], None);
        marketplace::manage(&mut app, &ctx, ext, Action::ToggleWorkspace);
        assert!(!marketplace::busy(&ctx));
        assert!(app.status_toast.as_ref().unwrap().message.contains("Save this workspace"));
        Ok(())
    }

    #[test]
    fn review_update_in_background_and_uninstall_from_sidebar() {
        let ctx = Context::default();
        crate::fonts::install_fonts(&ctx, None);
        let mut app = VsrAppState::new(None, crate::LogBuffer::default()).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        app.paths = vsr_core::AppPaths::from_root_dirs(
            root.join("config"),
            root.join("data"),
            root.join("cache"),
        );
        app.extensions = vsr_lsp::ExtensionRegistry::new();
        app.active_view = ActivityView::Extensions;
        let source = root.join("тема demo");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("theme.json"), r##"{"colors":{"editor.background":"#010203"}}"##)
            .unwrap();
        let prepare = |version: &str| {
            fs::write(
                source.join("package.json"),
                serde_json::json!({
                    "publisher":"demo","name":"blue","version":version,
                    "contributes":{"themes":[{"label":"Demo Blue","path":"./theme.json"}]}
                })
                .to_string(),
            )
            .unwrap();
        };
        let directory = app.paths.extensions_dir().join("demo.blue");
        prepare("1.0.0");
        marketplace::review_folder(&mut app, &ctx, source.clone());
        wait_for_change(&ctx, &mut app);
        assert!(!directory.exists());
        click(&ctx, &mut app, "Install");
        wait_for_change(&ctx, &mut app);
        assert!(directory.is_dir());
        click(&ctx, &mut app, "Close");
        app.set_theme("Demo Blue");
        app.raw_settings_draft = "unsaved draft".into();
        click(&ctx, &mut app, "Disable");
        wait_for_change(&ctx, &mut app);
        assert!(app.extensions.all_themes().is_empty());
        assert_ne!(app.theme.name, "Demo Blue");
        assert_eq!(app.raw_settings_draft, "unsaved draft");
        click(&ctx, &mut app, "Enable");
        wait_for_change(&ctx, &mut app);
        assert_eq!(app.extensions.all_themes().len(), 1);

        prepare("1.1.0");
        marketplace::review_folder(&mut app, &ctx, source.clone());
        wait_for_change(&ctx, &mut app);
        click(&ctx, &mut app, "Update");
        click(&ctx, &mut app, "Continue in Background");
        assert_eq!(app.overlay, Overlay::None);
        wait_for_change(&ctx, &mut app);
        assert_eq!(app.extensions.local("demo.blue").unwrap().manifest.version, "1.1.0");

        click(&ctx, &mut app, "Uninstall…");
        click(&ctx, &mut app, "Cancel");
        assert!(directory.is_dir());
        click(&ctx, &mut app, "Uninstall…");
        click(&ctx, &mut app, "Uninstall");
        wait_for_change(&ctx, &mut app);
        assert!(!directory.exists());
        assert!(app.extensions.local("demo.blue").is_none());
        assert!(source.join("theme.json").is_file());
    }
}
