//! VSRustium native desktop IDE entry point.

use std::path::PathBuf;

use tracing_subscriber::prelude::*;
use vsr_app::{run_smoke_test, LogBuffer, OutputLogLayer, VsrApp, VsrAppState};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("VSRustium {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if args.iter().any(|a| a == "--smoke-test") {
        let result = run_smoke_test()?;
        println!("{result}");
        return Ok(());
    }

    let initial_path = args.iter().find(|a| !a.starts_with('-')).map(PathBuf::from);

    let log_buffer = LogBuffer::default();
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,wgpu=warn,eframe=warn"));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(OutputLogLayer::new(log_buffer.clone()))
        .try_init();

    let restore_folder =
        initial_path.is_none() && !args.iter().any(|arg| arg == "--new-window" || arg == "-n");
    let mut state = VsrAppState::new(initial_path, log_buffer)?;
    if restore_folder
        && state.settings.extra.get("window.restoreWindows").and_then(|v| v.as_str()) == Some("one")
    {
        if let Some(path) = state
            .recent_workspaces
            .entries()
            .iter()
            .filter(|entry| {
                !entry
                    .path
                    .components()
                    .any(|part| part.as_os_str().to_string_lossy().starts_with("vsrustium-sshfs-"))
            })
            .max_by_key(|entry| entry.last_opened_unix)
            .map(|entry| entry.path.clone())
            .filter(|p| {
                p.is_dir() || (p.extension().is_some_and(|e| e == "code-workspace") && p.is_file())
            })
        {
            state.open_folder(&path);
        }
    }
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("VSRustium")
            .with_decorations(!cfg!(any(target_os = "windows", target_os = "linux")))
            .with_inner_size([1360.0, 840.0])
            .with_min_inner_size([640.0, 420.0]),
        ..Default::default()
    };

    eframe::run_native(
        "VSRustium",
        native_options,
        Box::new(|cc| Ok(Box::new(VsrApp::new_desktop(cc, state)))),
    )
    .map_err(|err| anyhow::anyhow!("eframe error: {err}"))
}
