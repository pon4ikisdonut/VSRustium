use super::quick_input;
use crate::state::VsrAppState;
use egui::{Context, Id, Key, Modifiers, ScrollArea};

pub(super) fn show(state: &mut VsrAppState, ctx: &Context) {
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        state.lens_picker = None;
        return;
    }
    state.poll_code_lenses(ctx);
    let Some(picker) = &mut state.lens_picker else { return };
    let width = (ctx.screen_rect().width() - 48.).clamp(100., 620.);
    let height = (ctx.screen_rect().height() - 152.).clamp(42., 368.);
    let count = picker.rows.as_ref().and_then(|r| r.as_ref().ok()).map_or(0, |r| r.items.len());
    let index =
        quick_input::navigation(ctx, (height / 24.).max(1.) as usize)(picker.selected, count);
    let mut go = (count > 0 && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)))
        .then_some(index);
    let mut close = false;
    let dialog = egui::Modal::new(Id::new("lsp-code-lenses")).show(ctx, |ui| {
        ui.set_width(width);
        // Otherwise Area remembers the spinner's bounds and the ScrollArea
        // never grows beyond one row, even on a tall screen.
        ui.set_max_height(height + 118.);
        ui.horizontal_wrapped(|ui| {
            ui.strong("Code Lenses");
            close = ui.button("Close").clicked();
        });
        if picker
            .rows
            .as_ref()
            .is_some_and(|r| r.as_ref().is_ok_and(|r| r.items.iter().any(|i| i.2.is_some())))
        {
            ui.weak("Peek local Rust references or go to a line. No server commands run.");
        } else {
            ui.weak("Go to a line in this file. Server commands are disabled.");
        }
        let rows = match &picker.rows {
            None => {
                ui.spinner();
                return;
            }
            Some(Err(message)) => {
                ui.colored_label(ui.visuals().error_fg_color, *message);
                return;
            }
            Some(Ok(rows)) => rows,
        };
        if rows.skipped > 0 {
            ui.weak(format!("{} unavailable. Up to four titles are resolved.", rows.skipped));
        }
        if rows.items.is_empty() {
            ui.label("No Code Lens titles available.");
            return;
        }
        ScrollArea::vertical().max_height(height).min_scrolled_height(28.).show(ui, |ui| {
            for (i, (pos, title, references)) in rows.items.iter().enumerate() {
                let label = if let Some(refs) = references {
                    format!("Ln {}   {title}  ·  Peek ({})", pos.line + 1, refs.len())
                } else {
                    format!("Ln {}   {title}", pos.line + 1)
                };
                let row = ui
                    .add(
                        egui::Button::new(&label)
                            .min_size(egui::vec2(ui.available_width(), 22.))
                            .selected(i == index)
                            .frame(false)
                            .truncate(),
                    )
                    .on_hover_text(label);
                if index != picker.selected && i == index {
                    row.scroll_to_me(None);
                }
                if row.clicked() {
                    go = Some(i);
                }
            }
        });
    });
    picker.selected = index;
    if close || dialog.should_close() {
        state.lens_picker = None;
    } else if let Some(i) = go {
        state.go_to_lens(i);
    }
}
