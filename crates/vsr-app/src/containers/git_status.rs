//! Manual, read-only snapshot for a selected Dev Container. This has no
//! connection to the local SCM model or the terminal routing preference.
mod check;
#[cfg(all(test, target_os = "linux"))]
mod live;
mod parse;
#[cfg(test)]
mod tests;

use super::{language::Mount, Action, Dialog, Intent, Reply, Route};
use crate::{state::VsrAppState, ui::review::text};
use check::Plan;
use egui::{Context, Ui};
use parse::Snapshot;
use std::path::Path;
use std::sync::Weak;
use std::time::{Duration, Instant};

const TTL: Duration = Duration::from_secs(60);
const STALE: &str = "Container Git check expired or the selection changed. Review again.";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    route: Route,
    mount: Mount,
}

pub(super) enum Step {
    Review,
    Run,
}

pub(super) struct Panel {
    plan: Plan,
    session: Weak<()>,
    checked: Instant,
    snapshot: Option<Snapshot>,
}

fn row(ui: &mut Ui, value: &str) {
    ui.add(egui::Label::new(value).truncate()).on_hover_text(value);
}

impl Snapshot {
    fn show(&self, ui: &mut Ui) {
        row(ui, &format!("HEAD  {}", self.head));
        let mut clean = true;
        for (label, paths) in [
            ("Staged", &self.staged),
            ("Worktree", &self.worktree),
            ("Conflicts", &self.conflicts),
            ("Untracked", &self.untracked),
        ] {
            if !paths.is_empty() {
                clean = false;
                ui.strong(format!("{label} ({})", paths.len()));
                let height =
                    ui.text_style_height(&egui::TextStyle::Body).max(ui.spacing().interact_size.y);
                egui::ScrollArea::vertical()
                    .id_salt(("container-git", label))
                    .max_height(180.)
                    .auto_shrink([false, true])
                    .show_rows(ui, height, paths.len(), |ui, range| {
                        for path in &paths[range] {
                            row(ui, path);
                        }
                    });
            }
        }
        if clean {
            ui.label("No changes reported in this snapshot.");
        }
    }
}

impl Panel {
    fn matches(&self, state: &VsrAppState, target: &Target) -> bool {
        state.git.valid(&self.session)
            && self.plan.target == *target
            && self.checked.elapsed() < TTL
    }

    fn show(&self, ui: &mut Ui) -> Option<Intent> {
        ui.ctx().request_repaint_after(TTL.saturating_sub(self.checked.elapsed()));
        let target = &self.plan.target;
        let instance = &self.plan.instance;
        ui.strong(if self.snapshot.is_some() {
            "Container Git snapshot"
        } else {
            "Review container Git"
        });
        row(ui, &format!("ID  {}", target.route.id));
        row(ui, &format!("Started  {} · PID {}", text(&instance.started), instance.pid));
        row(ui, &text(&target.route.root.to_string_lossy()));
        row(ui, &format!("→ {}", text(&target.mount.folder)));
        row(ui, &format!("User  {}", text(&target.mount.user)));
        ui.weak("Saved files only. Submodules hidden. System and global Git settings excluded.");
        let mut intent = Some(Intent::None);
        if let Some(snapshot) = &self.snapshot {
            ui.weak("One-time result. Check again after edits or a restart.");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Check Git Status…").clicked() {
                    intent = Some(Intent::Git(Step::Review));
                }
                if ui.button("Dismiss").clicked() {
                    intent = None;
                }
            });
            snapshot.show(ui);
        } else {
            row(ui, &text(&self.plan.endpoint));
            ui.label("Docker exec will run /usr/bin/stat and /usr/bin/git (config key names and status) with env and timeout. No fetch or index refresh requested.");
            ui.label("Only continue if you trust this container and repository. Container programs can run code and modify mounted files.");
            ui.horizontal_wrapped(|ui| {
                if ui.button("Run Git Status").clicked() {
                    intent = Some(Intent::Git(Step::Run));
                }
                if ui.button("Cancel").clicked() {
                    intent = None;
                }
            });
        }
        intent
    }
}

impl Dialog {
    fn git_target(&self, state: &VsrAppState, root: &Path) -> Result<Target, String> {
        if state.remote.is_mounted()
            || state.workspace_file.is_some()
            || state.folders.len() != 1
            || state.folders[0].0 != root
            || state.workspace_root.as_deref() != Some(root)
            || state.active_root().is_none_or(|p| p != root)
        {
            return Err("Open a single local project folder to check container Git.".into());
        }
        let config = self.config.as_ref().ok_or(STALE)?;
        let id = self.selected.as_deref().ok_or(STALE)?;
        if !self.trust
            || self.confirm.is_some()
            || !self.list.as_ref().is_some_and(|list| Action::Route.allowed(list, Some(id)))
        {
            return Err(STALE.into());
        }
        if state.conflict_states.contains_key(&config.path)
            || state.tabs.iter().any(|t| t.is_dirty() && t.file_path() == Some(&config.path))
        {
            return Err("Save the container configuration and reload to check Git.".into());
        }
        let route = Route::connect(root, id, config)?;
        let mount = config.language.clone()?;
        if ["/usr", "/usr/bin", "/bin", "/lib", "/lib64", "/etc", "/dev", "/proc"]
            .contains(&mount.folder.as_str())
        {
            return Err("The project mount must not replace container system tools.".into());
        }
        Ok(Target { route, mount })
    }

    pub(super) fn git_controls(&mut self, ui: &mut Ui, state: &VsrAppState, root: &Path) -> Intent {
        if !cfg!(target_os = "linux")
            || self.job.is_some()
            || self.confirm.is_some()
            || !self
                .list
                .as_ref()
                .is_some_and(|list| Action::Route.allowed(list, self.selected.as_deref()))
        {
            self.git = None;
            return Intent::None;
        }
        ui.separator();
        let target = self.git_target(state, root);
        if let Some(panel) = &self.git {
            if target.as_ref().is_ok_and(|t| panel.matches(state, t)) {
                if let Some(intent) = panel.show(ui) {
                    return intent;
                }
                self.git = None;
                return Intent::None;
            }
            self.git = None;
            self.error = Some(STALE.into());
        }
        let response = ui.add_enabled(target.is_ok(), egui::Button::new("Check Git Status…"));
        if let Err(reason) = target {
            response.on_disabled_hover_text(text(&reason).into_owned());
        } else if response.clicked() {
            return Intent::Git(Step::Review);
        }
        Intent::None
    }

    pub(super) fn inspect_git(
        &mut self,
        state: &VsrAppState,
        ctx: &Context,
        root: &Path,
        step: Step,
    ) {
        if self.job.is_some() || !cfg!(target_os = "linux") {
            return;
        }
        self.language_review = None;
        self.ports = None;
        self.error = None;
        let previous = self.git.take();
        let target = match self.git_target(state, root) {
            Ok(t) => t,
            Err(reason) => {
                self.error = Some(text(&reason).into_owned());
                return;
            }
        };
        let approved = match step {
            Step::Review => None,
            Step::Run => {
                let Some(panel) =
                    previous.filter(|p| p.snapshot.is_none() && p.matches(state, &target))
                else {
                    self.error = Some(STALE.into());
                    return;
                };
                Some(panel.plan)
            }
        };
        let session = state.git.session();
        let (mut tx, rx) = tokio::sync::oneshot::channel();
        self.job = Some(rx);
        let ctx = ctx.clone();
        state.runtime.spawn(async move {
            let check = async {
                let (plan, snapshot) = if let Some(plan) = approved {
                    let result = plan.status(&session).await?;
                    (plan, Some(result))
                } else {
                    (target.inspect().await?, None)
                };
                Ok(Reply::Git(Box::new(Panel { plan, session, checked: Instant::now(), snapshot })))
            };
            tokio::select! {
                biased;
                _ = tx.closed() => (),
                result = tokio::time::timeout(Duration::from_secs(25), check) => {
                    let reply = result.unwrap_or_else(|_| Err("Container Git check timed out after 25 seconds.".into()));
                    if tx.send(reply).is_ok() {
                        ctx.request_repaint();
                    }
                }
            }
        });
    }

    pub(super) fn receive_git(&mut self, state: &VsrAppState, root: &Path, panel: Box<Panel>) {
        if self.git_target(state, root).is_ok_and(|t| panel.matches(state, &t)) {
            self.git = Some(panel);
        } else {
            self.git = None;
            self.error = Some(STALE.into());
        }
    }
}
