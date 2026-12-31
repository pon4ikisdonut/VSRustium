//! Palette commands operate on the live explorer, never a saved History entry.
use super::{adapter, Action, Context, Explorer, NotificationLevel, Provider, Status, VsrAppState};
use crate::state::ActivityView;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum RunCommand {
    All,
    Last,
    Failed,
    Cancel,
}

impl RunCommand {
    pub(crate) fn execute(self, state: &mut VsrAppState, ctx: &Context) {
        if crate::app::modal_input_active(state, ctx) {
            return;
        }
        let stored = super::explorer(state, ctx);
        let mut model = stored.lock().unwrap_or_else(|e| e.into_inner());
        // Check the session before accessing a previous run. Do not drain a
        // queued reply here: Cancel must still win until the next regular poll.
        model.reset_if_changed(state);
        model.history.hide();
        // Leave the palette (and thus Cancel) available throughout the run.
        state.active_view = ActivityView::Testing;
        state.sidebar_visible = true;
        self.dispatch(&mut model, state, ctx);
        ctx.request_repaint();
    }

    pub(super) fn dispatch(self, model: &mut Explorer, state: &mut VsrAppState, ctx: &Context) {
        match self.resolve(model, state) {
            Ok(Some(action)) => model.submit(state, ctx, action),
            Ok(None) => model.stop(),
            Err(reason) => {
                // A rejected command is not a new test result. In particular,
                // keep the last run summary visible when no failures remain.
                if model.pending.is_none() && (model.output_run.is_none() || model.auto.stale()) {
                    model.status = reason;
                }
                state.toast(NotificationLevel::Warning, reason);
            }
        }
    }

    fn resolve(
        self,
        model: &Explorer,
        state: &VsrAppState,
    ) -> Result<Option<Action>, &'static str> {
        if state.active_root() != Some(&model.root) {
            return Err("Open a workspace folder first.");
        }
        if self == Self::Cancel {
            let pending = model.pending.as_ref().ok_or("No test run is active.")?;
            if matches!(pending.action, Action::Discover) && model.continuous.is_none() {
                return Err("Discovery is active. Use Cancel in Test Explorer to stop it.");
            }
            if pending.cancel.is_none() {
                return Err("Already cancelling the test run.");
            }
            return Ok(None);
        }
        if model.pending.is_some() || model.coverage.importing() {
            return Err("Wait for the current test operation.");
        }
        if state.remote.is_mounted() || model.route.as_ref() != model.route(state) {
            return Err("Choose a local test folder and confirm the test profile.");
        }
        if !model.trusted {
            return Err("Trust this folder and profile in Test Explorer before running tests.");
        }
        if !model.can_start() {
            return Err("Choose a Python interpreter.");
        }
        if self != Self::All && model.auto.stale() {
            return Err("Saved files changed. Discover tests again before rerunning.");
        }
        let extension = model.provider == Provider::Extension;
        if extension && !adapter::can_run(model, state) {
            return Err("Wait for the adapter, choose a Run profile and Discover tests.");
        }
        let action = match self {
            Self::Cancel => unreachable!(),
            Self::All => Action::All,
            Self::Failed => {
                if model.tree.failed.is_empty()
                    || (extension && !model.adapter.any(model.tree.failed.iter(), false))
                {
                    return Err("No failed tests for this profile.");
                }
                Action::Selected(model.tree.failed.clone())
            }
            Self::Last => {
                let last =
                    model.last.as_ref().ok_or("No previous run for this folder and profile.")?;
                // Selected groups and coverage store their exact IDs. Never
                // rebuild from today's filter, selection, or the visible rows.
                if let Action::Selected(ids) = last {
                    if ids.is_empty()
                        || ids.iter().any(|id| {
                            model.tests.get(id).is_none_or(|case| case.status == Status::Missing)
                                || (extension && !model.adapter.allows(id, false))
                        })
                    {
                        return Err(
                            "The previous selection changed. Discover and select tests again.",
                        );
                    }
                }
                last.clone()
            }
        };
        Ok(Some(action))
    }
}

impl Explorer {
    pub(super) fn submit(&mut self, state: &mut VsrAppState, ctx: &Context, action: Action) {
        if self.provider == Provider::Extension {
            // Explicit discovery, coverage and reruns revoke the on-save plan.
            self.stop_continuous();
            adapter::start(self, state, action);
        } else {
            self.start(state, ctx, action);
        }
    }
}
