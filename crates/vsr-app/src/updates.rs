//! Desktop-only stable release notifications. Installation remains an explicit, external step.
mod compare;
pub(crate) mod manifest;
mod policy;
#[cfg(test)]
mod tests;
mod transport;

use crate::{state::Overlay, VsrAppState};
use egui::{Align2, Context, Id, RichText, Stroke};
use policy::{Download, Offer, Outcome, Report, Request};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;
use vsr_core::NotificationLevel;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const START_DELAY: Duration = Duration::from_secs(5);

/// Names are derived only from a parsed stable version and a known target.
/// Both the notification and the offline manifest use this same catalog.
#[derive(Clone, Copy)]
enum ReleaseFile {
    Windows,
    Standalone,
    Deb,
    Arch,
    AppImage,
    MacArm,
    MacIntel,
}

impl ReleaseFile {
    fn name(self, version: &semver::Version) -> String {
        match self {
            Self::Windows => format!("vsrustium-{version}-windows-x86_64.zip"),
            Self::Standalone => "vsr-app".into(),
            Self::Deb => format!("vsrustium_{version}_amd64.deb"),
            Self::Arch => format!("vsrustium-{version}-1-x86_64.pkg.tar.zst"),
            Self::AppImage => format!("vsrustium-{version}-x86_64.AppImage"),
            Self::MacArm => format!("vsrustium-{version}-macos-arm64.zip"),
            Self::MacIntel => format!("vsrustium-{version}-macos-x86_64.zip"),
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn package_label() -> &'static str {
    Download::for_host().label()
}

fn repaint_at_deadline(ctx: &Context, remaining: Duration) {
    // egui subtracts a predicted frame from delayed repaints. Without this
    // allowance a sub-frame wait causes immediate retries until the timer fires.
    let lead = ctx.input(|i| Duration::try_from_secs_f32(i.predicted_dt).unwrap_or_default());
    ctx.request_repaint_after(remaining.saturating_add(lead));
}

pub(crate) fn request(ctx: &Context) {
    ctx.data_mut(|d| d.insert_temp(Id::new("check-for-update"), true));
    ctx.request_repaint();
}

pub(crate) fn settings_changed(ctx: &Context) {
    ctx.data_mut(|d| d.insert_temp(Id::new("update-policy-changed"), true));
    ctx.request_repaint();
}

struct Job {
    rx: oneshot::Receiver<anyhow::Result<Report>>,
    // Disconnecting this sender cancels curl. Replacing the receiver also discards late results.
    _cancel: oneshot::Sender<()>,
    automatic: bool,
}

#[derive(Default)]
pub(crate) struct Controller {
    due: Option<Instant>,
    job: Option<Job>,
    offer: Option<Box<Offer>>,
    comparison: compare::Comparison,
    show_notes: bool,
    queued_manual: bool,
}

impl Controller {
    fn start(&mut self, state: &VsrAppState, ctx: &Context, request: Request) {
        self.comparison = compare::Comparison::Idle;
        let automatic = matches!(request, Request::Automatic);
        let (tx, rx) = oneshot::channel();
        let (stop, cancel) = oneshot::channel();
        let paths = state.paths.clone();
        let runtime = state.runtime.handle().clone();
        let repaint = ctx.clone();
        self.job = Some(Job { rx, _cancel: stop, automatic });
        state.runtime.spawn_blocking(move || {
            if tx.is_closed() {
                return;
            }
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            let result = policy::check(
                &paths,
                request,
                now,
                VERSION,
                Download::for_host(),
                &mut transport::Github { runtime, cancel },
            );
            if tx.send(result).is_ok() {
                repaint.request_repaint();
            }
        });
    }

    fn poll(&mut self, state: &mut VsrAppState, now: Instant) {
        let Some(job) = self.job.as_mut() else { return };
        let report = match job.rx.try_recv() {
            Ok(Ok(report)) => report,
            Err(oneshot::error::TryRecvError::Empty) => return,
            result => {
                let error = match result {
                    Ok(Err(err)) => err.to_string(),
                    _ => "Update worker stopped".into(),
                };
                Report { outcome: Outcome::Failed(error), wait: 900 }
            }
        };
        let automatic = job.automatic;
        self.job = None;
        self.due = Some(now + Duration::from_secs(report.wait));
        let message = match report.outcome {
            Outcome::Offered(offer) => {
                self.offer = Some(offer);
                self.show_notes = false;
                self.queued_manual = false;
                return;
            }
            Outcome::Quiet => return,
            Outcome::Failed(error) => {
                if automatic {
                    state.log_buffer.push_info("updates", error);
                } else {
                    state.toast(NotificationLevel::Error, format!("Updates: {error}"));
                }
                return;
            }
            Outcome::Saved => {
                self.offer = None;
                "Update preference saved"
            }
            Outcome::Busy => {
                "An update check or offer is active in another window. Try again later."
            }
            Outcome::Disabled => "Updates are disabled. Change Update: Mode in User settings.",
            Outcome::Current => "VSRustium is up to date.",
            Outcome::Unavailable => "No published VSRustium release is available.",
            Outcome::RateLimited => {
                "GitHub is limiting requests. VSRustium will respect the retry interval."
            }
        };
        if !automatic {
            state.toast(NotificationLevel::Info, message);
        }
    }

    pub(crate) fn update(&mut self, state: &mut VsrAppState, ctx: &Context) {
        let now = Instant::now();
        let (changed, manual) = ctx.data_mut(|d| {
            (
                d.remove_temp::<bool>(Id::new("update-policy-changed")).unwrap_or_default(),
                d.remove_temp::<bool>(Id::new("check-for-update")).unwrap_or_default(),
            )
        });
        if state.should_quit {
            *self = Self::default();
            return;
        }
        if changed {
            *self = Self::default();
        }
        self.poll(state, now);
        self.comparison.poll();
        if manual {
            if self.offer.as_ref().is_some_and(|o| o.pending) && self.job.is_none() {
                self.offer = None;
                self.queued_manual = true;
            } else if self.offer.is_some() {
                self.show_notes = true;
            } else if self.job.as_ref().is_none_or(|j| j.automatic) {
                self.queued_manual = true;
                state.toast(NotificationLevel::Info, "Checking for VSRustium updates…");
            }
        }
        if self.job.is_none() && self.offer.is_none() {
            if std::mem::take(&mut self.queued_manual) {
                self.start(state, ctx, Request::Manual);
            } else if matches!(
                state.settings.extra.get("update.mode").and_then(|m| m.as_str()),
                Some("manual" | "none")
            ) {
                // Avoid scheduling a desktop frame just to learn that checks are off.
                // The worker still checks the profile on disk before any request.
                self.due = None;
            } else {
                let due = *self.due.get_or_insert(now + START_DELAY);
                if now >= due {
                    self.start(state, ctx, Request::Automatic);
                } else {
                    repaint_at_deadline(ctx, due - now);
                }
            }
        }
        if state.overlay != Overlay::None {
            return;
        }
        if let Some(offer) = self.offer.as_ref() {
            match notification(
                ctx,
                &state.palette,
                offer,
                &mut self.show_notes,
                self.job.is_none(),
                &self.comparison,
            ) {
                Action::Save(pref) => self.start(state, ctx, pref),
                Action::Compare(expected) => self.comparison.choose(state, ctx, expected),
                Action::CancelComparison => self.comparison = compare::Comparison::Idle,
                Action::Dismiss => {
                    self.offer = None;
                    self.comparison = compare::Comparison::Idle;
                    ctx.request_repaint();
                }
                Action::None => {}
            }
        }
    }
}

enum Action {
    None,
    Compare(compare::Expected),
    CancelComparison,
    Save(Request),
    Dismiss,
}

fn notification(
    ctx: &Context,
    palette: &crate::theme::ThemePalette,
    offer: &Offer,
    show_notes: &mut bool,
    enabled: bool,
    comparison: &compare::Comparison,
) -> Action {
    let mut action = Action::None;
    egui::Area::new(Id::new("update-offer"))
        .order(egui::Order::Foreground)
        .movable(false)
        .anchor(Align2::RIGHT_BOTTOM, [-14., -36.])
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .fill(palette.side_bar_bg)
                .stroke(Stroke::new(1.0_f32, palette.border))
                .inner_margin(14)
                .show(ui, |ui| {
                    ui.set_width((ctx.screen_rect().width() - 66.).clamp(224., 414.));
                    ui.spacing_mut().item_spacing.y = 7.;
                    ui.horizontal(|ui| {
                        ui.strong("VSRustium update available");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(enabled, egui::Button::new("×").frame(false))
                                .on_hover_text("Dismiss")
                                .clicked()
                            {
                                action = Action::Dismiss;
                            }
                        });
                    });
                    // Bound the details separately so Dismiss and the release
                    // actions remain reachable in small windows.
                    egui::ScrollArea::vertical()
                        .id_salt("offer-details")
                        .max_height((ctx.screen_rect().height() - 179.).clamp(55., 460.))
                        .show(ui, |ui| {
                            ui.label(format!(
                                "Installed {VERSION}    →    Latest {}",
                                offer.version
                            ));
                            if offer.pending {
                                ui.label(format!(
                                    "{} is not available yet.",
                                    offer.download.label()
                                ));
                            } else if let Some(size) = offer.size {
                                let kind = offer.download.label();
                                ui.weak(format!("{kind}  ·  {:.1} MiB", size as f64 / 1048576.));
                            } else {
                                ui.weak(
                                    "See the release page for packages and build instructions.",
                                );
                            }
                            if offer.skipped {
                                ui.label("You skipped this version.");
                            }
                            if let Some(expected) = offer.comparison() {
                                comparison.show(ui, &expected, enabled, &mut action);
                            }
                            if !offer.release.notes.is_empty() {
                                if ui
                                    .link(if *show_notes {
                                        "Hide release notes"
                                    } else {
                                        "Show release notes"
                                    })
                                    .clicked()
                                {
                                    *show_notes = !*show_notes;
                                }
                                if *show_notes {
                                    ui.add(
                                        egui::Label::new(&offer.release.notes)
                                            .wrap()
                                            .selectable(true),
                                    );
                                }
                            }
                        });
                    ui.add_enabled_ui(enabled, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let (bg, fg) = (
                                palette.list_active_selection_bg,
                                palette.list_active_selection_fg,
                            );
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("View Release").color(fg))
                                        .fill(bg),
                                )
                                .clicked()
                            {
                                ctx.open_url(egui::OpenUrl::new_tab(offer.release.url()));
                            }
                            if offer.pending && ui.button("Check Again").clicked() {
                                request(ctx);
                            }
                            if offer.skipped {
                                if ui.button("Stop Skipping").clicked() {
                                    action = Action::Save(Request::Unskip(offer.version.clone()));
                                }
                            } else if !offer.pending {
                                if ui
                                    .button("Remind Me Later")
                                    .on_hover_text("Remind me tomorrow")
                                    .clicked()
                                {
                                    action = Action::Save(Request::Remind(offer.version.clone()));
                                }
                                if ui.button("Skip This Version").clicked() {
                                    action = Action::Save(Request::Skip(offer.version.clone()));
                                }
                            }
                        });
                    });
                });
        });
    action
}
