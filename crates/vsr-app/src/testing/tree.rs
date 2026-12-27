//! Cached, virtualized test hierarchy. Filtering only changes the visible selection.
use super::{Cases, Provider, Source, Status, Target, TestId};
use crate::theme::ThemePalette;
use crate::ui::icons;
use egui::{Align, Button, Layout, RichText, ScrollArea, Ui};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Group(String, Option<String>),
    Test(TestId),
}

struct Row {
    key: Key,
    depth: usize,
    label: String,
}

#[derive(Default)]
pub(super) struct Tree {
    pub filter: String,
    pub failed: Vec<TestId>,
    pub matched: usize,
    rows: Vec<Row>,
    visible: Vec<usize>,
    collapsed: BTreeSet<Key>,
    selected: Option<usize>,
}

type Groups = BTreeMap<String, BTreeMap<Option<String>, Vec<(TestId, String)>>>;

fn path(provider: Provider, id: &TestId) -> (String, Option<String>, String) {
    let name = id.name.as_ref();
    if let Target::Node { file, suite } = &id.target {
        return (file.to_string(), (!suite.is_empty()).then(|| suite.join(" › ")), name.into());
    }
    if let Target::Cargo(target) = &id.target {
        let group = target.label();
        if !target.is_doc() {
            if let Some((module, function)) = name.rsplit_once("::") {
                return (group, Some(module.into()), function.into());
            }
        }
        return (group, None, name.into());
    }
    if provider == Provider::Pytest {
        if let Some((file, rest)) = name.split_once("::") {
            let code = rest.split_once('[').map_or(rest, |(prefix, _)| prefix);
            if let Some((class, _)) = code.rsplit_once("::") {
                return (file.into(), Some(class.into()), rest[class.len() + 2..].into());
            }
            return (file.into(), None, rest.into());
        }
    } else if let Some((parent, function)) = name.rsplit_once('.') {
        if let Some((module, class)) = parent.rsplit_once('.') {
            return (module.into(), Some(class.into()), function.into());
        }
        return (parent.into(), None, function.into());
    }
    ("Python".into(), None, name.into())
}

impl Tree {
    pub fn rebuild(&mut self, provider: Provider, tests: &Cases) {
        let filter = self.filter.to_lowercase();
        let selection = self.selected.map(|index| self.rows[index].key.clone());
        self.rows.clear();
        self.failed.clear();
        self.matched = 0;
        let mut groups = Groups::new();
        for (id, case) in tests {
            if case.status == Status::Failed {
                self.failed.push(id.clone());
            }
            let (group, class, label) = path(provider, id);
            if !filter.is_empty()
                && !id.name.to_lowercase().contains(&filter)
                && !group.to_lowercase().contains(&filter)
                && !class.as_deref().is_some_and(|s| s.to_lowercase().contains(&filter))
            {
                continue;
            }
            self.matched += 1;
            groups.entry(group).or_default().entry(class).or_default().push((id.clone(), label));
        }
        for (group, classes) in groups {
            let count: usize = classes.values().map(Vec::len).sum();
            self.rows.push(Row {
                key: Key::Group(group.clone(), None),
                depth: 0,
                label: format!("{group} ({count})"),
            });
            for (class, tests) in classes {
                let depth = if let Some(class) = class {
                    self.rows.push(Row {
                        key: Key::Group(group.clone(), Some(class.clone())),
                        depth: 1,
                        label: format!("{class} ({})", tests.len()),
                    });
                    2
                } else {
                    1
                };
                for (id, label) in tests {
                    self.rows.push(Row { key: Key::Test(id), depth, label });
                }
            }
        }
        self.selected = selection.and_then(|key| self.rows.iter().position(|row| row.key == key));
        self.update_visible();
    }

    fn update_visible(&mut self) {
        self.visible.clear();
        let mut hidden_below = usize::MAX;
        for (index, row) in self.rows.iter().enumerate() {
            if row.depth <= hidden_below {
                self.visible.push(index);
                hidden_below =
                    if self.collapsed.contains(&row.key) { row.depth } else { usize::MAX };
            }
        }
        if self.selected.is_some_and(|index| self.visible.binary_search(&index).is_err()) {
            self.selected = None;
        }
    }

    pub fn selected_test(&self) -> Option<&TestId> {
        match &self.rows.get(self.selected?)?.key {
            Key::Test(id) => Some(id),
            Key::Group(..) => None,
        }
    }

    pub fn has_selection(&self) -> bool {
        self.selected.is_some()
    }

    pub fn selected_ids(&self) -> Vec<TestId> {
        let Some(index) = self.selected else { return Vec::new() };
        if let Some(test) = self.selected_test() {
            return vec![test.clone()];
        }
        self.rows[index + 1..]
            .iter()
            .take_while(|r| r.depth > self.rows[index].depth)
            .filter_map(|row| match &row.key {
                Key::Test(id) => Some(id.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        palette: &ThemePalette,
        tests: &Cases,
        height: f32,
    ) -> Option<Source> {
        let mut toggle = None;
        let mut source = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2., 0.);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            ScrollArea::vertical().id_salt("tests").max_height(height).show_rows(
                ui,
                22.,
                self.visible.len(),
                |ui, range| {
                    for &index in &self.visible[range] {
                        let row = &self.rows[index];
                        let selected = self.selected == Some(index);
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), 22.),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.add_space(row.depth as f32 * 10.);
                                let response = match &row.key {
                                    Key::Group(..) => {
                                        let closed = self.collapsed.contains(&row.key);
                                        let arrow = if closed { '\u{eab6}' } else { '\u{eab4}' };
                                        let icon =
                                            RichText::new(arrow).font(icons::codicon_font(14.));
                                        if ui
                                            .add(Button::new(icon).frame(false))
                                            .on_hover_text(if closed {
                                                "Expand group"
                                            } else {
                                                "Collapse group"
                                            })
                                            .clicked()
                                        {
                                            toggle = Some(index);
                                        }
                                        ui.selectable_label(
                                            selected,
                                            RichText::new(&row.label).strong(),
                                        )
                                        .on_hover_text(&row.label)
                                    }
                                    Key::Test(id) => {
                                        let case = &tests[id];
                                        let (status, color) = match case.status {
                                            Status::Ready => ("Ready", palette.muted_fg),
                                            Status::Passed => ("Passed", palette.git_added),
                                            Status::Failed => ("Failed", palette.error_fg),
                                            Status::Skipped => ("Skipped", palette.warning_fg),
                                            Status::Missing => ("No result", palette.muted_fg),
                                        };
                                        ui.label(RichText::new(status).size(11.).color(color));
                                        ui.selectable_label(selected, &row.label)
                                            .on_hover_text(id.name.as_ref())
                                    }
                                };
                                if response.clicked() {
                                    self.selected = Some(index);
                                }
                                if response.double_clicked() {
                                    match &row.key {
                                        Key::Group(..) => toggle = Some(index),
                                        Key::Test(id) => source = tests[id].source.clone(),
                                    }
                                }
                            },
                        );
                    }
                },
            );
        });
        if let Some(index) = toggle {
            let key = &self.rows[index].key;
            if !self.collapsed.remove(key) {
                self.collapsed.insert(key.clone());
            }
            self.update_visible();
        }
        source
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Case;

    #[test]
    fn node_groups_keep_distinct_files_and_filter_on_nested_suite_names() {
        let test = |file: &str, suite: &[&str], name: &str| TestId {
            target: Target::Node {
                file: file.into(),
                suite: suite.iter().map(|s| s.to_string()).collect(),
            },
            name: name.into(),
        };
        let first = test("a.test.ts", &["outer", "nested"], "test [a]");
        let second = test("a.test.ts", &["outer", "nested"], "test [b]");
        let other = test("b.test.ts", &["outer", "nested"], "test [a]");
        let top = test("a.test.ts", &[], "test [a]");
        let cases = BTreeMap::from([
            (first.clone(), Case::default()),
            (second.clone(), Case::default()),
            (other.clone(), Case { status: Status::Failed, ..Case::default() }),
            (top, Case::default()),
        ]);
        let mut tree = Tree { filter: "nEstEd".into(), ..Tree::default() };
        tree.rebuild(Provider::Node, &cases);
        assert_eq!(tree.matched, 3);
        tree.selected = tree.rows.iter().position(|r| r.label == "outer › nested (2)");
        assert_eq!(tree.selected_ids(), [first.clone(), second]);
        tree.filter = "[a]".into();
        tree.rebuild(Provider::Node, &cases);
        assert_eq!(tree.selected_ids(), [first]);
        assert_eq!(tree.failed, [other]);
    }

    #[test]
    fn hierarchy_respects_exact_parameter_ids_and_visible_groups() {
        let test = |name: &str| TestId { target: Target::Python, name: name.into() };
        let first = test("file.py::Pair::test_a[a::b]");
        let second = test("file.py::Pair::test_a[c]");
        let other = test("file.py::Other::test_a[d]");
        let tests = BTreeMap::from([
            (first.clone(), Case::default()),
            (second.clone(), Case::default()),
            (other, Case { status: Status::Failed, ..Case::default() }),
        ]);
        let mut tree = Tree::default();
        tree.rebuild(Provider::Pytest, &tests);
        assert_eq!(tree.rows.len(), 6);
        tree.selected = tree.rows.iter().position(|row| row.label == "Pair (2)");
        assert_eq!(tree.selected_ids(), [first.clone(), second]);
        let key = tree.rows[tree.selected.unwrap()].key.clone();
        tree.collapsed.insert(key);
        tree.update_visible();
        assert_eq!(tree.visible.len(), 4);
        assert_eq!(tree.selected_ids().len(), 2);
        tree.filter = "a::b".into();
        tree.rebuild(Provider::Pytest, &tests);
        assert_eq!(tree.selected_ids(), [first]);
        assert_eq!(tree.failed.len(), 1);
    }
}
