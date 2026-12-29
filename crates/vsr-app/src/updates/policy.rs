//! Per-profile release checks. No value from a workspace participates in this policy.
#[cfg(target_os = "linux")]
pub(super) mod linux;
use super::transport::{valid_etag, Response, Transport};
use anyhow::{bail, ensure, Context, Result};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::io::{self, Read};
use std::path::Path;
use vsr_core::AppPaths;
use vsr_workspace::{atomic_write, FileLockGuard, WorkspaceError};

pub(super) const DAY: u64 = 24 * 3600;
const RETRY: u64 = 15 * 60;
const MAX_STATE: u64 = 256 * 1024;

#[derive(Debug, Deserialize, Serialize)]
struct Asset {
    name: String,
    size: u64,
    state: String,
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    published_at: Option<chrono::DateTime<chrono::Utc>>,
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Summary {
    tag: String,
    pub notes: String,
    windows: Option<u64>,
    linux: Option<u64>,
    packages: Option<LinuxDownloads>,
    // Absent from older caches. An empty pair means we actually checked both names.
    macos: Option<MacDownloads>,
}

#[derive(Debug, Deserialize, Serialize)]
struct MacDownloads {
    arm64: Option<u64>,
    x86_64: Option<u64>,
}

#[derive(Debug, Deserialize, Serialize)]
struct LinuxDownloads {
    deb: Option<u64>,
    arch: Option<u64>,
    image: Option<u64>,
}

fn stable(tag: &str) -> Result<Version> {
    ensure!(tag.len() <= 128, "Invalid release tag");
    let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag))?;
    ensure!(version.pre.is_empty(), "This release is a prerelease");
    ensure!(version.build.is_empty(), "This release has build metadata");
    Ok(version)
}

impl Summary {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let r: Release =
            serde_json::from_slice(bytes).context("Invalid GitHub release metadata")?;
        ensure!(
            !r.draft && !r.prerelease && r.published_at.is_some(),
            "No published stable release"
        );
        let v = stable(&r.tag_name)?;
        let size = |name: &str| {
            let mut matching = r.assets.iter().filter(|a| a.name == name);
            let first = matching.next()?;
            (first.state == "uploaded" && first.size > 0 && matching.next().is_none())
                .then_some(first.size)
        };
        // Notes are plain text. Never follow URLs supplied in the response.
        let body = r.body.unwrap_or_default();
        let mut notes = body.chars().filter(|&c| {
            (!c.is_control() || matches!(c, '\n' | '\t'))
                && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        });
        let mut visible: String = notes.by_ref().take(8192).collect();
        if notes.next().is_some() {
            visible.push_str("\n… See the release page for more.");
        }
        Ok(Self {
            tag: r.tag_name,
            windows: size(&format!("vsrustium-{v}-windows-x86_64.zip")),
            linux: size("vsr-app"),
            packages: Some(LinuxDownloads {
                deb: size(&format!("vsrustium_{v}_amd64.deb")),
                arch: size(&format!("vsrustium-{v}-1-x86_64.pkg.tar.zst")),
                image: size(&format!("vsrustium-{v}-x86_64.AppImage")),
            }),
            macos: Some(MacDownloads {
                arm64: size(&format!("vsrustium-{v}-macos-arm64.zip")),
                x86_64: size(&format!("vsrustium-{v}-macos-x86_64.zip")),
            }),
            notes: visible,
        })
    }

    pub fn url(&self) -> String {
        format!("https://github.com/pon4ikisdonut/VSRustium/releases/tag/{}", self.tag)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Platform {
    Windows,
    Linux,
    MacArm,
    MacIntel,
    Source,
}
impl Platform {
    pub fn current() -> Self {
        if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            Self::Windows
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Self::Linux
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Self::MacArm
        } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
            Self::MacIntel
        } else {
            Self::Source
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows x64 ZIP",
            Self::Linux => "Linux x86_64 binary",
            Self::MacArm => "macOS Apple Silicon ZIP",
            Self::MacIntel => "macOS Intel ZIP",
            Self::Source => "Source code",
        }
    }

    fn size(self, release: &Summary) -> Option<u64> {
        match self {
            Self::Windows => release.windows,
            Self::Linux => release.linux,
            Self::MacArm => release.macos.as_ref()?.arm64,
            Self::MacIntel => release.macos.as_ref()?.x86_64,
            Self::Source => None,
        }
    }
}

// An advisory choice for release notifications. Never pass it to the
// verifier or an installer as evidence of ownership or authorization.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Download {
    Build(Platform),
    #[cfg(target_os = "linux")]
    System(linux::Package),
}

impl From<Platform> for Download {
    fn from(platform: Platform) -> Self {
        Self::Build(platform)
    }
}

impl Download {
    pub(super) fn for_host() -> Self {
        let platform = Platform::current();
        #[cfg(target_os = "linux")]
        if platform == Platform::Linux {
            if let Some(package) = linux::detect() {
                return Self::System(package);
            }
        }
        Self::Build(platform)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Build(platform) => platform.label(),
            #[cfg(target_os = "linux")]
            Self::System(package) => package.label(),
        }
    }

    fn accepts_cache(self, cached: &Summary) -> bool {
        match self {
            Self::Build(Platform::MacArm | Platform::MacIntel) => cached.macos.is_some(),
            #[cfg(target_os = "linux")]
            Self::System(linux::Package::Deb | linux::Package::Arch | linux::Package::Image) => {
                cached.packages.is_some()
            }
            _ => true,
        }
    }

    fn size(self, release: &Summary) -> Option<u64> {
        match self {
            Self::Build(platform) => platform.size(release),
            #[cfg(target_os = "linux")]
            Self::System(linux::Package::Deb) => release.packages.as_ref()?.deb,
            #[cfg(target_os = "linux")]
            Self::System(linux::Package::Arch) => release.packages.as_ref()?.arch,
            #[cfg(target_os = "linux")]
            Self::System(linux::Package::Image) => release.packages.as_ref()?.image,
            #[cfg(target_os = "linux")]
            Self::System(linux::Package::Unknown) => None,
        }
    }

    fn needs_asset(self) -> bool {
        #[cfg(target_os = "linux")]
        if self == Self::System(linux::Package::Unknown) {
            return false;
        }
        self != Self::Build(Platform::Source)
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct History {
    last_check: u64,
    next_check: u64,
    limited_until: u64,
    skipped: Option<String>,
    snoozed: Option<(String, u64)>,
    etag: Option<String>,
    cached: Option<Summary>,
}

impl History {
    fn load(path: &Path) -> Result<Self> {
        let file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let mut bytes = vec![];
        file.take(MAX_STATE + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= MAX_STATE, "Update history exceeds the size limit");
        // A torn or obsolete cache is disposable. Settings live in a different file.
        Ok(serde_json::from_slice(&bytes).unwrap_or_default())
    }
    fn save(&self, path: &Path) -> Result<()> {
        atomic_write(path, &serde_json::to_vec(self)?)?;
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct Offer {
    pub release: Summary,
    pub version: String,
    pub skipped: bool,
    pub download: Download,
    pub size: Option<u64>,
    pub pending: bool,
    // Keep ownership across frames, without holding the HTTP check lock.
    _lock: FileLockGuard,
}

#[derive(Debug)]
pub(super) enum Outcome {
    Quiet,
    Busy,
    Disabled,
    Current,
    Unavailable,
    RateLimited,
    Failed(String),
    Offered(Box<Offer>),
    Saved,
}

#[derive(Debug)]
pub(super) struct Report {
    pub outcome: Outcome,
    pub wait: u64,
}

impl Report {
    fn new(outcome: Outcome, wait: u64) -> Self {
        Self { outcome, wait: wait.clamp(1, DAY) }
    }
}

pub(super) enum Request {
    Automatic,
    Manual,
    Remind(String),
    Skip(String),
    Unskip(String),
}

fn mode(paths: &AppPaths, manual: bool) -> Result<bool> {
    let source = match std::fs::read_to_string(paths.settings_path()) {
        Ok(source) => source,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e.into()),
    };
    let value = vsr_config::parse_jsonc_value(&source)?;
    ensure!(value.is_object(), "User settings must be an object");
    match value.get("update.mode") {
        None => Ok(true),
        Some(m) if m == "default" => Ok(true),
        Some(m) if m == "manual" => Ok(manual),
        Some(m) if m == "none" => Ok(false),
        _ => bail!("Check update.mode in User settings"),
    }
}

pub(super) fn check(
    paths: &AppPaths,
    request: Request,
    now: u64,
    installed: &str,
    download: impl Into<Download>,
    transport: &mut impl Transport,
) -> Result<Report> {
    let manual = matches!(request, Request::Manual);
    let checking = matches!(request, Request::Automatic | Request::Manual);
    if checking && !mode(paths, manual)? {
        return Ok(Report::new(Outcome::Disabled, DAY));
    }
    let dir = paths.data_dir.join("updates-v1");
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    }
    let _lock = match FileLockGuard::try_lock_exclusive(&dir.join("check.lock")) {
        Ok(lock) => lock,
        Err(WorkspaceError::FileLocked(_)) => return Ok(Report::new(Outcome::Busy, 60)),
        Err(err) => return Err(err.into()),
    };
    let path = dir.join("history.json");
    let mut history = History::load(&path)?;
    if !checking {
        match request {
            Request::Skip(v) => history.skipped = Some(v),
            Request::Unskip(v) if history.skipped.as_ref() == Some(&v) => history.skipped = None,
            Request::Remind(v) => {
                history.next_check = now.saturating_add(DAY);
                history.snoozed = Some((v, history.next_check));
            }
            _ => {}
        }
        history.save(&path)?;
        return Ok(Report::new(Outcome::Saved, history.next_check.saturating_sub(now)));
    }
    // Older versions copied the same unbounded reset time into both deadlines.
    // Ignore either deadline after clock rollback or beyond our scheduling horizon.
    if history.last_check <= now {
        let limited = history.limited_until.saturating_sub(now);
        if (1..=DAY).contains(&limited) {
            return Ok(Report::new(Outcome::RateLimited, limited));
        }
        let scheduled = history.next_check.saturating_sub(now);
        if !manual && (1..=DAY).contains(&scheduled) {
            return Ok(Report::new(Outcome::Quiet, scheduled));
        }
    }
    history.limited_until = 0;
    // A 304 cannot supply architecture or package data missing in an older cache.
    let download = download.into();
    let reusable = history.cached.as_ref().is_some_and(|cached| download.accepts_cache(cached));
    let etag = history.etag.as_deref().filter(|s| reusable && valid_etag(s));
    let response = transport.get(etag, now);
    history.last_check = now;
    history.next_check = now.saturating_add(RETRY);
    let result = match response {
        Ok(Response::Ok(data, etag)) => Summary::parse(&data).map(|release| {
            history.etag = etag;
            history.cached = Some(release);
        }),
        Ok(Response::Unchanged) if etag.is_some() => Ok(()),
        Ok(Response::Unchanged) => {
            history.etag = None;
            Err(anyhow::anyhow!("No cached release available"))
        }
        Ok(Response::RateLimited(until)) => {
            history.limited_until = until;
            history.next_check = until;
            history.save(&path)?;
            return Ok(Report::new(Outcome::RateLimited, until.saturating_sub(now)));
        }
        Ok(Response::Unavailable) => {
            history.cached = None;
            history.etag = None;
            history.next_check = now.saturating_add(DAY);
            history.save(&path)?;
            return Ok(Report::new(Outcome::Unavailable, DAY));
        }
        Err(err) => Err(err),
    };
    if let Err(err) = result {
        history.etag = None;
        history.save(&path)?;
        return Ok(Report::new(Outcome::Failed(err.to_string()), RETRY));
    }
    let release = history.cached.as_ref().context("Missing release metadata")?;
    // Revalidate the on-disk tag on 304 as well. A cache entry cannot select a URL.
    let version = match stable(&release.tag) {
        Ok(version) => version,
        Err(err) => {
            history.etag = None;
            history.cached = None;
            history.save(&path)?;
            return Err(err);
        }
    };
    let newer = version.cmp_precedence(&Version::parse(installed)?).is_gt();
    let size = download.size(release);
    let pending = newer && download.needs_asset() && size.is_none();
    let wait = if pending { RETRY } else { DAY };
    history.next_check = now.saturating_add(wait);
    history.save(&path)?;
    if !newer {
        return Ok(Report::new(Outcome::Current, wait));
    }
    let version = version.to_string();
    let skipped = history.skipped.as_ref() == Some(&version);
    let snoozed = history.snoozed.as_ref().is_some_and(|(v, t)| v == &version && *t > now);
    if !manual && (pending || skipped || snoozed) {
        return Ok(Report::new(Outcome::Quiet, wait));
    }
    let lock = match FileLockGuard::try_lock_exclusive(&dir.join("offer.lock")) {
        Ok(lock) => lock,
        Err(WorkspaceError::FileLocked(_)) => return Ok(Report::new(Outcome::Busy, wait)),
        Err(err) => return Err(err.into()),
    };
    Ok(Report::new(
        Outcome::Offered(Box::new(Offer {
            release: history.cached.context("Missing release metadata")?,
            version,
            skipped,
            download,
            size,
            pending,
            _lock: lock,
        })),
        wait,
    ))
}
