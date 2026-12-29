//! Previews never enter Cases, history, diagnostics or coverage. Discarding
//! the preview restores the exact last validated results, including failures.
use super::{adapters, Binding, Index, Ui, VsrAppState};
use crate::{testing::TestId, theme::ThemePalette};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(in crate::testing) struct Live {
    index: Arc<Index>,
    profile: u32,
    slots: BTreeMap<TestId, usize>,
    states: String,
    counts: [usize; 3],
    output: String,
}

impl Live {
    pub(super) fn new(index: Arc<Index>, profile: u32, ids: &[TestId]) -> Self {
        Self {
            index,
            profile,
            slots: ids.iter().enumerate().map(|(i, id)| (id.clone(), i)).collect(),
            states: "q".repeat(ids.len()),
            counts: [0; 3],
            output: String::new(),
        }
    }

    pub(in crate::testing) fn poll(
        &mut self,
        state: &VsrAppState,
        binding: &Binding,
        coverage: bool,
    ) -> bool {
        let Some(controller) = binding.controller.as_ref() else { return false };
        if !binding.index.as_ref().is_some_and(|index| Arc::ptr_eq(index, &self.index))
            || binding.profile(coverage).map(|p| p.serial) != Some(self.profile)
        {
            return false;
        }
        let Some(update) = adapters::progress(state, controller) else { return true };
        if update.generation != self.index.generation
            || update.profile != self.profile
            || update.states.len() != self.slots.len()
        {
            return false;
        }
        self.counts = [0; 3];
        for byte in update.states.bytes() {
            match byte {
                b'p' => self.counts[0] += 1,
                b'f' => self.counts[1] += 1,
                b's' => self.counts[2] += 1,
                _ => {}
            }
        }
        self.states = update.states;
        self.output = update.output;
        true
    }

    pub(in crate::testing) fn includes(&self, id: &TestId) -> bool {
        self.slots.contains_key(id)
    }

    pub(in crate::testing) fn badge(
        &self,
        id: &TestId,
        palette: &ThemePalette,
    ) -> Option<(&'static str, egui::Color32)> {
        Some(match self.states.as_bytes()[*self.slots.get(id)?] {
            b'r' => ("Running", palette.accent),
            b'p' => ("Passed", palette.git_added),
            b'f' => ("Failed", palette.error_fg),
            b's' => ("Skipped", palette.warning_fg),
            _ => ("Queued", palette.muted_fg),
        })
    }

    pub(in crate::testing) fn show(&self, ui: &mut Ui) {
        let [passed, failed, skipped] = self.counts;
        let done = passed + failed + skipped;
        let total = self.slots.len();
        ui.add(
            egui::ProgressBar::new(done as f32 / total as f32)
                .text(format!("{done} / {total} completed")),
        );
        ui.weak(format!("{passed} passed · {failed} failed · {skipped} skipped"));
    }

    pub(in crate::testing) fn output(&self, ui: &mut Ui) {
        if self.output.is_empty() {
            return;
        }
        ui.weak("Live output · latest text");
        egui::ScrollArea::vertical()
            .id_salt("adapter-preview")
            .stick_to_bottom(true)
            .max_height(90.)
            .show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(&self.output).monospace()).wrap());
            });
    }
}
