//! Fixed-origin transport. The caller runs this on a blocking worker, never in an egui frame.
use super::policy::DAY;
use crate::system_curl::curl_path;
use anyhow::{bail, ensure, Context, Result};
use std::process::Stdio;
use std::time::Duration;
use tokio::{io::AsyncReadExt, process::Command, runtime::Handle, sync::oneshot};

const API: &str = "https://api.github.com/repos/pon4ikisdonut/VSRustium/releases/latest";
const LIMIT: u64 = 1024 * 1024;

#[derive(Debug)]
pub(super) enum Response {
    Ok(Vec<u8>, Option<String>),
    Unchanged,
    Unavailable,
    RateLimited(u64),
}

pub(super) trait Transport {
    fn get(&mut self, etag: Option<&str>, now: u64) -> Result<Response>;
}

pub(super) struct Github {
    pub runtime: Handle,
    pub cancel: oneshot::Receiver<()>,
}

pub(super) fn valid_etag(value: &str) -> bool {
    let tag = value.strip_prefix("W/").unwrap_or(value);
    (2..=256).contains(&tag.len())
        && tag.starts_with('"')
        && tag.ends_with('"')
        && tag[1..tag.len() - 1].bytes().all(|c| c.is_ascii_graphic() && c != b'"')
}

async fn download(etag: Option<&str>, now: u64) -> Result<Response> {
    let mut cmd = Command::new(curl_path()?);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd.kill_on_drop(true).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).args(
        [
            "-q",
            "--silent",
            "--globoff",
            "--proto",
            "=https",
            "--include",
            "--suppress-connect-headers",
            "--connect-timeout",
            "6",
            "--max-time",
            "15",
            "--max-filesize",
            "1048576",
            "--user-agent",
            concat!("VSRustium/", env!("CARGO_PKG_VERSION")),
            "--header",
            "Accept: application/vnd.github+json",
        ],
    );
    if let Some(tag) = etag.filter(|v| valid_etag(v)) {
        cmd.arg("--header").arg(format!("If-None-Match: {tag}"));
    }
    let mut child = cmd.arg("--url").arg(API).spawn().context("Cannot start system curl")?;
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .context("Cannot read curl output")?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(bytes.len() as u64 <= LIMIT, "Release metadata is too large");
    let status = child.wait().await?;
    ensure!(status.success(), "Cannot reach GitHub. Check the connection and system curl.");
    parse(&bytes, now)
}

impl Transport for Github {
    fn get(&mut self, etag: Option<&str>, now: u64) -> Result<Response> {
        self.runtime.block_on(async {
            tokio::select! {
                biased;
                _ = &mut self.cancel => bail!("Update check cancelled"),
                result = tokio::time::timeout(Duration::from_secs(20), download(etag, now)) =>
                    result.context("Update check timed out")?,
            }
        })
    }
}

fn parse(bytes: &[u8], now: u64) -> Result<Response> {
    let split = bytes.windows(4).position(|w| w == b"\r\n\r\n").context("Missing HTTP headers")?;
    let header = std::str::from_utf8(&bytes[..split])?;
    let status = header.lines().next().and_then(|line| line.split_whitespace().nth(1));
    let field = |key: &str| {
        header
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find_map(|(name, val)| name.eq_ignore_ascii_case(key).then(|| val.trim()))
    };
    match status {
        Some("200") => Ok(Response::Ok(
            bytes[split + 4..].to_vec(),
            field("etag").filter(|v| valid_etag(v)).map(str::to_owned),
        )),
        Some("304") => Ok(Response::Unchanged),
        Some("404") => Ok(Response::Unavailable),
        Some("403" | "429") => {
            let retry = field("retry-after").and_then(|s| s.parse::<u64>().ok());
            let reset = field("x-ratelimit-reset")
                .and_then(|s| s.parse::<u64>().ok())
                .map(|s| s.saturating_sub(now));
            let wait = retry.into_iter().chain(reset).max().unwrap_or(3600).clamp(60, DAY);
            Ok(Response::RateLimited(now.saturating_add(wait)))
        }
        _ => bail!("GitHub could not provide release information"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rate_limit_headers_are_bounded() {
        let now = 1_710_450_000;
        for (status, header, wait) in [
            (429, "Retry-After: 18446744073709551615", DAY),
            (403, "X-RateLimit-Reset: 1710457200000", DAY),
            (429, "Retry-After: 0", 60),
            (403, "Retry-After: 120\r\nX-RateLimit-Reset: 1710457200", 7200),
        ] {
            let raw = format!("HTTP/2 {status}\r\n{header}\r\n\r\n");
            assert!(matches!(parse(raw.as_bytes(), now).unwrap(),
                Response::RateLimited(until) if until == now + wait));
        }
    }

    #[test]
    fn bounded_headers_and_no_redirects() {
        assert!(valid_etag("W/\"v18\""));
        assert!(!valid_etag("\"bad\r\nCookie: value\""));
        assert!(!valid_etag("\"😀\""));
        assert!(parse(b"HTTP/2 302\r\nLocation: https://example.org\r\n\r\n", 0).is_err());
        assert!(matches!(parse(b"HTTP/2 200\r\neTaG: W/\"tag\"\r\n\r\n{}", 0).unwrap(),
            Response::Ok(ref body, Some(ref tag)) if body == b"{}" && tag == "W/\"tag\""));
        assert!(matches!(
            parse(b"HTTP/1.1 304 Not Modified\r\n\r\n", 0).unwrap(),
            Response::Unchanged
        ));
        assert!(matches!(
            parse(b"HTTP/1.1 429 Rate limit\r\nRetry-After: 120\r\n\r\n", 100).unwrap(),
            Response::RateLimited(220)
        ));
        assert!(matches!(
            parse(b"HTTP/2 403\r\nX-RateLimit-Reset: 900\r\n\r\n", 100).unwrap(),
            Response::RateLimited(900)
        ));
    }
}
