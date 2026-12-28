//! Capture a real workbench frame without taking a screenshot of the user's desktop.
//! Usage: cargo run -p vsr-app --example workbench_snapshot -- output.png [view] [width] [height] [zoom] [workspace]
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
    let zoom = args.next().map(|v| v.parse::<f32>()).transpose()?.unwrap_or(1.0);
    anyhow::ensure!((0.5..=3.0).contains(&zoom), "Zoom must be between 0.5 and 3");
    let workspace = args.next().map(PathBuf::from).unwrap_or(std::env::current_dir()?);
    let temp = tempfile::tempdir()?;
    let paths = vsr_core::AppPaths::from_root_dirs(
        temp.path().join("config"),
        temp.path().join("data"),
        temp.path().join("cache"),
    );
    let mut state = VsrAppState::new_with_paths(Some(workspace), LogBuffer::default(), paths)?;
    let root =
        state.workspace_root.clone().ok_or_else(|| anyhow::anyhow!("Missing workspace root"))?;
    if view != "welcome" {
        for name in ["Cargo.toml", "src/main.rs", "crates/vsr-app/src/main.rs"] {
            let file = root.join(name);
            if file.is_file() {
                state.open_file(&file);
            }
        }
    }
    match view.as_str() {
        "search" => state.active_view = ActivityView::Search,
        "scm" => state.active_view = ActivityView::SourceControl,
        "debug" => state.active_view = ActivityView::Debug,
        "extensions" => state.active_view = ActivityView::Extensions,
        "testing" => state.active_view = ActivityView::Testing,
        "shortcuts" => vsr_app::actions::execute_command(
            &mut state,
            &egui::Context::default(),
            "workbench.action.openGlobalKeybindings",
        ),
        "profiles" => vsr_app::actions::open_overlay(&mut state, vsr_app::state::Overlay::Profiles),
        "split" => {
            // Give both source files room on a laptop-sized display.
            state.sidebar_visible = false;
            state.settings.editor_word_wrap = vsr_config::WordWrap::On;
            state.settings.editor_minimap_enabled = false;
            let main = root.join("crates/vsr-app/src/main.rs");
            let groups = root.join("crates/vsr-app/src/state/split.rs");
            anyhow::ensure!(
                main.is_file() && groups.is_file(),
                "Run the split view from the VSRustium checkout"
            );
            state.open_file_at(&main, 43, 21);
            vsr_app::actions::execute_command(
                &mut state,
                &egui::Context::default(),
                "workbench.action.focusSecondEditorGroup",
            );
            state.open_file_at(&groups, 25, 9);
        }
        "sticky" => {
            let main = root.join("crates/vsr-app/src/main.rs");
            anyhow::ensure!(main.is_file(), "Run the sticky view from the VSRustium checkout");
            state.open_file_at(&main, 43, 21);
        }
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
            cc.egui_ctx.set_zoom_factor(zoom);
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
