//! No workspace, environment or manifest input can select a program or argument.
use anyhow::Result;

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(super) fn detect() -> Result<String> {
    // Both calls use ntdll!RtlGetVersion. No PATH, shell, product-name
    // string, environment override or program in the download directory.
    let version = windows_version::OsVersion::current();
    windows_runtime(
        version.major,
        version.minor,
        version.pack,
        version.build,
        windows_version::is_server(),
    )
}

#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
fn windows_runtime(major: u32, minor: u32, pack: u32, build: u32, server: bool) -> Result<String> {
    // Windows 10 and 11 both report NT 10.0. Use the client release
    // boundaries from Microsoft Windows release health. At the signed
    // minimum's precision, a new Windows 11 build needs no allowlist update.
    // Reject the gap between release families and out-of-policy values.
    anyhow::ensure!(!server, "Expected a Windows client release");
    match (major, minor, pack, build) {
        (10, 0, 0, 10_240..=19_045) => Ok("windows-10".into()),
        (10, 0, 0, 22_000..=65_535) => Ok("windows-11".into()),
        _ => anyhow::bail!("Unsupported Windows NT {major}.{minor} SP{pack} build {build}"),
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(super) fn detect() -> Result<String> {
    #[cfg(unix)]
    if cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu",
        target_pointer_width = "64"
    )) {
        return native::probe("/usr/bin/getconf", "GNU_LIBC_VERSION", false);
    } else if cfg!(all(target_os = "macos", any(target_arch = "x86_64", target_arch = "aarch64"))) {
        return native::probe("/usr/bin/sw_vers", "-productVersion", true);
    }
    anyhow::bail!("Host runtime checks require a Windows x64, Linux x86_64 GNU or macOS build")
}

#[cfg(any(unix, test))]
const LIMIT: usize = 64;

#[cfg(any(unix, test))]
fn decode(bytes: &[u8], mac: bool) -> Result<String> {
    use super::number;
    use anyhow::{ensure, Context};

    ensure!(bytes.len() <= LIMIT, "System version output too long");
    let line = std::str::from_utf8(bytes)?.strip_suffix('\n').context("Incomplete version line")?;
    let (family, version) = if mac {
        ("macos", line)
    } else {
        ("glibc", line.strip_prefix("glibc ").context("Expected GNU libc")?)
    };
    let mut fields = version.split('.');
    let major = number(fields.next().context("Missing major version")?)?;
    let minor = number(fields.next().context("Missing minor version")?)?;
    if mac {
        // sw_vers may include a patch level. Validate it, then compare at
        // the major.minor precision of the signed deployment target.
        if let Some(patch) = fields.next() {
            number(patch)?;
        }
    }
    ensure!(major > 0 && fields.next().is_none(), "Unexpected system version");
    Ok(format!("{family}-{major}.{minor}"))
}

#[cfg(unix)]
mod native {
    use super::{decode, LIMIT};
    use anyhow::{ensure, Context, Result};
    use std::{io::Read, os::unix::fs::MetadataExt, path::Path, process::Stdio, time::Duration};
    use tokio::{io::AsyncReadExt, process::Command, runtime, time::timeout};

    fn check_binary(path: &Path, mac: bool) -> Result<()> {
        for dir in ["/", "/usr", "/usr/bin"] {
            let meta = std::fs::symlink_metadata(dir)?;
            ensure!(
                meta.is_dir() && meta.uid() == 0 && meta.mode() & 0o022 == 0,
                "Untrusted system directory {dir}"
            );
        }
        let mut file = vsr_workspace::snapshot::open_regular_nofollow(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.uid() == 0
                && meta.mode() & 0o6022 == 0
                && meta.mode() & 0o111 != 0,
            "Untrusted system version tool"
        );
        // In particular, a 32-bit or foreign getconf can report another libc.
        let mut header = [0; 20];
        file.read_exact(&mut header)?;
        let native = if mac {
            matches!(&header[..4], b"\xcf\xfa\xed\xfe" | b"\xca\xfe\xba\xbe" | b"\xca\xfe\xba\xbf")
        } else {
            header.starts_with(b"\x7fELF\x02\x01\x01") && header[18..] == [62, 0]
        };
        ensure!(native, "Expected a native system version tool");
        Ok(())
    }

    pub(super) fn probe(program: &str, argument: &str, mac: bool) -> Result<String> {
        check_binary(Path::new(program), mac)?;
        ensure!(runtime::Handle::try_current().is_err(), "Use a blocking verification worker");
        runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
            let mut child = Command::new(program)
                .arg(argument)
                .current_dir("/")
                .env_clear()
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()?;
            let result = timeout(Duration::from_secs(3), async {
                let mut bytes = Vec::new();
                child
                    .stdout
                    .take()
                    .context("Missing system version output")?
                    .take(LIMIT as u64 + 1)
                    .read_to_end(&mut bytes)
                    .await?;
                let runtime = decode(&bytes, mac)?;
                ensure!(child.wait().await?.success(), "System version check failed");
                Ok(runtime)
            })
            .await;
            if !matches!(result, Ok(Ok(_))) {
                let _ = timeout(Duration::from_millis(500), child.kill()).await;
            }
            result.context("System version check timed out")?
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_runtime_decodes_only_a_single_complete_system_line() -> Result<()> {
        assert_eq!(decode(b"glibc 2.36\n", false)?, "glibc-2.36");
        assert_eq!(decode(b"glibc 2.100\n", false)?, "glibc-2.100");
        assert_eq!(decode(b"11.0\n", true)?, "macos-11.0");
        assert_eq!(decode(b"10.15.7\n", true)?, "macos-10.15");
        for invalid in [
            &b"glibc 2.36"[..],
            b"glibc 2.36\n\n",
            b"glibc 2.36\r\n",
            b"glibc 2.36\0\n",
            b"\xff\n",
            b"musl 2.36\n",
            b"glibc 2.36.1\n",
            b"glibc 2.036\n",
            b"glibc 2.36\nmore\n",
            b"2.36\n",
        ] {
            assert!(decode(invalid, false).is_err(), "{invalid:?}");
        }
        for invalid in [
            "11\n",
            "11.0.0.1\n",
            "11.0.\n",
            "11.0.1 beta\n",
            "11.0.65536\n",
            "11.0.-1\n",
            "glibc 2.36\n",
        ] {
            assert!(decode(invalid.as_bytes(), true).is_err(), "{invalid:?}");
        }
        assert!(decode(&[b'0'; LIMIT + 1], false).is_err());
        Ok(())
    }

    #[cfg(all(
        target_os = "linux",
        target_env = "gnu",
        target_arch = "x86_64",
        target_pointer_width = "64"
    ))]
    #[test]
    fn host_runtime_measures_local_gnu_libc_without_a_release_or_key() -> Result<()> {
        let tool = std::path::Path::new("/usr/bin/getconf");
        if !tool.exists() || tool.is_symlink() {
            assert!(detect().is_err());
            return Ok(());
        }
        let runtime = detect()?;
        assert!(runtime.starts_with("glibc-"));
        super::super::runtime_version("standalone", &runtime)?;
        Ok(())
    }

    #[test]
    fn host_runtime_windows_client_versions_use_build_boundaries() -> Result<()> {
        for (build, expected) in [
            (10_240, "windows-10"),
            (17_763, "windows-10"),
            (19_045, "windows-10"),
            (22_000, "windows-11"),
            (22_631, "windows-11"),
            (26_100, "windows-11"),
            (28_000, "windows-11"),
        ] {
            let runtime = windows_runtime(10, 0, 0, build, false)?;
            assert_eq!(runtime, expected);
            super::super::runtime_version("portable-zip", &runtime)?;
            // Some Windows Server releases share a client build number.
            assert!(windows_runtime(10, 0, 0, build, true).is_err());
        }
        Ok(())
    }

    #[test]
    fn host_runtime_windows_rejects_old_unknown_and_inconsistent_versions() {
        for (major, minor, pack, build) in [
            (0, 0, 0, 0),
            (6, 1, 1, 7601),
            (6, 3, 0, 9600),
            (6, 3, 0, 22_000),
            (10, 0, 0, 0),
            (10, 0, 0, 10_239),
            (10, 0, 0, 19_046),
            (10, 0, 0, 21_999),
            (10, 0, 0, 65_536),
            (10, 0, 0, u32::MAX),
            (10, 0, 1, 22_000),
            (10, 1, 0, 22_000),
            (11, 0, 0, 22_000),
        ] {
            assert!(windows_runtime(major, minor, pack, build, false).is_err());
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    #[test]
    fn host_runtime_windows_live() -> Result<()> {
        let version = windows_version::OsVersion::current();
        assert!(version.major > 0 && version.build > 0, "missing native version");
        if windows_version::is_server() || version.major < 10 {
            assert!(detect().is_err());
        } else {
            let expected = if version.build >= 22_000 { "windows-11" } else { "windows-10" };
            assert_eq!(detect()?, expected);
        }
        Ok(())
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    #[test]
    fn host_runtime_windows_ignores_environment_claims() -> Result<()> {
        // Isolate spoofed variables to a single invocation of this test
        // binary. Never change the shared environment of parallel tests.
        let (_, module) = module_path!().split_once("::").unwrap();
        let name = format!("{module}::host_runtime_windows_live");
        let output = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &name])
            .env("OS", "Windows_95")
            .env("PROCESSOR_ARCHITECTURE", "ARM64")
            .env("CurrentMajorVersionNumber", "6")
            .env("CurrentBuildNumber", "7601")
            .env("VSRUSTIUM_WINDOWS_VERSION", "windows-7")
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains(&name), "{stdout}");
        Ok(())
    }

    #[cfg(all(windows, not(target_arch = "x86_64")))]
    #[test]
    fn host_runtime_refuses_other_windows_builds() {
        assert!(detect().is_err());
    }
}
