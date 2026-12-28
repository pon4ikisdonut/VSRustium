//! Profile choices live in one controller binding and never start a request.
use super::{publish_diagnostics, Binding, Controller, Explorer, Ui, VsrAppState};
use crate::host::adapters::Profile;
use crate::testing::{Status, TestId};
use std::sync::Arc;

impl Binding {
    pub(super) fn new(controller: Arc<Controller>) -> Self {
        let default = |coverage| {
            controller
                .profiles
                .iter()
                .filter(|p| p.coverage == coverage)
                .min_by_key(|p| (!p.is_default, p.tag.is_some()))
                .map(|p| p.serial)
        };
        Self {
            run: default(false),
            coverage: default(true),
            controller: Some(controller),
            index: None,
        }
    }

    pub(in crate::testing) fn profile(&self, coverage: bool) -> Option<&Profile> {
        let serial = if coverage { self.coverage } else { self.run }?;
        self.controller
            .as_ref()?
            .profiles
            .iter()
            .find(|p| p.serial == serial && p.coverage == coverage)
    }

    pub(in crate::testing) fn allows(&self, id: &TestId, coverage: bool) -> bool {
        let serial = if coverage { self.coverage } else { self.run };
        self.index
            .as_ref()
            .and_then(|index| index.allowed.get(id))
            .zip(serial)
            .is_some_and(|(allowed, serial)| allowed.contains(&serial))
    }

    pub(super) fn count(&self, coverage: bool) -> usize {
        let serial = if coverage { self.coverage } else { self.run };
        self.index
            .as_ref()
            .zip(serial)
            .and_then(|(index, serial)| index.counts.get(&serial))
            .copied()
            .unwrap_or_default()
    }

    pub(in crate::testing) fn any<'a>(
        &self,
        mut ids: impl Iterator<Item = &'a TestId>,
        coverage: bool,
    ) -> bool {
        ids.any(|id| self.allows(id, coverage))
    }
}

fn captions(controller: &Controller, coverage: bool) -> Vec<(&Profile, String)> {
    let mut profiles = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut ambiguous = false;
    for profile in controller.profiles.iter().filter(|p| p.coverage == coverage) {
        let mut name = profile.label.clone();
        if let Some(tag) = &profile.tag {
            name.push_str(&format!(" · {tag}"));
        }
        ambiguous |= !seen.insert(name.clone());
        profiles.push((profile, name));
    }
    // Number the entire picker on collision. A literal label can itself
    // contain a tag separator or a serial that would collide again.
    if ambiguous {
        for (profile, name) in &mut profiles {
            *name = format!("#{} · {name}", profile.serial);
        }
    }
    profiles
}

fn picker(ui: &mut Ui, controller: &Controller, coverage: bool, choice: &mut Option<u32>) -> bool {
    let kind = if coverage { "Coverage" } else { "Run" };
    let profiles = captions(controller, coverage);
    let Some((_, selected)) = profiles.iter().find(|(p, _)| Some(p.serial) == *choice) else {
        if !coverage {
            ui.weak("No Run profile.");
        }
        return false;
    };
    let current = format!("{kind} · {selected}");
    if profiles.len() == 1 {
        ui.add(egui::Label::new(&current).truncate()).on_hover_text(current);
        return false;
    }
    let before = *choice;
    egui::ComboBox::from_id_salt(("adapter-profile", kind))
        .selected_text(&current)
        .width(ui.available_width().min(300.))
        .show_ui(ui, |ui| {
            for (p, name) in profiles {
                ui.selectable_value(choice, Some(p.serial), &name).on_hover_text(name);
            }
        })
        .response
        .on_hover_text(current);
    *choice != before
}

#[test]
fn rendered_profile_names_are_unique_even_with_literal_tags_and_serials() {
    let controller: Controller = serde_json::from_value(serde_json::json!({
        "id":"tests", "label":"Tests", "serial":1, "profiles":[
            {"serial":2,"label":"Fast · quick","coverage":false,"isDefault":false},
            {"serial":3,"label":"Fast","tag":"quick","coverage":false,"isDefault":false},
            {"serial":4,"label":"#2 · Fast · quick","coverage":false,"isDefault":false},
            {"serial":5,"label":"Fast · quick","coverage":true,"isDefault":true}
        ]
    }))
    .unwrap();
    let names = |coverage| {
        captions(&controller, coverage).into_iter().map(|(_, name)| name).collect::<Vec<_>>()
    };
    assert_eq!(names(false), ["#2 · Fast · quick", "#3 · Fast · quick", "#4 · #2 · Fast · quick"]);
    assert_eq!(names(true), ["Fast · quick"]);
}

pub(super) fn settings(
    ui: &mut Ui,
    model: &mut Explorer,
    state: &mut VsrAppState,
    controller: &Controller,
) {
    let run_changed = picker(ui, controller, false, &mut model.adapter.run);
    let coverage_changed = picker(ui, controller, true, &mut model.adapter.coverage);
    if run_changed || coverage_changed {
        model.last = None;
        model.coverage.clear_generated();
        model.output.clear();
        model.lines.clear();
        model.status = "";
        for case in model.tests.values_mut() {
            case.status = Status::Ready;
            case.failure = None;
        }
        model.tree.rebuild(model.provider, &model.tests);
        publish_diagnostics(state, &model.tests);
    }
    if model.adapter.index.is_some()
        && [false, true]
            .into_iter()
            .any(|kind| model.adapter.profile(kind).is_some_and(|p| p.tag.is_some()))
    {
        ui.weak(format!(
            "Matching tests: Run {} · Coverage {}",
            model.adapter.count(false),
            model.adapter.count(true)
        ));
    }
}
