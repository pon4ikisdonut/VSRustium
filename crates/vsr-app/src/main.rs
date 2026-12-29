//! VSRustium native desktop IDE entry point.

use std::{ffi::OsString, path::PathBuf};

use anyhow::{ensure, Context};
use tracing_subscriber::prelude::*;
use vsr_app::{LogBuffer, OutputLogLayer, VsrApp, VsrAppState};
use vsr_core::AppPaths;

mod cli;
use cli::{Goto, HELP};

#[derive(Debug, PartialEq, Eq)]
enum Verification {
    Release(PathBuf),
    Asset(PathBuf),
    Package(PathBuf, vsr_app::UpdateTarget),
    Host(PathBuf, vsr_app::UpdateChannel),
}

#[derive(Debug, Default)]
struct Options {
    profile: Option<String>,
    initial_path: Option<PathBuf>,
    goto: Option<Goto>,
    new_window: bool,
    help: bool,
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
                    ensure!(!options.smoke_test, "Use --smoke-test only with an optional profile");
                    if let Some(path) = args.next() {
                        options.path(path)?;
                        ensure!(args.next().is_none(), "Specify only one path");
                    }
                    break;
                }
                Some("--new-window" | "-n") => options.new_window = true,
                Some(flag @ ("--help" | "-h" | "--version" | "-V")) => {
                    ensure!(first && args.next().is_none(), "Use {flag} on its own");
                    options.help = matches!(flag, "--help" | "-h");
                    options.version = !options.help;
                    return Ok(options);
                }
                Some("--smoke-test") => {
                    ensure!(!options.smoke_test, "Specify --smoke-test only once");
                    options.smoke_test = true;
                }
                Some("--goto" | "-g") => {
                    ensure!(
                        options.goto.is_none() && options.initial_path.is_none(),
                        "Specify only one path with --goto"
                    );
                    let mut value = args.next().context(Goto::USAGE)?;
                    if value == "--" {
                        value = args.next().context(Goto::USAGE)?;
                        ensure!(args.next().is_none(), "Specify only one path after --");
                    } else {
                        ensure!(!value.as_encoded_bytes().starts_with(b"-"), Goto::USAGE);
                    }
                    options.goto = Some(Goto::parse(&value)?);
                }
                Some("--verify-update-host") => {
                    const USAGE: &str = "Use --verify-update-host DIRECTORY CHANNEL on its own";
                    let path = args.next().context(USAGE)?;
                    let channel = args.next().context(USAGE)?;
                    ensure!(
                        first
                            && !path.is_empty()
                            && !path.as_encoded_bytes().starts_with(b"-")
                            && args.next().is_none(),
                        USAGE
                    );
                    let channel = vsr_app::UpdateChannel::parse(channel.to_str().context(USAGE)?)?;
                    options.verify_update = Some(Verification::Host(path.into(), channel));
                    return Ok(options);
                }
                Some("--verify-update-package") => {
                    const USAGE: &str =
                        "Use --verify-update-package DIRECTORY CHANNEL RUNTIME on its own";
                    let path = args.next().context(USAGE)?;
                    let channel = args.next().context(USAGE)?;
                    let runtime = args.next().context(USAGE)?;
                    ensure!(
                        first
                            && !path.is_empty()
                            && !path.as_encoded_bytes().starts_with(b"-")
                            && args.next().is_none(),
                        USAGE
                    );
                    let target = vsr_app::UpdateTarget::parse(
                        channel.to_str().context(USAGE)?,
                        runtime.to_str().context(USAGE)?,
                    )?;
                    options.verify_update = Some(Verification::Package(path.into(), target));
                    return Ok(options);
                }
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
                _ if arg.as_encoded_bytes().starts_with(b"-") => {
                    anyhow::bail!("Unknown option {arg:?}. Use --help for usage")
                }
                _ => options.path(arg)?,
            }
            first = false;
        }
        ensure!(
            !options.smoke_test
                || (!options.new_window
                    && options.initial_path.is_none()
                    && options.goto.is_none()),
            "Use --smoke-test only with an optional profile"
        );
        Ok(options)
    }

    fn path(&mut self, path: OsString) -> anyhow::Result<()> {
        ensure!(
            !path.is_empty() && self.initial_path.is_none() && self.goto.is_none(),
            "Specify only one nonempty path"
        );
        self.initial_path = Some(path.into());
        Ok(())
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
    if args.help {
        print!("{HELP}");
        return Ok(());
    }
    if let Some(verification) = args.verify_update {
        match verification {
            Verification::Release(dir) => {
                let (version, commit) = vsr_app::verify_update(&dir)?;
                println!("Verified VSRustium {version} release files at commit {commit}. No files installed.");
            }
            Verification::Asset(path) => {
                let p = vsr_app::verify_update_asset(&path)?;
                print_package(&p);
                println!("Package {} requires {}. Check runtime and package manager compatibility separately. No files installed.", p.kind, p.runtime);
            }
            Verification::Host(dir, channel) => {
                let (p, detected) = channel.verify_host(&dir)?;
                print_package(&p);
                println!(
                    "Channel {} for {} {}. Detected {detected} meets the signed minimum {}.",
                    p.kind,
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                    p.runtime
                );
                println!("Other dependencies and installation ownership were not checked. No files installed.");
            }
            Verification::Package(dir, target) => {
                let p = target.verify_package(&dir)?;
                print_package(&p);
                println!(
                    "Channel {} for {} {}. Declared {} meets the signed minimum {}.",
                    p.kind,
                    std::env::consts::OS,
                    std::env::consts::ARCH,
                    target.declared_runtime(),
                    p.runtime
                );
                println!("Host libraries, dependencies and installation ownership were not checked. No files installed.");
            }
        }
        return Ok(());
    }

    if args.version {
        println!("VSRustium {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if let Some(target) = &args.goto {
        ensure!(target.path.is_file(), "--goto requires an existing file: {:?}", target.path);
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

    let restore_folder = args.initial_path.is_none() && args.goto.is_none() && !args.new_window;
    let profile = paths.profile_name();
    let title = if profile == AppPaths::DEFAULT_PROFILE {
        "VSRustium".to_owned()
    } else {
        format!("VSRustium — {profile}")
    };
    let mut state = match &args.goto {
        Some(target) => target.open(log_buffer, paths)?,
        None => VsrAppState::new_with_paths(args.initial_path, log_buffer, paths)?,
    };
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
        Box::new(move |cc| {
            let app = match args.goto {
                Some(target) => target.desktop(cc, state)?,
                None => VsrApp::new_desktop(cc, state),
            };
            Ok(Box::new(app))
        }),
    )
    .map_err(|err| anyhow::anyhow!("eframe error: {err}"))
}

fn print_package(p: &vsr_app::VerifiedPackage) {
    println!(
        "Verified {} ({} bytes) for VSRustium {} at commit {}.",
        p.name, p.size, p.version, p.commit
    );
    println!("SHA-256 {}", p.sha256);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> anyhow::Result<Options> {
        Options::parse(args.iter().map(OsString::from))
    }

    #[test]
    fn help_and_goto_respect_profiles_and_literal_paths() -> anyhow::Result<()> {
        assert!(parse(&["-h"])?.help && parse(&["--help"])?.help);
        for flag in [
            "--verify-update DIRECTORY",
            "--verify-update-asset FILE",
            "--verify-update-package DIRECTORY CHANNEL RUNTIME",
            "--verify-update-host DIRECTORY CHANNEL",
            "--goto",
            "--profile",
            "--smoke-test",
        ] {
            assert!(HELP.contains(flag));
        }
        for literal in ["--help", "--goto", "-g", "file.txt:21"] {
            let args = parse(&["--", literal])?;
            assert!(!args.help && args.goto.is_none());
            assert_eq!(args.initial_path, Some(literal.into()));
        }
        let args = parse(&["-n", "--profile=Work", "-g", "--", "-notes.txt:3"])?;
        assert_eq!(args.profile.as_deref(), Some("Work"));
        assert!(args.new_window && args.initial_path.is_none());
        assert_eq!(args.goto.unwrap().path, PathBuf::from("-notes.txt"));
        let args = parse(&["--goto", "file:1", "--profile", "Other"])?;
        assert_eq!(args.profile.as_deref(), Some("Other"));
        Ok(())
    }

    #[test]
    fn ambiguous_launches_do_not_fall_back_to_opening_a_window() {
        for args in [
            &["--goto"][..],
            &["-g", "--"],
            &["-g", "-notes:4"],
            &["-g", "--profile", "Work"],
            &["--profile", "-g", "file:1"],
            &["-g", "file:1", "--goto", "file:2"],
            &["-g", "file:1", "--", "more"],
            &["-g", "--", "file:1", "more"],
            &["folder", "-g", "file:1"],
            &["--goto", "file:1", "more"],
            &["--goto", "file:1", "-V"],
            &["--help", "--profile=Work"],
            &["--profile", "Work", "-h"],
            &["--smoke-test", "-g", "file:1"],
            &["--goto", "file:1", "--smoke-test"],
            &["--smoke-test", "file"],
            &["--verify-update", "-g", "file:1"],
            &["--goto", "file:1", "--verify-update-asset", "asset"],
            &["--goto=file:1"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn update_host_accepts_only_a_directory_and_exact_channel() -> anyhow::Result<()> {
        let flag = "--verify-update-host";
        let path = "Downloads/Release Ω";
        let options = parse(&[flag, path, "appimage"])?;
        assert_eq!(
            options.verify_update,
            Some(Verification::Host(path.into(), vsr_app::UpdateChannel::parse("appimage")?))
        );
        assert!(options.initial_path.is_none() && options.profile.is_none());
        for args in [
            &[flag][..],
            &[flag, path],
            &[flag, "", "deb"],
            &[flag, "--help", "deb"],
            &[flag, path, "deb "],
            &[flag, path, "auto"],
            &[flag, path, "--version"],
            &[flag, path, "deb", "glibc-2.37"],
            &[flag, path, "deb", "--profile=work"],
            &["--smoke-test", flag, path, "deb"],
            &["--verify-update", path, flag, path, "deb"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        assert_eq!(parse(&["--", flag])?.initial_path, Some(flag.into()));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn update_host_preserves_directory_bytes_but_rejects_non_utf8_channels() -> anyhow::Result<()> {
        use std::os::unix::ffi::OsStringExt;
        let flag = OsString::from("--verify-update-host");
        let value = OsString::from_vec(vec![b'x', 0x80]);
        let parsed = Options::parse([flag.clone(), value.clone(), "deb".into()].into_iter())?;
        assert_eq!(
            parsed.verify_update,
            Some(Verification::Host(value.clone().into(), vsr_app::UpdateChannel::parse("deb")?))
        );
        assert!(Options::parse([flag, ".".into(), value].into_iter()).is_err());
        Ok(())
    }

    #[test]
    fn update_package_requires_an_explicit_channel_and_runtime_only() -> anyhow::Result<()> {
        let flag = "--verify-update-package";
        let path = "Downloads/Release Ω";
        let options = parse(&[flag, path, "deb", "glibc-2.36"])?;
        assert_eq!(
            options.verify_update,
            Some(Verification::Package(
                path.into(),
                vsr_app::UpdateTarget::parse("deb", "glibc-2.36")?
            ))
        );
        assert!(options.profile.is_none() && options.initial_path.is_none());
        for args in [
            &[flag][..],
            &[flag, path],
            &[flag, path, "deb"],
            &[flag, path, "deb", "macos-11.0"],
            &[flag, path, "--version", "glibc-2.36"],
            &[flag, path, "deb", "--help"],
            &[flag, "--profile", "deb", "glibc-2.36"],
            &[flag, "", "deb", "glibc-2.36"],
            &[flag, path, "deb", "glibc-2.36", "--"],
            &[flag, path, "deb", "glibc-2.36", "--verify-update", path],
            &["--profile=Work", flag, path, "deb", "glibc-2.36"],
            &["--smoke-test", flag, path, "deb", "glibc-2.36"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
        assert_eq!(parse(&["--", flag])?.initial_path, Some(flag.into()));
        Ok(())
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
