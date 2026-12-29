//! Desktop-only availability hints. Launches still resolve their own commands.
use super::{LspServerState, VsrAppState};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use tokio::sync::oneshot;
use vsr_lsp::{DiscoveredDebugAdapter, DiscoveredServer};

pub(super) const FALLBACK: &str = "lldb-dap";

pub(crate) struct Report {
    servers: Option<Vec<DiscoveredServer>>,
    adapters: Vec<DiscoveredDebugAdapter>,
}

#[derive(Default)]
pub(crate) enum Discovery {
    #[default]
    Deferred,
    Queued {
        initial: bool,
    },
    Scanning(oneshot::Receiver<Option<Report>>),
    Ready(Vec<DiscoveredDebugAdapter>),
    Failed,
}

impl Discovery {
    pub(crate) fn busy(&self) -> bool {
        !matches!(self, Self::Ready(_) | Self::Failed)
    }

    pub(crate) fn available(&self, command: &str) -> Option<bool> {
        let Self::Ready(entries) = self else { return None };
        entries.iter().find(|e| e.spec.command == command).map(|e| e.is_available())
    }

    pub(crate) fn rescan_adapters(&mut self, ctx: &egui::Context) {
        if !self.busy() {
            *self = Self::Queued { initial: false };
            ctx.request_repaint();
        }
    }
}

impl VsrAppState {
    pub(crate) fn poll_tool_discovery(&mut self, ctx: &egui::Context) {
        self.poll_tools_with(ctx, |initial| Report {
            servers: initial.then(vsr_lsp::discover_available_servers),
            adapters: vsr_lsp::discover_debug_adapters(),
        });
    }

    fn poll_tools_with(
        &mut self,
        ctx: &egui::Context,
        probe: impl FnOnce(bool) -> Report + Send + 'static,
    ) {
        match &mut self.tools {
            Discovery::Deferred => {
                self.tools = Discovery::Queued { initial: true };
                ctx.request_repaint();
            }
            Discovery::Queued { initial } => {
                let initial = *initial;
                let (tx, rx) = oneshot::channel();
                let repaint = self.repaint_cb.as_ref().map(Arc::downgrade);
                // A stale network mount can block metadata indefinitely.
                // Detach this one worker so runtime shutdown never joins it.
                let worker =
                    std::thread::Builder::new().name("tool-discovery".into()).spawn(move || {
                        // The worker owns its inputs and publishes no partial
                        // state. Wake an idle desktop even if the probe panics.
                        let report = catch_unwind(AssertUnwindSafe(|| probe(initial))).ok();
                        if tx.send(report).is_ok() {
                            if let Some(repaint) = repaint.and_then(|cb| cb.upgrade()) {
                                repaint();
                            }
                        }
                    });
                self.tools =
                    if worker.is_ok() { Discovery::Scanning(rx) } else { Discovery::Failed };
            }
            Discovery::Scanning(rx) => match rx.try_recv() {
                Ok(Some(report)) => self.install_tools(report),
                Err(oneshot::error::TryRecvError::Empty) => {}
                Ok(None) | Err(oneshot::error::TryRecvError::Closed) => {
                    self.tools = Discovery::Failed
                }
            },
            Discovery::Ready(_) | Discovery::Failed => {}
        }
    }

    fn install_tools(&mut self, report: Report) {
        if let Some(servers) = report.servers {
            for entry in &servers {
                // A local or container session may already own the status.
                self.lsp_states.entry(entry.spec.language).or_insert_with(|| {
                    if entry.is_available() {
                        LspServerState::Stopped
                    } else {
                        LspServerState::Unavailable {
                            reason: format!("{} not found on PATH", entry.spec.command),
                        }
                    }
                });
            }
            self.discovered_servers = servers;
            if !self.debug.adapter_pinned
                && self.debug.selected_adapter == FALLBACK
                && !self.debug.container.selected
                && !self.dap_host.has_session()
                && !self.task_runner.prelaunch()
            {
                if let Some(entry) = report
                    .adapters
                    .iter()
                    .find(|entry| entry.spec.uses_stdio() && entry.is_available())
                {
                    self.debug.selected_adapter = entry.spec.command.to_owned();
                }
            }
        }
        self.tools = Discovery::Ready(report.adapters);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};
    use vsr_core::{AppPaths, LanguageId};
    use vsr_lsp::{DEFAULT_DEBUG_ADAPTERS, DEFAULT_SERVERS};

    const TIMEOUT: Duration = Duration::from_secs(10);

    fn fixture() -> (tempfile::TempDir, VsrAppState) {
        let dir = tempfile::tempdir().expect("temporary profile");
        let paths = AppPaths::from_root_dirs(
            dir.path().join("config"),
            dir.path().join("data"),
            dir.path().join("cache"),
        );
        let state =
            VsrAppState::new_with_paths(None, crate::LogBuffer::default(), paths).expect("state");
        (dir, state)
    }

    fn report(initial: bool) -> Report {
        let adapters = DEFAULT_DEBUG_ADAPTERS
            .iter()
            .cloned()
            .map(|spec| {
                let executable =
                    matches!(spec.id, "codelldb" | "debugpy").then(|| spec.command.into());
                DiscoveredDebugAdapter { spec, executable }
            })
            .collect();
        let servers = initial.then(|| {
            DEFAULT_SERVERS
                .iter()
                .cloned()
                .map(|spec| {
                    let executable =
                        (spec.language == LanguageId::Rust).then(|| spec.command.into());
                    DiscoveredServer { spec, executable }
                })
                .collect()
        });
        Report { servers, adapters }
    }

    #[test]
    fn blocked_tool_discovery_never_blocks_frames_or_overwrites_live_decisions() {
        let (_dir, mut state) = fixture();
        let ctx = egui::Context::default();
        assert!(matches!(state.tools, Discovery::Deferred));
        assert!(state.lsp_states.is_empty());
        assert_eq!(state.discovered_servers.len(), DEFAULT_SERVERS.len());
        let (paint, painted) = mpsc::channel();
        state.repaint_cb = Some(Arc::new(move || {
            let _ = paint.send(());
        }));
        let (signal, entered) = mpsc::channel();
        let (resume, gate) = mpsc::channel();
        state.poll_tools_with(&ctx, |_| panic!("no probe on the first frame"));
        assert!(matches!(state.tools, Discovery::Queued { initial: true }));
        state.poll_tools_with(&ctx, move |initial| {
            signal.send((std::thread::current().id(), initial)).expect("signal UI");
            gate.recv_timeout(TIMEOUT).expect("UI released scan");
            report(initial)
        });
        let (worker, initial) = entered.recv_timeout(TIMEOUT).expect("worker started");
        assert_ne!(worker, std::thread::current().id());
        assert!(initial);
        for _ in 0..5 {
            state.tools.rescan_adapters(&ctx);
            state.poll_tools_with(&ctx, |_| panic!("overlapping scan"));
            assert!(matches!(state.tools, Discovery::Scanning(_)));
        }
        // The user explicitly clicked the displayed default while the probe ran.
        state.debug.adapter_pinned = true;
        let live = [
            (LanguageId::Python, LspServerState::Running { server_name: "container".into() }),
            (LanguageId::Go, LspServerState::Failed { error: "timeout".into() }),
            (LanguageId::C, LspServerState::Starting),
            (LanguageId::Cpp, LspServerState::Stopped),
            (LanguageId::Tsx, LspServerState::Unavailable { reason: "custom".into() }),
        ];
        state.lsp_states.extend(live.iter().cloned());
        resume.send(()).expect("unblock PATH");
        painted.recv_timeout(TIMEOUT).expect("worker requested repaint");
        state.poll_tools_with(&ctx, |_| panic!("duplicate scan"));
        for (language, status) in live {
            assert_eq!(state.lsp_states.get(&language), Some(&status));
        }
        assert_eq!(state.lsp_states[&LanguageId::Rust], LspServerState::Stopped);
        assert!(matches!(state.lsp_states[&LanguageId::Jsx], LspServerState::Unavailable { .. }));
        assert_eq!(state.debug.selected_adapter, FALLBACK);
        assert_eq!(state.tools.available("debugpy-adapter"), Some(true));
        assert_eq!(state.tools.available(FALLBACK), Some(false));
        assert!(!state.tools.busy());
    }

    #[test]
    fn pending_tool_discovery_keeps_manual_adapter_rows_interactive() {
        use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};

        let (_dir, mut state) = fixture();
        let ctx = egui::Context::default();
        crate::fonts::install_fonts(&ctx, None);
        state.active_view = crate::state::ActivityView::Debug;
        state.poll_tools_with(&ctx, |_| panic!("no probe on the first frame"));
        let mut frame = |events| {
            ctx.run(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(320., 850.))),
                    ..RawInput::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        crate::ui::sidebar::show(&mut state, ui);
                    });
                },
            )
        };
        frame(vec![]);
        let output = frame(vec![]);
        // The first supported row is the currently displayed fallback. Clicking
        // it must pin that value even though the command string does not change.
        let pos = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "Checking…" => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("pending adapter row");
        for pressed in [true, false] {
            frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        assert!(state.debug.adapter_pinned);
        assert!(matches!(state.tools, Discovery::Queued { initial: true }));
        state.install_tools(report(true));
        assert_eq!(state.debug.selected_adapter, FALLBACK);
    }

    #[test]
    fn tool_discovery_selects_stdio_once_and_rescan_only_updates_availability() {
        let (_dir, mut state) = fixture();
        let ctx = egui::Context::default();
        state.install_tools(report(true));
        assert_eq!(state.debug.selected_adapter, "debugpy-adapter");
        assert!(!state.dap_host.has_session());
        let (paint, painted) = mpsc::channel();
        state.repaint_cb = Some(Arc::new(move || {
            let _ = paint.send(());
        }));
        state.tools.rescan_adapters(&ctx);
        state.poll_tools_with(&ctx, |initial| {
            assert!(!initial);
            let mut scan = report(initial);
            for entry in &mut scan.adapters {
                entry.executable = (entry.spec.command == FALLBACK).then(|| FALLBACK.into());
            }
            scan
        });
        painted.recv_timeout(TIMEOUT).expect("probe completed");
        state.poll_tools_with(&ctx, |_| panic!("unexpected scan"));
        assert_eq!(state.tools.available(FALLBACK), Some(true));
        assert_eq!(state.tools.available("debugpy-adapter"), Some(false));
        assert_eq!(state.debug.selected_adapter, "debugpy-adapter");
        state.debug.selected_adapter = FALLBACK.into();
        state.debug.container.selected = true;
        state.install_tools(report(true));
        assert!(state.debug.container.selected);
        assert_eq!(state.debug.selected_adapter, FALLBACK);
        state.debug.container.selected = false;
        state.debug.selected_adapter = "python".into();
        state.install_tools(report(true));
        assert_eq!(state.debug.selected_adapter, "python");
    }

    #[test]
    fn tool_discovery_failure_wakes_an_idle_desktop_and_allows_rescan() {
        let (_dir, mut state) = fixture();
        let ctx = egui::Context::default();
        let (paint, painted) = mpsc::channel();
        state.repaint_cb = Some(Arc::new(move || {
            let _ = paint.send(());
        }));
        state.poll_tools_with(&ctx, |_| panic!("no probe on the first frame"));
        state.poll_tools_with(&ctx, |_| panic!("simulated PATH probe panic"));
        painted.recv_timeout(TIMEOUT).expect("worker notified UI despite panic");
        state.poll_tools_with(&ctx, |_| panic!("unexpected retry"));
        assert!(matches!(state.tools, Discovery::Failed));
        assert!(state.lsp_states.is_empty());
        assert_eq!(state.debug.selected_adapter, FALLBACK);
        state.tools.rescan_adapters(&ctx);
        assert!(matches!(state.tools, Discovery::Queued { initial: false }));
    }

    #[test]
    fn closing_with_blocked_tool_discovery_does_not_wait_for_path() {
        let (_dir, mut state) = fixture();
        let ctx = egui::Context::default();
        let (signal, entered) = mpsc::channel();
        let (resume, gate) = mpsc::channel();
        state.poll_tools_with(&ctx, |_| panic!("no probe on the first frame"));
        state.poll_tools_with(&ctx, move |initial| {
            signal.send(()).expect("signal UI");
            gate.recv_timeout(TIMEOUT).expect("application closed");
            report(initial)
        });
        entered.recv_timeout(TIMEOUT).expect("worker started");
        drop(state);
        // Joining this worker during shutdown would have timed out its gate.
        resume.send(()).expect("worker must still be waiting");
    }
}
