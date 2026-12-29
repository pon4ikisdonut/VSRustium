//! VSRustium native desktop IDE entry point.

use std::{ffi::OsString, path::PathBuf};

use anyhow::{ensure, Context};
use tracing_subscriber::prelude::*;
use vsr_app::{LogBuffer, OutputLogLayer, VsrApp, VsrAppState};
use vsr_core::AppPaths;

#[derive(Debug, PartialEq, Eq)]
enum Verification {
    Release(PathBuf),
    Asset(PathBuf),
}

#[derive(Debug, Default)]
struct Options {
    profile: Option<String>,
    initial_path: Option<PathBuf>,
    new_window: bool,
    version: bool,
    smoke_test: bool,
    verify_update: Option<Verification>,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = OsString>) -> anyhow::Result<Self> {
        let mut options = Self::default();
        let mut first = true;
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--") => {
                    if options.initial_path.is_none() {
                        options.initial_path = args.next().map(PathBuf::from);
                    }
                    break;
                }
                Some("--new-window" | "-n") => options.new_window = true,
                Some("--version" | "-V") => options.version = true,
                Some("--smoke-test") => options.smoke_test = true,
                Some(flag @ ("--verify-update" | "--verify-update-asset")) => {
                    let path = args.next().with_context(|| format!("{flag} requires a path"))?;
                    ensure!(
                        first
                            && !path.is_empty()
                            && !path.to_string_lossy().starts_with('-')
                            && args.next().is_none(),
                        "Use {flag} with one path and no other options"
                    );
                    options.verify_update = Some(if flag == "--verify-update" {
                        Verification::Release(path.into())
                    } else {
                        Verification::Asset(path.into())
                    });
                    return Ok(options);
                }
                Some("--profile") => {
                    let name = args.next().context("--profile requires a name")?;
                    options.select(name.to_str().context("Profile names must be Unicode")?)?;
                }
                Some(flag) if flag.starts_with("--profile=") => {
                    options.select(&flag["--profile=".len()..])?;
                }
                Some(flag) if flag.starts_with('-') => {}
                _ if options.initial_path.is_none() => options.initial_path = Some(arg.into()),
                _ => {}
            }
            first = false;
        }
        Ok(options)
    }

    fn select(&mut self, name: &str) -> anyhow::Result<()> {
        ensure!(self.profile.is_none(), "Specify --profile only once");
        AppPaths::validate_profile_name(name)?;
        self.profile = Some(name.to_owned());
        Ok(())
    }
}

fn main() -> anyhow::Result<()> {
    let args = Options::parse(std::env::args_os().skip(1))?;
    if let Some(verification) = args.verify_update {
        match verification {
            Verification::Release(dir) => {
                let (version, commit) = vsr_app::verify_update(&dir)?;
                println!("Verified VSRustium {version} release files at commit {commit}. No files installed.");
            }
            Verification::Asset(path) => {
                let p = vsr_app::verify_update_asset(&path)?;
                println!(
                    "Verified {} ({} bytes) for VSRustium {} at commit {}.",
                    p.name, p.size, p.version, p.commit
                );
                println!("SHA-256 {}", p.sha256);
                println!("Package {} requires {}. Check runtime and package manager compatibility separately. No files installed.", p.kind, p.runtime);
            }
        }
        return Ok(());
    }

    if args.version {
        println!("VSRustium {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let base = AppPaths::discover();
    let paths = match args.profile {
        Some(name) => base.open_profile(&name)?,
        None => base,
    };
    if args.smoke_test {
        let result = VsrAppState::run_smoke_test_with_paths(paths)?;
        println!("{result}");
        return Ok(());
    }

    let log_buffer = LogBuffer::default();
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,wgpu=warn,eframe=warn"));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(OutputLogLayer::new(log_buffer.clone()))
        .try_init();

    let restore_folder = args.initial_path.is_none() && !args.new_window;
    let profile = paths.profile_name();
    let title = if profile == AppPaths::DEFAULT_PROFILE {
        "VSRustium".to_owned()
    } else {
        format!("VSRustium — {profile}")
    };
    let mut state = VsrAppState::new_with_paths(args.initial_path, log_buffer, paths)?;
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
            .with_title(title)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> anyhow::Result<Options> {
        Options::parse(args.iter().map(OsString::from))
    }

    #[test]
    fn update_verification_cannot_be_confused_with_opening_a_workspace() -> anyhow::Result<()> {
        let path = "downloads/test release";
        assert_eq!(
            parse(&["--verify-update", path])?.verify_update,
            Some(Verification::Release(path.into()))
        );
        assert_eq!(
            parse(&["--verify-update-asset", path])?.verify_update,
            Some(Verification::Asset(path.into()))
        );
        for args in [
            &["--verify-update-asset"][..],
            &["--verify-update-asset", ""],
            &["--verify-update-asset", "--version"],
            &["--profile", "p", "--verify-update-asset", path],
            &["--verify-update-asset", path, "--verify-update", path],
            &["--verify-update", path, "--unknown"],
            &["--unknown", "--verify-update-asset", path],
            &["--verify-update-asset", path, "--"],
            &["--verify-update-asset", path, "extra"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        assert!(parse(&["--verify-update"]).is_err());
        assert!(parse(&["--verify-update", "--smoke-test"]).is_err());
        assert!(parse(&["--version", "--verify-update", path]).is_err());
        assert!(parse(&["--verify-update", path, "project"]).is_err());
        assert!(parse(&["--verify-update", path, "--verify-update", "again"]).is_err());
        Ok(())
    }

    #[test]
    fn profile_is_never_mistaken_for_a_workspace() -> anyhow::Result<()> {
        let args = parse(&["--profile", "Работа & 学習", "-n", "my.code-workspace"])?;
        assert_eq!(args.profile.as_deref(), Some("Работа & 学習"));
        assert_eq!(args.initial_path, Some("my.code-workspace".into()));
        assert!(args.new_window);
        assert!(parse(&["--profile=Work", "--smoke-test"])?.smoke_test);
        assert_eq!(parse(&["--profile", "Work"])?.initial_path, None);
        assert_eq!(parse(&["folder", "--profile=Other"])?.profile.as_deref(), Some("Other"));
        let literal = parse(&["--", "--profile"])?;
        assert_eq!(literal.initial_path, Some("--profile".into()));
        assert_eq!(literal.profile, None);
        assert!(parse(&["-V"])?.version);
        Ok(())
    }

    #[test]
    fn ambiguous_or_unsafe_profile_arguments_are_rejected() {
        for args in [
            &["--profile"][..],
            &["--profile="],
            &["--profile", "--new-window"],
            &["--profile", "../bad"],
            &["--profile", "a", "--profile=b"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn workspace_arguments_preserve_non_utf8_paths() -> anyhow::Result<()> {
        use std::os::unix::ffi::OsStringExt;
        let path = OsString::from_vec(vec![b'x', 0x80]);
        let args = Options::parse([OsString::from("--profile=work"), path.clone()].into_iter())?;
        assert_eq!(args.initial_path, Some(path.into()));
        Ok(())
    }
}
