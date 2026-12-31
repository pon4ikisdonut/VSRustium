//! Cached, virtualized test hierarchy. Filtering only changes the visible selection.
mod filter;
use super::{adapter::Live, Case, Cases, Provider, Source, Status, Target, TestId};
use crate::theme::ThemePalette;
use crate::ui::icons;
use egui::{Align, Button, Layout, RichText, ScrollArea, Ui};
use filter::Filter;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

// Queued and running belong to the extension preview, never to saved Cases.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Badge {
    Result(Status),
    Queued,
    Running,
}

impl Badge {
    pub(super) fn style(self, palette: &ThemePalette) -> (&'static str, egui::Color32) {
        match self {
            Self::Running => ("Running", palette.accent),
            Self::Queued => ("Queued", palette.muted_fg),
            Self::Result(Status::Ready) => ("Ready", palette.muted_fg),
            Self::Result(Status::Passed) => ("Passed", palette.git_added),
            Self::Result(Status::Failed) => ("Failed", palette.error_fg),
            Self::Result(Status::Skipped) => ("Skipped", palette.warning_fg),
            Self::Result(Status::Missing) => ("No result", palette.muted_fg),
        }
    }
}

// Ancestors share the leaf's names. Identify them by the prefix alone, so
// filtering out the first child cannot change the selection or collapse state.
#[derive(Clone, Default)]
struct Suite {
    names: Arc<[String]>,
    depth: usize,
}

impl Suite {
    fn path(&self) -> &[String] {
        &self.names[..self.depth]
    }
}

impl PartialEq for Suite {
    fn eq(&self, other: &Self) -> bool {
        self.path() == other.path()
    }
}

impl Eq for Suite {}

impl PartialOrd for Suite {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Suite {
    fn cmp(&self, other: &Self) -> Ordering {
        self.path().cmp(other.path())
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Group(Arc<str>, Suite),
    Test(TestId),
}

struct Row {
    key: Key,
    depth: usize,
    label: String,
}

#[derive(Default)]
pub(super) struct Tree {
    // One active file, invalidated by a new catalog or committed results.
    // Filtering and collapsing rows leave the underlying tests unchanged.
    pub(super) gutter: Option<Arc<super::Gutter>>,
    pub filter: String,
    query: Filter,
    pub failed: Vec<TestId>,
    pub matched: usize,
    rows: Vec<Row>,
    visible: Vec<usize>,
    collapsed: BTreeSet<Key>,
    selected: Option<usize>,
    // A provisional badge can hide a selection until the run is validated.
    suspended: Option<Key>,
}

type Groups = BTreeMap<Arc<str>, BTreeMap<Arc<[String]>, Vec<(TestId, String)>>>;

fn path(provider: Provider, id: &TestId, case: &Case) -> (Arc<str>, Arc<[String]>, String) {
    if let Target::Extension { controller, parents } = &id.target {
        return (controller.clone(), parents.clone(), case.label(id).to_owned());
    }
    if let Target::Node { file, suite } = &id.target {
        return (file.clone(), suite.clone(), id.name.to_string());
    }
    let (group, class, name) = module_path(provider, id);
    (group.into(), class.into_iter().collect(), name)
}

fn module_path(provider: Provider, id: &TestId) -> (String, Option<String>, String) {
    let name = id.name.as_ref();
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
        self.gutter = None;
        self.query = Filter::parse(&self.filter);
        self.build(provider, tests, None);
    }

    pub(super) fn refilter(&mut self, provider: Provider, tests: &Cases, live: Option<&Live>) {
        // Never revive a hidden selection after a deliberate query change.
        self.suspended = None;
        self.query = Filter::parse(&self.filter);
        self.build(provider, tests, live);
        self.suspended = None;
    }

    pub(super) fn progress(&mut self, provider: Provider, tests: &Cases, live: Option<&Live>) {
        if self.query.by_status() {
            self.build(provider, tests, live);
        }
    }

    fn build(&mut self, provider: Provider, tests: &Cases, live: Option<&Live>) {
        let filter = &self.query;
        let selection =
            self.selected.map(|index| self.rows[index].key.clone()).or(self.suspended.take());
        self.rows.clear();
        self.failed.clear();
        self.matched = 0;
        let mut groups = Groups::new();
        for (id, case) in tests {
            // Rerun Failed uses every validated failure, regardless of filter,
            // collapse or a provisional status reported by an adapter.
            if case.status == Status::Failed {
                self.failed.push(id.clone());
            }
            if filter.by_status()
                && !filter.accepts(
                    live.and_then(|run| run.state(id)).unwrap_or(Badge::Result(case.status)),
                )
            {
                continue;
            }
            let (group, suite, label) = path(provider, id, case);
            if !filter.matches(id, case, &group, &suite) {
                continue;
            }
            self.matched += 1;
            groups.entry(group).or_default().entry(suite).or_default().push((id.clone(), label));
        }
        // Ordered suite paths place each parent before its descendants.
        // Keep one open row per common prefix, even for suites with no direct tests.
        for (group, suites) in groups {
            let count: usize = suites.values().map(Vec::len).sum();
            let Some((first, _)) = suites.values().find_map(|members| members.first()) else {
                continue;
            };
            let title = tests[first].group_label(0, &group);
            self.rows.push(Row {
                key: Key::Group(group.clone(), Suite::default()),
                depth: 0,
                label: format!("{title} ({count})"),
            });
            let mut open: Vec<(usize, usize)> = Vec::new();
            let mut previous: Arc<[String]> = Arc::default();
            for (suite, members) in suites {
                let shared = previous.iter().zip(suite.iter()).take_while(|(a, b)| a == b).count();
                for (index, count) in open.drain(shared..) {
                    self.rows[index].label.push_str(&format!(" ({count})"));
                }
                for (i, name) in suite.iter().enumerate().skip(shared) {
                    let depth = i + 1;
                    let key = Key::Group(group.clone(), Suite { names: suite.clone(), depth });
                    open.push((self.rows.len(), 0));
                    let label = tests[&members[0].0].group_label(depth, name).to_owned();
                    self.rows.push(Row { key, depth, label });
                }
                for (_, count) in &mut open {
                    *count += members.len();
                }
                let depth = suite.len() + 1;
                for (id, label) in members {
                    self.rows.push(Row { key: Key::Test(id), depth, label });
                }
                previous = suite;
            }
            for (index, count) in open {
                self.rows[index].label.push_str(&format!(" ({count})"));
            }
        }
        self.selected =
            selection.as_ref().and_then(|key| self.rows.iter().position(|row| &row.key == key));
        if self.selected.is_none() && live.is_some() {
            self.suspended = selection;
        }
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

    pub(super) fn selected_row(&self) -> Option<usize> {
        self.selected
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
        live: Option<&super::adapter::Live>,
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
                                let indent = (ui.available_width() - 128.).max(0.);
                                ui.add_space((row.depth as f32 * 10.).min(indent));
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
                                        let (status, color) = live
                                            .and_then(|run| run.badge(id, palette))
                                            .unwrap_or_else(|| {
                                                Badge::Result(case.status).style(palette)
                                            });
                                        ui.label(RichText::new(status).size(11.).color(color));
                                        ui.selectable_label(selected, &row.label)
                                            .on_hover_text(id.name.as_ref())
                                    }
                                };
                                if response.clicked() {
                                    self.selected = Some(index);
                                    self.suspended = None;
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

    #[test]
    fn status_filter_keeps_matching_group_identity_and_the_complete_failure_set() {
        let test = |name: &str| TestId { target: Target::Python, name: name.into() };
        let first = test("file.py::Pair::test_a[case @failed]");
        let second = test("file.py::Pair::test_b");
        let third = test("file.py::Pair::test_c");
        let other = test("file.py::Other::test_a");
        let case = |status| Case { status, ..Case::default() };
        let mut tests = BTreeMap::from([
            (first.clone(), case(Status::Failed)),
            (second.clone(), case(Status::Skipped)),
            (third, case(Status::Passed)),
            (other.clone(), case(Status::Failed)),
        ]);
        let mut tree = Tree::default();
        tree.rebuild(Provider::Pytest, &tests);
        tree.selected = tree.rows.iter().position(|row| row.label == "Pair (3)");
        tree.collapsed.insert(tree.rows[tree.selected.unwrap()].key.clone());
        tree.filter = "@SKIPPED pair @failed !@passed".into();
        tree.rebuild(Provider::Pytest, &tests);
        assert_eq!(tree.visible.len(), 2);
        assert_eq!(tree.rows[tree.selected.unwrap()].label, "Pair (2)");
        assert_eq!(tree.selected_ids(), [first.clone(), second.clone()]);
        assert_eq!(tree.failed, [other.clone(), first.clone()]);
        tests.get_mut(&first).unwrap().status = Status::Passed;
        tree.rebuild(Provider::Pytest, &tests);
        assert_eq!(tree.selected_ids(), [second]);
        assert_eq!(tree.failed, [other]);
        tree.filter = "pair @failed".into();
        tree.rebuild(Provider::Pytest, &tests);
        assert_eq!(tree.matched, 0);
        assert!(!tree.has_selection());
        tree.filter = "@failed]".into();
        tree.rebuild(Provider::Pytest, &tests);
        assert_eq!(tree.matched, 1);
        assert!(tree.selected_ids().is_empty());
    }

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
        tree.selected = tree.rows.iter().position(|r| r.label == "nested (2)");
        assert_eq!(tree.rows[tree.selected.unwrap()].depth, 2);
        assert_eq!(tree.selected_ids(), [first.clone(), second]);
        tree.filter = "[a]".into();
        tree.rebuild(Provider::Node, &cases);
        assert_eq!(tree.selected_ids(), [first]);
        assert_eq!(tree.failed, [other]);
    }

    #[test]
    fn parent_owns_descendants_and_literal_separators_do_not_merge_groups() {
        let test = |suite: &[&str], name: &str| TestId {
            target: Target::Node {
                file: "services.test.ts".into(),
                suite: suite.iter().map(|s| s.to_string()).collect(),
            },
            name: name.into(),
        };
        let ping = test(&["api"], "ping");
        let add = test(&["api", "users"], "create");
        let del = test(&["api", "users", "admin"], "delete");
        let literal = test(&["api › users"], "create");
        let cases: Cases = [&ping, &add, &del, &literal]
            .into_iter()
            .map(|id| (id.clone(), Case::default()))
            .collect();
        let mut tree = Tree::default();
        tree.rebuild(Provider::Node, &cases);
        let rows: Vec<_> = tree.rows.iter().map(|r| (r.depth, r.label.as_str())).collect();
        assert_eq!(
            rows,
            [
                (0, "services.test.ts (4)"),
                (1, "api (3)"),
                (2, "ping"),
                (2, "users (2)"),
                (3, "create"),
                (3, "admin (1)"),
                (4, "delete"),
                (1, "api › users (1)"),
                (2, "create"),
            ]
        );
        tree.selected = Some(1);
        assert_eq!(tree.selected_ids(), [ping, add.clone(), del.clone()]);
        tree.selected = Some(7);
        assert_eq!(tree.selected_ids(), [literal]);
        tree.selected = Some(3);
        tree.collapsed.insert(tree.rows[3].key.clone());
        tree.update_visible();
        assert_eq!(tree.visible, [0, 1, 2, 3, 7, 8]);
        assert_eq!(tree.selected_ids(), [add, del.clone()]);
        // Hide the direct children so both ancestor keys now come from a
        // different leaf. Selection and collapse must survive that change.
        tree.filter = "delete".into();
        tree.rebuild(Provider::Node, &cases);
        assert_eq!(tree.visible, [0, 1, 2]);
        assert_eq!(tree.rows[1].label, "api (1)");
        assert_eq!(tree.rows[2].label, "users (1)");
        assert_eq!(tree.selected_ids(), [del]);
        tree.collapsed.insert(tree.rows[1].key.clone());
        tree.update_visible();
        assert_eq!(tree.visible, [0, 1]);
        assert!(!tree.has_selection());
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
