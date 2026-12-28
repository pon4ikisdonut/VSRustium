use anyhow::{Context, Result};
use std::path::PathBuf;

pub(crate) fn curl_path() -> Result<PathBuf> {
    // Never let an untrusted folder supply an executable for an automatic check.
    #[cfg(windows)]
    let paths = [PathBuf::from(std::env::var_os("SystemRoot").context("Missing SystemRoot")?)
        .join("System32/curl.exe")];
    #[cfg(not(windows))]
    let paths = [PathBuf::from("/usr/bin/curl"), PathBuf::from("/bin/curl")];
    paths.into_iter().find(|p| p.is_absolute() && p.is_file()).context("System curl is unavailable")
}
