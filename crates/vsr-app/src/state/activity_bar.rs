//! Workspace-local pins. Never persist contributed view names, actions or icons.
use super::ActivityView;
use serde::{Deserialize, Deserializer, Serialize};
use ActivityView::{Debug, Explorer, Extensions, Search, SourceControl, Testing};

const BUILTINS: [ActivityView; 6] = [Explorer, Search, SourceControl, Debug, Extensions, Testing];
type Pins = [(ActivityView, bool); BUILTINS.len()];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub(crate) struct Layout(Pins);

impl Default for Layout {
    fn default() -> Self {
        Self(BUILTINS.map(|view| (view, true)))
    }
}

// A damaged or incompatible preference must never block draft recovery.
impl<'de> Deserialize<'de> for Layout {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(d)?;
        Ok(serde_json::from_value::<Pins>(value)
            .ok()
            .filter(|items| {
                items.iter().any(|(_, pinned)| *pinned)
                    && BUILTINS.iter().all(|v| items.iter().any(|(item, _)| item == v))
            })
            .map(Self)
            .unwrap_or_default())
    }
}

impl Layout {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub(crate) fn items(self) -> impl Iterator<Item = (ActivityView, bool)> + Clone {
        self.0.into_iter()
    }

    pub(crate) fn pinned(self) -> impl Iterator<Item = ActivityView> {
        self.items().filter_map(|(view, pinned)| pinned.then_some(view))
    }

    /// A command can show an unpinned view temporarily. Reopening the bar or
    /// hiding its active icon should return to a view that is still pinned.
    pub(crate) fn visible_view(self, current: ActivityView) -> ActivityView {
        if current == ActivityView::ExtensionViews || self.pinned().any(|v| v == current) {
            current
        } else if self.pinned().any(|v| v == Explorer) {
            Explorer
        } else {
            self.pinned().next().unwrap_or_default()
        }
    }

    pub(crate) fn toggle(&mut self, view: ActivityView) {
        let last = self.pinned().count() == 1;
        if let Some((_, pin)) = self.0.iter_mut().find(|(v, _)| *v == view) {
            if !last || !*pin {
                *pin = !*pin;
            }
        }
    }

    pub(crate) fn move_to(&mut self, source: ActivityView, target: ActivityView) {
        let index = |view| self.items().position(|(v, _)| v == view);
        let (Some(from), Some(to)) = (index(source), index(target)) else { return };
        if from == to {
            return;
        }
        if from < to {
            self.0[from..=to].rotate_left(1);
        } else {
            self.0[to..=from].rotate_right(1);
        }
        self.0[to].1 = true;
    }
}
