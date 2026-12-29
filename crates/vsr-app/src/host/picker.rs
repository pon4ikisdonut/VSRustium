//! Bounded dialogs for a running, user-invoked Node command.
mod input;
mod message;

use super::{process::Answer, EditTarget, Host, VsrAppState};
use crate::{state::Overlay, ui::review::text};
use anyhow::{anyhow, ensure, Result};
use egui::{Context, Id, Key, Modifiers};
use serde::Deserialize;
use std::time::{Duration, Instant};
use vsr_core::NotificationLevel;

const WAIT: Duration = Duration::from_secs(300);

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Request {
    Pick(Pick),
    Input(Input),
    Message(message::Message),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    id: u8,
    title: String,
    prompt: String,
    placeholder: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pick {
    id: u8,
    title: String,
    placeholder: String,
    descriptions: bool,
    details: bool,
    items: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    label: String,
    description: String,
    detail: String,
}

impl Request {
    fn id(&self) -> u8 {
        match self {
            Self::Pick(pick) => pick.id,
            Self::Input(input) => input.id,
            Self::Message(message) => message.id,
        }
    }

    pub(super) fn validate(&self) -> Result<()> {
        ensure!((1..=4).contains(&self.id()), "Invalid extension dialog ID");
        match self {
            Self::Pick(pick) => pick.validate(),
            Self::Input(input) => input.validate(),
            Self::Message(message) => message.validate(),
        }
    }
}

impl Pick {
    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=128).contains(&self.items.len())
                && self.title.len() <= 256
                && self.placeholder.len() <= 256
                && self.items.iter().all(|i| !i.label.trim().is_empty()
                    && i.label.len() <= 256
                    && i.description.len() <= 512
                    && i.detail.len() <= 512),
            "Invalid Quick Pick items or limits"
        );
        Ok(())
    }
}

pub(super) struct Command {
    name: String,
    pub(super) count: u8,
    pub(super) cancelled: bool,
    dialog: Option<Dialog>,
}

impl Command {
    pub(super) fn new(name: &str) -> Self {
        Self { name: name.into(), count: 0, cancelled: false, dialog: None }
    }
}

struct Dialog {
    seq: u64,
    id: Id,
    opened: Option<Instant>,
    request: Request,
    source: String,
    path: String,
    query: String,
    selected: usize,
    first: bool,
    restore_filter: bool,
    input_rejected: bool,
}

pub(super) fn waiting(state: &VsrAppState) -> bool {
    state.host.picker.as_ref().is_some_and(|c| c.dialog.is_some())
}

pub(super) fn dismiss(state: &mut VsrAppState) {
    if state.overlay == Overlay::ExtensionQuickPick {
        state.overlay = Overlay::None;
    }
}

pub(super) fn stop(state: &mut VsrAppState, error: anyhow::Error) {
    dismiss(state);
    state.host = Host::default();
    state.toast(NotificationLevel::Warning, format!("{error}. Extension host stopped."));
}

fn current(state: &VsrAppState) -> bool {
    state.host.workspace.as_ref().is_some_and(|workspace| workspace.matches(state))
        && state.host.pending.as_ref().is_some_and(|p| p.target == EditTarget::capture(state))
}

pub(super) fn check(state: &mut VsrAppState) -> Result<()> {
    let Some(dialog) = state.host.picker.as_ref().and_then(|c| c.dialog.as_ref()) else {
        dismiss(state);
        return Ok(());
    };
    if let Some(opened) = dialog.opened {
        ensure!(opened.elapsed() < WAIT, "Extension dialog timed out");
    } else {
        check_command_time(state)?;
    }
    ensure!(
        state.overlay == Overlay::ExtensionQuickPick && !state.lsp_picker_open() && current(state),
        "Extension dialog context changed"
    );
    Ok(())
}

fn check_command_time(state: &VsrAppState) -> Result<()> {
    ensure!(
        state.host.pending.as_ref().is_some_and(|p| p.started.elapsed().as_secs() < 20),
        "Extension command timed out"
    );
    Ok(())
}

pub(super) fn open(
    state: &mut VsrAppState,
    ctx: &Context,
    seq: u64,
    mut request: Request,
) -> Result<()> {
    ensure!(
        current(state)
            && state.overlay == Overlay::None
            && !state.lsp_picker_open()
            && !ctx.memory(|m| m.any_popup_open()),
        "Extension dialog context changed"
    );
    check_command_time(state)?;
    let folder = state.host.source.as_ref().ok_or_else(|| anyhow!("Unknown extension source"))?;
    let command = state.host.picker.as_mut().ok_or_else(|| anyhow!("Unexpected dialog"))?;
    ensure!(
        request.id() == command.count + 1 && !command.cancelled && command.dialog.is_none(),
        "Stale extension dialog request"
    );
    let name = state
        .host
        .owner
        .as_deref()
        .or_else(|| folder.file_name()?.to_str())
        .unwrap_or("Local extension");
    let source = format!("{} · {}", text(name), text(&command.name));
    let path = text(&folder.to_string_lossy()).into_owned();
    ensure!(source.len() <= 4096 && path.len() <= 32768, "Extension source too long");
    command.count = request.id();
    let query = match &mut request {
        Request::Pick(_) | Request::Message(_) => String::new(),
        Request::Input(input) => std::mem::take(&mut input.value),
    };
    command.dialog = Some(Dialog {
        seq,
        // A replacement process may reuse both sequence numbers. Keep the
        // filter, focus and scroll identity independent of deadline accounting.
        id: Id::new(("extension-quick-pick", ctx.cumulative_pass_nr(), seq, command.count)),
        opened: None,
        request,
        source,
        path,
        query,
        selected: 0,
        first: true,
        restore_filter: false,
        input_rejected: false,
    });
    state.overlay = Overlay::ExtensionQuickPick;
    ctx.memory_mut(|m| m.stop_text_input());
    ctx.request_repaint();
    Ok(())
}

fn answer(state: &mut VsrAppState, action: Action) -> Result<()> {
    check(state)?;
    let command = state.host.picker.as_mut().ok_or_else(|| anyhow!("Missing command"))?;
    let dialog = command.dialog.take().ok_or_else(|| anyhow!("Missing extension dialog"))?;
    command.cancelled = matches!(action, Action::Cancel);
    let reply = match (&dialog.request, action) {
        (Request::Pick(pick), Action::Choose(i)) if i < pick.items.len() => Answer::Index(Some(i)),
        (Request::Message(message), Action::Choose(i)) if i < message.buttons.len() => {
            Answer::Index(Some(i))
        }
        (Request::Pick(_) | Request::Message(_), Action::Cancel) => Answer::Index(None),
        (Request::Input(_), Action::Submit) if input::plain(&dialog.query) => {
            Answer::Value(Some(dialog.query))
        }
        (Request::Input(_), Action::Cancel) => Answer::Value(None),
        (_, Action::Stop) => return Err(anyhow!("Extension dialog stopped")),
        _ => return Err(anyhow!("Invalid extension dialog answer")),
    };
    state.host.process.as_ref().ok_or_else(|| anyhow!("Host unavailable"))?.choose(
        dialog.seq,
        dialog.request.id(),
        reply,
    )?;
    // Exclude only the time the dialog was visible, preserving the original
    // command's CPU/I/O deadline even across several sequential choices.
    if let Some(opened) = dialog.opened {
        state.host.pending.as_mut().unwrap().started += opened.elapsed();
    }
    dismiss(state);
    state.request_repaint();
    Ok(())
}

enum Action {
    Choose(usize),
    Submit,
    Cancel,
    Stop,
}

// Two different options can otherwise be rendered as identical boxes when
// the system has no matching font. The extension still gets the original
// index and the filter continues to accept the original Unicode string.
fn show_glyphs(ui: &egui::Ui, line: String, style: egui::TextStyle) -> String {
    if line.is_ascii() {
        return line;
    }
    let font = style.resolve(ui.style());
    ui.fonts(|fonts| {
        let missing = |c: char| !c.is_ascii() && !fonts.has_glyph(&font, c);
        let Some(start) = line.find(missing) else { return line };
        let mut visible = line[..start].to_owned();
        for ch in line[start..].chars() {
            if missing(ch) {
                visible.extend(ch.escape_unicode());
            } else {
                visible.push(ch);
            }
        }
        visible
    })
}

impl Dialog {
    fn draw(&mut self, ctx: &Context) -> Option<Action> {
        let id = self.id;
        let mut action = None;
        let modal = egui::Modal::new(id).show(ctx, |ui| {
            let width = (ctx.screen_rect().width() - 42.).clamp(100., 520.);
            ui.set_width(width);
            if !ui.is_sizing_pass() {
                self.opened.get_or_insert_with(Instant::now);
            }
            let title = match &self.request {
                Request::Pick(_) => "Quick Pick",
                Request::Input(_) => "Input Box",
                Request::Message(message) => message.title(),
            };
            let title = if width < 200. { title.to_owned() } else { format!("Extension {title}") };
            let mut title = egui::RichText::new(title);
            if let Request::Message(message) = &self.request {
                title = title.color(message.color(ui));
            }
            if width < 200. {
                ui.strong(title);
            } else {
                ui.heading(title);
            }
            ui.add(egui::Label::new(&self.source).truncate()).on_hover_text(&self.source);
            ui.add(egui::Label::new(egui::RichText::new(&self.path).small()).truncate())
                .on_hover_text(&self.path);
            ui.separator();
            let Request::Pick(request) = &self.request else {
                action = if matches!(self.request, Request::Message(_)) {
                    self.draw_message(ui)
                } else {
                    self.draw_input(ui)
                };
                return;
            };
            for value in [&request.title, &request.placeholder] {
                if !value.is_empty() {
                    let visible = show_glyphs(ui, text(value).into_owned(), egui::TextStyle::Body);
                    ui.add(egui::Label::new(&visible).truncate()).on_hover_text(visible);
                }
            }
            let field = id.with("filter");
            if (self.first || self.restore_filter) && !ui.input(|i| i.pointer.any_pressed()) {
                ui.memory_mut(|m| {
                    if !m.has_focus(field) {
                        m.request_focus(field);
                    }
                });
            }
            let key = |k| {
                ui.memory(|m| m.has_focus(field))
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, k))
            };
            let down = key(Key::ArrowDown);
            let up = key(Key::ArrowUp);
            // Before TextEdit's arrow-key filter takes effect, egui can move
            // focus to the first row at the end of the pass even though the
            // picker consumed Down. Reclaim it before processing the next key.
            self.restore_filter = down || up;
            let enter = key(Key::Enter);
            let filter = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .id(field)
                    .char_limit(128)
                    .desired_width(f32::INFINITY)
                    .hint_text("Filter locally…"),
            );
            let needle = self.query.to_lowercase();
            let matches = |s: &str| text(s).to_lowercase().contains(&needle);
            let rows: Vec<_> = request
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| {
                    needle.is_empty()
                        || matches(&item.label)
                        || (request.descriptions && matches(&item.description))
                        || (request.details && matches(&item.detail))
                })
                .collect();
            if filter.changed() {
                self.selected = 0;
            }
            self.selected = (self.selected.saturating_sub(usize::from(up)) + usize::from(down))
                .min(rows.len().saturating_sub(1));
            let available = (ctx.screen_rect().height() - 242.).clamp(40., 330.);
            // Reserve the unfiltered list's footprint so filtering cannot
            // collapse the modal and leave it unable to expand again.
            let height = (request.items.len() as f32 * (22. + ui.spacing().item_spacing.y))
                .clamp(30., available);
            let mut scroll = egui::ScrollArea::vertical()
                .id_salt(id)
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false, false]);
            if filter.changed() {
                scroll = scroll.vertical_scroll_offset(0.);
            }
            scroll.show(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                if rows.is_empty() {
                    ui.weak("No matches");
                }
                for (pos, &(index, item)) in rows.iter().enumerate() {
                    let mut line = format!("{}  {}", index + 1, text(&item.label));
                    for part in [&item.description, &item.detail] {
                        if !part.is_empty() {
                            line.push_str(" · ");
                            line.push_str(&text(part));
                        }
                    }
                    let line = show_glyphs(ui, line, egui::TextStyle::Button);
                    let selected = pos == self.selected;
                    let row = ui
                        .push_id(index, |ui| {
                            let layout = egui::Layout::left_to_right(egui::Align::Center)
                                .with_main_align(egui::Align::Min)
                                .with_main_justify(true)
                                .with_cross_justify(true);
                            ui.allocate_ui_with_layout(
                                egui::vec2(ui.available_width(), 22.),
                                layout,
                                |ui| ui.selectable_label(selected, &line),
                            )
                            .inner
                        })
                        .inner
                        .on_hover_text(line);
                    if selected && (down || up || filter.changed()) {
                        row.scroll_to_me(None);
                    }
                    if !self.first && (row.clicked() || (selected && enter && filter.has_focus())) {
                        action = Some(Action::Choose(index));
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Cancel").clicked() {
                    action = Some(Action::Cancel);
                }
                let stop = if width < 185. { "Stop" } else { "Stop Extension" };
                if ui.button(stop).on_hover_text("Stop Extension").clicked() {
                    action = Some(Action::Stop);
                }
            });
            self.first &= ui.is_sizing_pass() || !filter.has_focus();
        });
        if modal.should_close() || ctx.input(|i| i.key_pressed(Key::Escape)) {
            action = Some(Action::Cancel);
        }
        if action.is_some() {
            ctx.memory_mut(|m| m.surrender_focus(id.with("filter")));
        }
        action
    }
}

pub(crate) fn show(state: &mut VsrAppState, ctx: &Context) {
    if let Err(error) = check(state) {
        stop(state, error);
        return;
    }
    let Some(dialog) = state.host.picker.as_mut().and_then(|c| c.dialog.as_mut()) else { return };
    let Some(action) = dialog.draw(ctx) else { return };
    if let Err(error) = answer(state, action) {
        stop(state, error);
    }
}

#[cfg(test)]
mod tests;
