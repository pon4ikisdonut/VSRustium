//! Pair reported outcomes only. History owns no runner, command or raw test IDs.
use super::{Action, Case, Explorer, Provider, Run, Status, Target, TestId};
use crate::host::adapters::Controller;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Weak;

pub(super) type Key = [u8; 32];
// Shared target/suite prefixes can occur many times in one bounded report.
pub(super) const KEY_BUDGET: usize = 4 * 1024 * 1024;

pub(super) enum Origin {
    Local,
    Python(Key),
    Adapter(Weak<Controller>, u32),
}

impl Origin {
    pub(super) fn capture(model: &Explorer, action: &Action) -> Option<Self> {
        // A container route is not a stable session identifier across restarts.
        if model.in_container || model.route.is_some() {
            return None;
        }
        match model.provider {
            Provider::Extension => {
                let (controller, serial) =
                    model.adapter.history_profile(matches!(action, Action::Coverage(_)))?;
                Some(Self::Adapter(controller, serial))
            }
            Provider::Python | Provider::Pytest => {
                let python = model.python.trim();
                (python.len() <= super::MAX_PATH)
                    .then(|| Self::Python(Sha256::digest(python.as_bytes()).into()))
            }
            Provider::Node | Provider::Rust => Some(Self::Local),
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local, Self::Local) => true,
            (Self::Python(a), Self::Python(b)) => a == b,
            (Self::Adapter(a, x), Self::Adapter(b, y)) => x == y && a.ptr_eq(b),
            _ => false,
        }
    }
}

// Use the full structured identity before clipping or escaping display text.
// Length prefixes distinguish e.g. ["a › b"] from ["a", "b"].
pub(super) fn key(id: &TestId, case: &Case, old: Option<&Case>, budget: &mut usize) -> Option<Key> {
    if matches!(case.status, Status::Missing | Status::Ready)
        || case.node_duplicate
        || case.python_duplicate
        || old.is_some_and(|c| c.node_duplicate || c.python_duplicate)
    {
        return None;
    }
    let mut hash = Sha256::new();
    let mut field = |value: &[u8]| {
        *budget = budget.checked_sub(value.len() + 8)?;
        hash.update((value.len() as u64).to_le_bytes());
        hash.update(value);
        Some(())
    };
    match &id.target {
        Target::Python => {
            field(b"python")?;
            if let Some(source) = &case.source {
                field(source.path.as_os_str().as_encoded_bytes())?;
            }
        }
        Target::Cargo(target) => {
            field(b"cargo")?;
            for part in target.history_parts() {
                field(part)?;
            }
        }
        Target::Node { file, suite } => {
            field(b"node")?;
            field(file.as_bytes())?;
            for part in suite.iter() {
                field(part.as_bytes())?;
            }
        }
        Target::Extension { controller, parents } => {
            field(b"adapter")?;
            field(controller.as_bytes())?;
            for part in parents.iter() {
                field(part.as_bytes())?;
            }
        }
    }
    field(id.name.as_bytes())?;
    Some(hash.finalize().into())
}

impl Run {
    // History::bind already isolates workspace sessions. A baseline must
    // additionally belong to this runner and precede this run.
    pub(super) fn accepts(&self, base: &Run) -> bool {
        base.number < self.number
            && base.root == self.root
            && base.provider == self.provider
            && self.origin.as_ref().zip(base.origin.as_ref()).is_some_and(|(a, b)| a.same(b))
            && !base.rows.is_empty()
    }
}

pub(super) struct Comparison {
    pub baseline: u64,
    pub prior: Vec<Option<Status>>,
    pub paired: usize,
    pub changed: usize,
    pub regressions: usize,
    pub fixed: usize,
    pub unpaired_base: usize,
    pub partial: bool,
}

impl Comparison {
    pub(super) fn new(run: &Run, base: &Run) -> Option<Self> {
        if !run.accepts(base) {
            return None;
        }
        let earlier: BTreeMap<_, _> =
            base.rows.iter().filter_map(|r| Some((r.key?, r.status))).collect();
        let mut result = Self {
            baseline: base.number,
            prior: Vec::with_capacity(run.rows.len()),
            paired: 0,
            changed: 0,
            regressions: 0,
            fixed: 0,
            unpaired_base: base.counts.total(),
            partial: [run, base]
                .iter()
                .any(|r| r.incomplete || r.counts.total() != r.rows.len() || r.counts.missing != 0),
        };
        for row in &run.rows {
            let old = row.key.and_then(|key| earlier.get(&key).copied());
            result.prior.push(old);
            let Some(before) = old else { continue };
            result.paired += 1;
            result.unpaired_base -= 1;
            if before != row.status {
                result.changed += 1;
                match (before, row.status) {
                    (Status::Passed, Status::Failed) => result.regressions += 1,
                    (Status::Failed, Status::Passed) => result.fixed += 1,
                    _ => {}
                }
            }
        }
        Some(result)
    }
}
