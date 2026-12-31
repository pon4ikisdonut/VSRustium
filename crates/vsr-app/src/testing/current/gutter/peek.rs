//! A read-only shortcut to a retained result, never a run command.
use super::{Arc, Explorer, Gutter, Id, VsrAppState};
use crate::ui::review;
use egui::{Label, Response, ScrollArea};

fn previous(ctx: &egui::Context) -> Option<(Id, usize)> {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<(Id, u64, usize)>(Id::new("test-gutter-peek")))
        .and_then(|(id, last, page)| (last + 1 == pass).then_some((id, page)))
}

pub(super) fn was_open(ctx: &egui::Context) -> bool {
    previous(ctx).is_some()
}

impl Gutter {
    // On explicit gestures only. Reuse the exact definition resolver and
    // check the saved file even if its change notification is still queued.
    fn verified(self: &Arc<Self>, model: &Explorer, state: &VsrAppState, row: usize) -> bool {
        self.plan(model, state, row).is_ok_and(|plan| {
            super::super::read(&model.root, &self.path, super::super::LIMIT)
                .is_some_and(|(digest, _)| digest == plan.revision)
        })
    }

    pub(super) fn review(self: &Arc<Self>, state: &mut VsrAppState, row: usize, button: &Response) {
        let ctx = &button.ctx;
        let stored = crate::testing::explorer(state, ctx);
        let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
        model.reset_if_changed(state);
        let mark = &self.rows[&row];
        let slot = Id::new("test-gutter-peek");
        let pass = ctx.cumulative_pass_nr();
        let current = if button.secondary_clicked() {
            self.verified(&model, state, row).then_some(0)
        } else {
            // A hidden row, modal, changed selection of editors or Esc must
            // not resurrect egui's context menu when this row reappears.
            previous(ctx).filter(|&(id, _)| id == button.id).map(|(_, i)| i)
        };
        if button.secondary_clicked() && current.is_none() {
            state.toast(vsr_core::NotificationLevel::Warning, super::CHANGED);
            return;
        }
        let mut open = None;
        button.context_menu(|ui| {
            let Some(mut page) = current else { return ui.close_menu() };
            let Some(&index) = mark.failures.get(page) else { return ui.close_menu() };
            let id = &mark.ids[index];
            let Some(case) = model.tests.get(id) else { return ui.close_menu() };
            let (Some(link), Some(error)) = (case.result, &case.failure) else {
                return ui.close_menu();
            };
            if !model.history.retained(link.number) {
                return ui.close_menu();
            }
            let screen = ctx.screen_rect();
            ui.set_width((screen.width() - 48.).clamp(128., 390.));
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(state.palette.error_fg, format!("Failed · Line {}", mark.line));
                if ui.button(format!("Open Run #{}", link.number)).clicked() {
                    open = Some(link);
                    ui.close_menu();
                }
                if ui.button("Close").clicked() {
                    ui.close_menu();
                }
            });
            let count = mark.failures.len();
            if count > 1 {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("Failure {} of {count}", page + 1));
                    if ui.small_button("Previous").clicked() {
                        page = (page + count - 1) % count;
                    }
                    if ui.small_button("Next").clicked() {
                        page = (page + 1) % count;
                    }
                });
            }
            ui.separator();
            let name = review::text(&id.name);
            ui.add(Label::new(name.as_ref()).truncate()).on_hover_text(name.as_ref());
            ScrollArea::vertical()
                .id_salt((button.id, index))
                .max_height((screen.height() * 0.4).clamp(48., 240.))
                .show(ui, |ui| {
                    let message = error.message.trim();
                    let end = vsr_syntax::floor_char_boundary(message, message.len().min(4096));
                    ui.add(
                        Label::new(
                            egui::RichText::new(review::code(&message[..end]).as_ref()).monospace(),
                        )
                        .wrap(),
                    );
                    if end < message.len() {
                        ui.weak("Showing the first 4 KiB");
                    }
                });
            ui.data_mut(|d| d.insert_temp(slot, (button.id, pass, page)));
        });
        let Some(link) = open else { return };
        if self.verified(&model, state, row) && model.history.open_failure(link) {
            state.active_view = crate::state::ActivityView::Testing;
            state.sidebar_visible = true;
            ctx.request_repaint();
        } else {
            state.toast(vsr_core::NotificationLevel::Warning, super::CHANGED);
        }
    }
}
