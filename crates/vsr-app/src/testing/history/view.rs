use super::{
    compare::Comparison, Explorer, History, ResultLink, Row, Run, Status, VsrAppState, MAX_RUNS,
};
use crate::state::Overlay;
use crate::ui::review;
use egui::{Label, RichText, ScrollArea, TextEdit, Ui};
use vsr_core::NotificationLevel;

#[derive(Default)]
pub(super) struct View {
    number: u64,
    query: String,
    failed_only: bool,
    changed_only: bool,
    comparison: Option<Comparison>,
    matches: Vec<usize>,
    selected: Option<usize>,
    reveal: bool,
}

impl Explorer {
    pub(in crate::testing) fn show_output_run(&mut self, ui: &mut Ui) {
        let Some(run) = self.current_output_run() else { return };
        let details = ui.horizontal_wrapped(|ui| {
            let link = ui
                .link(format!("Last run #{}", run.number))
                .on_hover_text("View this run in History, including filtered tests");
            ui.label(format!("{} · {}", run.kind, run.status));
            link.clicked()
        });
        if run.counts.total() == 0 {
            ui.weak("No individual test results were reported.");
        } else {
            ui.label(run.counts_label());
            if let (1, [row]) = (run.counts.total(), run.rows.as_slice()) {
                ui.horizontal(|ui| {
                    let name = crate::ui::review::text(&row.name);
                    let label = ui.add(Label::new(format!("Test · {name}")).truncate());
                    if !row.group.is_empty() {
                        let group = crate::ui::review::text(&row.group);
                        if ui.available_width() > 48. {
                            ui.add(Label::new(RichText::new(group.as_ref()).weak()).truncate());
                        } else {
                            label.on_hover_text(group.as_ref());
                        }
                    }
                });
            }
        }
        if run.incomplete {
            ui.weak("Partial results · runner output truncated");
        }
        if details.inner {
            self.history.open_latest();
        }
    }
}

impl History {
    pub(in crate::testing) fn open_failure(&mut self, link: ResultLink) -> bool {
        let Some(run) = self.runs.iter().find(|r| r.number == link.number) else { return false };
        if run.rows.get(link.index).is_none_or(|row| row.status != Status::Failed) {
            return false;
        }
        let mut view = View::default();
        view.filter(run);
        view.selected = Some(link.index);
        view.reveal = true;
        self.view = Some(view);
        true
    }

    fn open_latest(&mut self) {
        let mut view = View::default();
        view.filter(&self.runs[0]);
        self.view = Some(view);
    }

    pub fn toggle(&mut self, ui: &mut Ui) {
        if self.is_empty() {
            return;
        }
        if self.visible() {
            if ui.small_button("Back").on_hover_text("Return to current tests").clicked() {
                self.view = None;
            }
        } else if ui.small_button("History").on_hover_text("Review recent test runs").clicked() {
            self.open_latest();
        }
    }

    pub fn show(&mut self, ui: &mut Ui, state: &mut VsrAppState) {
        let clear = ui.horizontal_wrapped(|ui| {
            ui.strong("Recent Test Runs");
            ui.small_button("Clear History")
                .on_hover_text("Forget saved runs. Keep current tests, output and diagnostics.")
                .clicked()
        });
        if clear.inner {
            self.runs.clear();
            self.view = None;
            return;
        }
        ui.weak(format!("This session · {} of {MAX_RUNS} runs", self.len()));
        let Some(view) = &mut self.view else { return };
        let mut selected = self.runs.iter().position(|run| run.number == view.number).unwrap_or(0);
        ScrollArea::vertical().id_salt("recent-runs").max_height(90.).show(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            for (index, run) in self.runs.iter().enumerate() {
                if ui
                    .selectable_label(index == selected, run.title())
                    .on_hover_text(format!("{} · {}", run.provider.label(), run.root.display()))
                    .clicked()
                {
                    selected = index;
                }
            }
        });
        let run = &self.runs[selected];
        ui.separator();
        run.summary(ui, state);
        let changed = view.compare(ui, run, self.runs.iter().skip(selected + 1));
        if run.rows.is_empty() {
            view.filter(run);
            ui.weak("No individual test results were reported.");
            return;
        }
        view.results(ui, state, run, changed);
    }
}

impl Run {
    fn counts_label(&self) -> String {
        let counts = &self.counts;
        let mut line = format!(
            "{} passed · {} failed · {} skipped",
            counts.passed, counts.failed, counts.skipped
        );
        if counts.missing != 0 {
            line.push_str(&format!(" · {} missing", counts.missing));
        }
        line
    }

    pub(super) fn title(&self) -> String {
        format!("Run #{} · {} · {}", self.number, self.finished.format("%H:%M:%S"), self.status)
    }

    fn summary(&self, ui: &mut Ui, state: &VsrAppState) {
        let folder = state
            .folders
            .iter()
            .find(|(path, _)| path == &self.root)
            .map(|(_, label)| label.as_str())
            .or_else(|| self.root.file_name()?.to_str())
            .unwrap_or("Workspace");
        let path = crate::tasks::variables::command_path(&self.root)
            .unwrap_or_else(|_| self.root.to_string_lossy());
        ui.add(Label::new(RichText::new(folder).strong()).truncate()).on_hover_text(path.as_ref());
        ui.strong(format!("Run #{} · {}", self.number, self.status));
        let target = if self.in_container { " · Dev Container" } else { "" };
        ui.label(format!("{} · {}{target}", self.provider.label(), self.kind));
        let mut stamp = self.finished.format("%Y-%m-%d %H:%M:%S").to_string();
        if let Some(duration) = self.elapsed {
            if duration.as_secs() == 0 {
                stamp.push_str(&format!(" · {} ms", duration.as_millis()));
            } else {
                stamp.push_str(&format!(" · {:.2} s", duration.as_secs_f64()));
            }
        }
        ui.weak(stamp);
        ui.label(self.counts_label());
        if !self.runner_error.is_empty() {
            ui.weak("Runner output · excerpt");
            ui.add(
                Label::new(RichText::new(self.runner_error.as_ref()).color(state.palette.error_fg))
                    .wrap(),
            );
        }
        if !self.coverage_error.is_empty() {
            ui.colored_label(
                state.palette.warning_fg,
                format!("Coverage · {}", self.coverage_error),
            );
        }
        if self.incomplete {
            ui.colored_label(
                state.palette.warning_fg,
                "Runner output was truncated. Some results may be missing.",
            );
        }
        let omitted = self.counts.total() - self.rows.len();
        if omitted != 0 {
            ui.weak(format!(
                "{omitted} details omitted by history limits. Failures are saved first."
            ));
        }
    }
}

impl View {
    fn compare<'a>(
        &mut self,
        ui: &mut Ui,
        run: &Run,
        older: impl Iterator<Item = &'a Run> + Clone,
    ) -> bool {
        let previous = self.comparison.as_ref().map(|c| c.baseline);
        let mut choice = previous.filter(|&number| {
            run.number == self.number && older.clone().any(|r| r.number == number)
        });
        if !run.rows.is_empty() && older.clone().next().is_some() {
            if older.clone().any(|base| run.accepts(base)) {
                ui.horizontal_wrapped(|ui| {
                    ui.weak("Compare to");
                    for base in older.filter(|base| run.accepts(base)) {
                        if ui
                            .selectable_label(
                                choice == Some(base.number),
                                format!("#{}", base.number),
                            )
                            .on_hover_text(format!("{} · {}", base.title(), base.kind))
                            .clicked()
                        {
                            choice = Some(base.number);
                            self.comparison = Comparison::new(run, base);
                        }
                    }
                    if choice.is_some()
                        && ui.small_button("Off").on_hover_text("Stop comparing").clicked()
                    {
                        choice = None;
                    }
                });
            } else if run.in_container {
                ui.weak("Comparison unavailable for container runs.");
            } else {
                ui.weak("No earlier results for this folder and runner.");
            }
        }
        if choice.is_none() {
            self.comparison = None;
            self.changed_only = false;
        }
        if let Some(c) = &self.comparison {
            ui.label(format!("{} compared · {} changed", c.paired, c.changed));
            ui.label(format!("Regressions {} · Fixed {}", c.regressions, c.fixed));
            let unpaired = run.counts.total() - c.paired;
            if c.partial || unpaired != 0 || c.unpaired_base != 0 {
                ui.weak(format!("Unpaired · {unpaired} here · {} in baseline", c.unpaired_base));
                if c.partial {
                    ui.weak("Partial results. Only saved pairs are compared.");
                }
            }
        }
        previous != choice
    }

    fn filter(&mut self, run: &Run) {
        let query = self.query.trim().to_lowercase();
        self.matches.clear();
        for (index, row) in run.rows.iter().enumerate() {
            if self.failed_only && row.status != Status::Failed {
                continue;
            }
            if self.changed_only
                && !self
                    .comparison
                    .as_ref()
                    .is_some_and(|c| c.prior[index].is_some_and(|before| before != row.status))
            {
                continue;
            }
            if query.is_empty()
                || [&row.name, &row.group, &row.message]
                    .iter()
                    .any(|value| value.to_lowercase().contains(&query))
            {
                self.matches.push(index);
            }
        }
        if self.number != run.number
            || self.selected.is_none_or(|i| self.matches.binary_search(&i).is_err())
        {
            self.selected = self.matches.first().copied();
        }
        self.number = run.number;
    }

    fn results(&mut self, ui: &mut Ui, state: &mut VsrAppState, run: &Run, compare_changed: bool) {
        let changed = ui
            .add(
                TextEdit::singleline(&mut self.query)
                    .hint_text("Search tests and messages")
                    .char_limit(256)
                    .desired_width(ui.available_width()),
            )
            .changed();
        let mut reset_scroll = compare_changed || changed || self.number != run.number;
        if self.comparison.is_some() {
            reset_scroll |= ui.checkbox(&mut self.changed_only, "Changed only").changed();
        }
        reset_scroll |= ui.checkbox(&mut self.failed_only, "Failed only").changed();
        if reset_scroll {
            self.filter(run);
        }
        if self.matches.is_empty() {
            ui.weak("No matching saved tests.");
            return;
        }
        ui.weak(format!("{} of {} saved results", self.matches.len(), run.rows.len()));
        ui.scope(|ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            ui.spacing_mut().item_spacing = egui::vec2(4., 0.);
            let height = (ui.ctx().screen_rect().height() * 0.25).clamp(72., 320.);
            let mut list = ScrollArea::vertical().id_salt("history-results").max_height(height);
            if std::mem::take(&mut self.reveal) && !reset_scroll {
                list = list.vertical_scroll_offset(self.selected.unwrap_or_default() as f32 * 22.);
            } else if reset_scroll {
                list = list.vertical_scroll_offset(0.);
            }
            list.show_rows(ui, 22., self.matches.len(), |ui, range| {
                for &index in &self.matches[range] {
                    let row = &run.rows[index];
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), 22.),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let palette = &state.palette;
                            let (status, color) = match row.status {
                                Status::Failed => ("Failed", palette.error_fg),
                                Status::Passed => ("Passed", palette.git_added),
                                Status::Skipped => ("Skipped", palette.warning_fg),
                                Status::Missing | Status::Ready => ("No result", palette.muted_fg),
                            };
                            let before = self.comparison.as_ref().and_then(|c| c.prior[index]);
                            let status = match (before, row.status) {
                                (Some(Status::Passed), Status::Failed) => "Regression",
                                (Some(Status::Failed), Status::Passed) => "Fixed",
                                _ => status,
                            };
                            ui.label(RichText::new(status).size(11.).color(color));
                            let name = review::text(&row.name);
                            if ui
                                .selectable_label(self.selected == Some(index), name.as_ref())
                                .on_hover_text(name.as_ref())
                                .clicked()
                            {
                                self.selected = Some(index);
                            }
                        },
                    );
                }
            });
        });
        if let Some(index) = self.selected {
            ui.separator();
            if let Some(c) = &self.comparison {
                if let Some(old) = c.prior[index] {
                    ui.label(format!("#{} {old:?} → {:?}", c.baseline, run.rows[index].status));
                } else {
                    ui.weak("No comparable pair for this test.");
                }
            }
            run.rows[index].details(ui, state, run);
        }
    }
}

impl Row {
    fn details(&self, ui: &mut Ui, state: &mut VsrAppState, run: &Run) {
        if !self.group.is_empty() {
            ui.weak(review::text(&self.group).as_ref());
        }
        ui.add(Label::new(RichText::new(review::text(&self.name).as_ref()).strong()).wrap());
        if !self.message.is_empty() {
            let color = if self.status == Status::Failed {
                state.palette.error_fg
            } else {
                state.palette.warning_fg
            };
            ui.add(
                Label::new(RichText::new(review::text(&self.message).as_ref()).color(color)).wrap(),
            );
        }
        let Some(source) = &self.source else { return };
        let path = source.path.to_string_lossy();
        let path = review::text(&path);
        ui.add(Label::new(path.as_ref()).truncate()).on_hover_text(path.as_ref());
        if state.active_root() != Some(&run.root) {
            ui.weak("Switch to this folder to open its recorded location.");
            return;
        }
        let target = if self.failure_location { "Failure" } else { "Test" };
        if ui
            .link(format!("Go to {target} · line {}", source.line))
            .on_hover_text(
                "Open the recorded line in the current file. Its contents may have changed.",
            )
            .clicked()
        {
            if let Some(source) = run.resolve(state, source) {
                source.open(state);
                if state.overlay == Overlay::Testing {
                    state.overlay = Overlay::None;
                }
            } else {
                state.toast(
                    NotificationLevel::Warning,
                    "The recorded source is no longer available.",
                );
            }
        }
    }
}
