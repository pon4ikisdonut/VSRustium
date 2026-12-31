//! Test buttons belong to the unfiltered discovery catalog. Painting never
//! opens a project file, starts discovery or moves an editor selection.
mod peek;

use super::{eligible, run, Explorer, Plan, Provider, Status, VsrAppState, CHANGED};
use crate::testing::{tree::Badge, TestId};
use crate::theme::ThemePalette;
use crate::ui::{icons, review};
use egui::{Context, Id, Rect, Sense, Ui};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use vsr_core::{DocumentId, Position};
use vsr_editor::EditorDocument;
use vsr_workspace::FileSnapshot;

struct Mark {
    ids: Vec<TestId>,
    line: usize,
    byte: Option<usize>,
    status: Status,
    failures: Vec<usize>,
}

pub(crate) enum Gesture {
    Run,
    Review(egui::Response),
}

impl Mark {
    fn failures(&self, model: &Explorer) -> Option<Vec<usize>> {
        // A parametrized definition is one group only if the entire group
        // was in the same complete, retained reply.
        let run = model.tests.get(self.ids.first()?)?.result?.number;
        if !model.history.retained(run) {
            return None;
        }
        let mut failed = Vec::new();
        for (index, id) in self.ids.iter().enumerate() {
            let case = model.tests.get(id)?;
            if case.result?.number != run {
                return None;
            }
            if case.status == Status::Failed {
                if case.failure.as_ref()?.message.trim().is_empty() {
                    return None;
                }
                failed.push(index);
            }
        }
        Some(failed)
    }
}

pub(crate) struct Gutter {
    doc: DocumentId,
    version: u64,
    path: PathBuf,
    snapshot: FileSnapshot,
    generation: Id,
    rows: BTreeMap<usize, Mark>,
}

impl Gutter {
    // Leave the left 27 points for breakpoints, diagnostics and coverage.
    const WIDTH: f32 = 20.;

    pub(crate) fn lookup(
        state: &VsrAppState,
        doc: &EditorDocument,
        ctx: &Context,
    ) -> (f32, Option<Arc<Self>>) {
        let Some(path) = doc.path.as_ref() else { return (0., None) };
        let stored = ctx.data(|d| d.get_temp::<Arc<Mutex<Explorer>>>(Id::new("test-explorer")));
        let Some(mut model) = stored.as_ref().and_then(|m| m.try_lock().ok()) else {
            return (0., None);
        };
        let Some(&snapshot) = state.file_snapshots.get(path) else { return (0., None) };
        if doc.is_dirty()
            || state.conflict_states.contains_key(path)
            || state.active_doc().is_none_or(|active| active.id != doc.id)
            || doc.buffer.len_bytes() > super::LIMIT
            || eligible(&model, state).is_err()
        {
            // Hide all buttons on an edit or while running, but keep the
            // text origin stable until switching files or rediscovering.
            let reserve =
                model.tree.gutter.as_ref().is_some_and(|old| {
                    old.doc == doc.id && old.path == *path && !old.rows.is_empty()
                });
            return (if reserve { Self::WIDTH } else { 0. }, None);
        }
        // Negative lookups are cached as well. A new run or discovery
        // invalidates this cache when Test Explorer rebuilds its tree.
        if model.tree.gutter.as_ref().is_none_or(|old| {
            old.doc != doc.id
                || old.version != doc.version
                || old.path != *path
                || old.snapshot != snapshot
        }) {
            let rows = Self::project(&model, state, doc).unwrap_or_default();
            model.tree.gutter = Some(Arc::new(Self {
                doc: doc.id,
                version: doc.version,
                path: path.clone(),
                snapshot,
                generation: Id::new(("test-gutter", doc.id, doc.version, ctx.cumulative_pass_nr())),
                rows,
            }));
        }
        match model.tree.gutter.as_ref().filter(|g| !g.rows.is_empty()) {
            Some(gutter) => (Self::WIDTH, Some(gutter.clone())),
            None => (0., None),
        }
    }

    fn project(
        model: &Explorer,
        state: &VsrAppState,
        doc: &EditorDocument,
    ) -> Option<BTreeMap<usize, Mark>> {
        let plan = Plan::capture(model, state).ok()?;
        let mut rows = BTreeMap::new();
        for id in &plan.selection.ids {
            let case = model.tests.get(id)?;
            let line = case.source.as_ref()?.line;
            // Physical lines from the collector can include several Rope
            // rows (e.g. form feeds or Unicode separators in strings).
            let start = doc.buffer.lsp_to_char(Position::new(line.checked_sub(1)?, 0))?;
            let row = doc.buffer.char_to_line(start);
            let byte = match model.provider {
                Provider::Node => {
                    let call = case.node_call?;
                    if call.line as usize != line || call.count as usize != plan.selection.ids.len()
                    {
                        return None;
                    }
                    Some(call.start as usize)
                }
                Provider::Rust => Some(plan.cargo.as_ref()?.start(id)?),
                Provider::Python | Provider::Pytest if !case.python_duplicate => None,
                _ => return None,
            };
            let mark = rows.entry(row).or_insert_with(|| Mark {
                ids: Vec::new(),
                line,
                byte,
                status: Status::Passed,
                failures: Vec::new(),
            });
            mark.ids.push(id.clone());
            mark.status = match (mark.status, case.status) {
                (Status::Failed, _) | (_, Status::Failed) => Status::Failed,
                (Status::Ready, _) | (_, Status::Ready) => Status::Ready,
                (Status::Skipped, _) | (_, Status::Skipped) => Status::Skipped,
                _ => Status::Passed,
            };
        }
        // Never pick the first of two calls on a single line. Pytest
        // parameters share one definition; recheck all IDs before running.
        rows.retain(|_, mark| {
            if mark.ids.len() == 1 {
                return true;
            }
            let Some((base, _)) = mark.ids[0].name.split_once('[') else { return false };
            model.provider == Provider::Pytest
                && mark.ids.iter().all(|id| {
                    id.name.ends_with(']')
                        && id.name.strip_prefix(base).is_some_and(|s| s.starts_with('['))
                })
        });
        for mark in rows.values_mut().filter(|mark| mark.status == Status::Failed) {
            mark.failures = mark.failures(model).unwrap_or_default();
        }
        Some(rows)
    }

    pub(crate) fn button(
        &self,
        ui: &Ui,
        palette: &ThemePalette,
        row: usize,
        rect: Rect,
        enabled: bool,
    ) -> Option<Gesture> {
        let mark = self.rows.get(&row)?;
        if !ui.clip_rect().contains(rect.center()) {
            return None;
        }
        let (status, color) = Badge::Result(mark.status).style(palette);
        let painter = ui.painter_at(rect);
        let button = ui.interact(
            rect,
            ui.id().with((self.generation, row)),
            if enabled { Sense::click_and_drag() } else { Sense::hover() },
        );
        let hovered = enabled && button.hovered();
        let symbol = if hovered { Status::Ready } else { mark.status };
        let glyph = match symbol {
            Status::Passed => '\u{eba4}',
            Status::Failed => '\u{ea87}',
            Status::Skipped => '\u{eabd}',
            _ => '\u{eb2c}',
        };
        let color = if matches!(symbol, Status::Ready) { palette.git_added } else { color };
        if hovered {
            painter.rect_filled(rect.shrink(1.), 3, palette.list_hover_bg);
        }
        icons::codicon(&painter, rect.center(), glyph, rect.height().min(16.), color);
        if !enabled {
            return None;
        }
        let response = button.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_ui(|ui| {
            let name = review::visible(&mark.ids[0].name, 128);
            let verb = if mark.status == Status::Failed { "Rerun" } else { "Run" };
            if mark.ids.len() == 1 {
                ui.strong(format!("{verb} Test · {name}"));
            } else {
                ui.strong(format!(
                    "{verb} all {} parameters · {}",
                    mark.ids.len(),
                    name.split('[').next().unwrap_or(&name)
                ));
            }
            ui.label(format!("{status} · Line {}", mark.line));
            if !mark.failures.is_empty() {
                ui.label("Right-click to inspect failures without running tests");
            }
        });
        if !mark.failures.is_empty()
            && (response.secondary_clicked() || response.context_menu_opened())
        {
            return Some(Gesture::Review(response));
        }
        let clicked = response.clicked_by(egui::PointerButton::Primary);
        if !clicked && !response.is_pointer_button_down_on() {
            return None;
        }
        // RawInput.modifiers describes the end of the batch. A modified
        // press followed by an ordinary release must never run project code.
        // Carry the press only while this very button remains eligible.
        let (pressed, valid) = ui.input(|input| {
            let valid = input.modifiers.is_none()
                && input.pointer.interact_pos().is_some_and(|p| rect.contains(p))
                && input.events.iter().all(|event| match event {
                    egui::Event::PointerButton { pos, button, modifiers, .. } => {
                        *button == egui::PointerButton::Primary
                            && modifiers.is_none()
                            && rect.contains(*pos)
                    }
                    egui::Event::PointerGone | egui::Event::WindowFocused(false) => false,
                    _ => true,
                });
            (input.pointer.primary_pressed(), valid)
        });
        // A press on a different row that dismisses Peek is not a request
        // to execute its test, even when press and release arrive together.
        if !valid || (pressed && peek::was_open(ui.ctx())) {
            return None;
        }
        let pass = ui.ctx().cumulative_pass_nr();
        let slot = Id::new("pressed-test-gutter");
        ui.data_mut(|data| {
            let armed = pressed
                || data
                    .get_temp::<(Id, u64)>(slot)
                    .is_some_and(|(previous, last)| previous == response.id && last + 1 == pass);
            if armed && !clicked {
                data.insert_temp(slot, (response.id, pass));
            }
            (armed && clicked).then_some(Gesture::Run)
        })
    }

    pub(crate) fn handle(
        self: &Arc<Self>,
        state: &mut VsrAppState,
        ctx: &Context,
        row: usize,
        gesture: Gesture,
    ) {
        match gesture {
            Gesture::Run => run(state, ctx, |model, state| self.plan(model, state, row)),
            Gesture::Review(response) => self.review(state, row, &response),
        }
    }

    fn plan(
        self: &Arc<Self>,
        model: &Explorer,
        state: &VsrAppState,
        row: usize,
    ) -> Result<Plan, &'static str> {
        if !model.tree.gutter.as_ref().is_some_and(|current| Arc::ptr_eq(self, current))
            || state.conflict_states.contains_key(&self.path)
            || state.file_snapshots.get(&self.path) != Some(&self.snapshot)
        {
            return Err(CHANGED);
        }
        let mark = self.rows.get(&row).ok_or(CHANGED)?;
        let plan = Plan::capture(model, state)?;
        if self.doc != plan.doc || self.version != plan.version || self.path != plan.path {
            return Err(CHANGED);
        }
        let mut selected = match mark.byte {
            Some(byte) => plan.indexed_at(model, byte, CHANGED)?,
            None => plan.python_at(
                model,
                &state.active_doc().ok_or(CHANGED)?.buffer.text(),
                mark.line - 1,
            )?,
        };
        let cursor = selected.cursor.as_mut().ok_or(CHANGED)?;
        if selected.selection.ids != mark.ids || cursor.line != mark.line {
            return Err(CHANGED);
        }
        cursor.from_gutter = true;
        Ok(selected)
    }
}
