use super::quick_input;
use crate::state::VsrAppState;
use egui::{Context, Key, Modifiers, ScrollArea, TextEdit};

pub(super) fn show(state: &mut VsrAppState, ctx: &Context) {
    let Some(mut picker) = state.workspace_symbols.take() else { return };
    let field = picker.id;
    let release = || ctx.memory_mut(|m| m.surrender_focus(field));
    if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) || !picker.current(state) {
        release();
        return;
    }
    let width = (ctx.screen_rect().width() - 52.).clamp(128., 680.);
    let height = (ctx.screen_rect().height() - 172.).clamp(48., 420.);
    let navigate = quick_input::navigation(ctx, (height / 26.).max(1.) as usize);
    let enter = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
    let mut go = None;
    let mut close = false;
    // Keep the search field in place when a delayed reply changes list
    // height. One result shouldn't occupy a whole page of empty rows.
    let id = field.with("dialog");
    let top = (ctx.screen_rect().height() * 0.1).min(36.);
    let area = egui::Modal::default_area(id).anchor(egui::Align2::CENTER_TOP, egui::vec2(0., top));
    let modal = egui::Modal::new(id).area(area).show(ctx, |ui| {
        ui.set_width(width);
        ui.set_max_height(height + 118.);
        ui.horizontal_wrapped(|ui| {
            ui.strong("Workspace Symbols");
            close = ui.button("Close").clicked();
        });
        ui.add(egui::Label::new(&picker.scope).truncate()).on_hover_text(&picker.scope);
        if picker.focus && !ui.input(|i| i.pointer.any_pressed()) {
            ui.memory_mut(|m| m.request_focus(field));
        }
        let response = ui.add(
            TextEdit::singleline(&mut picker.input)
                .id(field)
                .char_limit(vsr_lsp::client::symbols::MAX_QUERY)
                .hint_text("Search symbols")
                .desired_width(f32::INFINITY),
        );
        if response.changed() {
            picker.changed();
        }
        picker.focus &= ui.is_sizing_pass() || !response.has_focus();
        if !picker.status.is_empty() {
            ui.weak(picker.status);
        }
        if picker.rows.is_empty() {
            return;
        }
        let opening = picker.opening();
        let old = picker.selected;
        if !opening {
            picker.selected = navigate(old, picker.rows.len());
            picker.focus |= old != picker.selected;
            if enter && response.has_focus() && !picker.rows.is_empty() {
                go = Some(picker.selected);
            }
        }
        // Keep room for asynchronous replies even after an empty result.
        let mut scroll = ScrollArea::vertical()
            .id_salt(field.with("list"))
            .min_scrolled_height(24.)
            .max_height(height)
            .auto_shrink([false, true]);
        if std::mem::take(&mut picker.reset_scroll) {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        scroll.show(ui, |ui| {
            for (i, row) in picker.rows.iter().enumerate() {
                let label = format!("{}  ·  {}", row.label, row.detail);
                let response = ui
                    .add_enabled(
                        !opening,
                        egui::Button::new(label)
                            .min_size(egui::vec2(ui.available_width(), 22.))
                            .frame(false)
                            .selected(i == picker.selected)
                            .truncate(),
                    )
                    .on_hover_text(format!("{}\n{}", row.label, row.detail));
                if old != picker.selected && i == picker.selected {
                    response.scroll_to_me(None);
                }
                if response.clicked() {
                    go = Some(i);
                }
            }
        });
    });
    if close || modal.should_close() {
        release();
        return;
    }
    if let Some(index) = go {
        picker.open(state, ctx, index);
        ctx.memory_mut(|m| m.request_focus(field));
    }
    let before = (picker.rows.len(), picker.status);
    if picker.poll(state, ctx) {
        release();
        return;
    }
    if before != (picker.rows.len(), picker.status) {
        ctx.request_repaint();
    }
    state.workspace_symbols = Some(picker);
}
