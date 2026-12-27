//! Capture a real workbench frame without taking a screenshot of the user's desktop.
//! Run with: cargo run -p vsr-app --example workbench_snapshot -- output.png [view] [width] [height]
use std::path::PathBuf;
use std::time::{Duration, Instant};

use vsr_app::{state::ActivityView, LogBuffer, VsrApp, VsrAppState};

struct Snapshot {
    app: VsrApp,
    path: PathBuf,
    started: Instant,
    requested: bool,
}

impl eframe::App for Snapshot {
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        // A preview should never take keystrokes or scroll events meant for the active window.
        input.events.retain(|event| matches!(event, egui::Event::Screenshot { .. }));
        input.dropped_files.clear();
        input.hovered_files.clear();
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.update(ctx, frame);
        let image = ctx.input(|i| {
            i.events.iter().find_map(|event| match event {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = image {
            let rgba: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
            if let Err(error) = image::save_buffer(
                &self.path,
                &rgba,
                image.width() as u32,
                image.height() as u32,
                image::ColorType::Rgba8,
            ) {
                eprintln!("Snapshot failed: {error}");
                std::process::exit(1);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if !self.requested && self.started.elapsed() >= Duration::from_millis(450) {
            self.requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        ctx.request_repaint_after(Duration::from_millis(40));
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.on_exit(gl);
    }
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().unwrap_or_else(|| "workbench.png".to_owned()));
    let view = args.next().unwrap_or_else(|| "editor".to_owned());
    let width: f32 = args.next().and_then(|v| v.parse().ok()).unwrap_or(1360.);
    let height: f32 = args.next().and_then(|v| v.parse().ok()).unwrap_or(840.);
    let root = std::env::current_dir()?;
    let mut state = VsrAppState::new(Some(root.clone()), LogBuffer::default())?;
    if view != "welcome" {
        state.open_file(&root.join("Cargo.toml"));
        state.open_file(&root.join("crates/vsr-app/src/main.rs"));
    }
    match view.as_str() {
        "search" => state.active_view = ActivityView::Search,
        "scm" => state.active_view = ActivityView::SourceControl,
        "debug" => state.active_view = ActivityView::Debug,
        "extensions" => state.active_view = ActivityView::Extensions,
        "panel" => state.panel_visible = true,
        "find" => {
            state.find_bar.open = true;
            state.find_bar.query = "state".into();
        }
        "settings" => state.open_settings_tab(),
        "palette" => {
            vsr_app::actions::open_overlay(&mut state, vsr_app::state::Overlay::CommandPalette)
        }
        "quick" => vsr_app::actions::open_overlay(&mut state, vsr_app::state::Overlay::QuickOpen),
        "editor" | "welcome" => {}
        _ => anyhow::bail!("Unknown view: {view}"),
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_active(false)
            .with_inner_size([width, height]),
        ..Default::default()
    };
    eframe::run_native(
        "VSRustium Preview",
        options,
        Box::new(move |cc| {
            Ok(Box::new(Snapshot {
                app: VsrApp::new(cc, state),
                path,
                started: Instant::now(),
                requested: false,
            }))
        }),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))
}
