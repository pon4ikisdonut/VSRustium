//! Optional offline cross-check with an actual release. Point the variable at
//! an ordinary directory holding release.json from GitHub and its seven files.
use super::{check, profile, Fake, Outcome, Platform, Request, Response, INSTALLED, NOW};
use crate::updates::{compare::Verdict, policy::Download};
use anyhow::Result;
use std::path::PathBuf;

#[test]
fn compare_published_files_when_requested() -> Result<()> {
    let Some(dir) = std::env::var_os("VSRUSTIUM_TEST_RELEASE_FIXTURE").map(PathBuf::from) else {
        return Ok(());
    };
    let (_profile, paths) = profile();
    let mut fake = Fake::default();
    let release = std::fs::read(dir.join("release.json"))?;
    fake.reply = Some(Response::Ok(release, Some("\"release\"".into())));
    let targets = [
        Download::Build(Platform::Windows),
        Download::Build(Platform::Linux),
        Download::Build(Platform::MacArm),
        Download::Build(Platform::MacIntel),
        #[cfg(target_os = "linux")]
        Download::System(super::super::policy::linux::Package::Deb),
        #[cfg(target_os = "linux")]
        Download::System(super::super::policy::linux::Package::Arch),
        #[cfg(target_os = "linux")]
        Download::System(super::super::policy::linux::Package::Image),
    ];
    let mut files = std::collections::BTreeSet::new();
    for (i, target) in targets.into_iter().enumerate() {
        let report = check(&paths, Request::Manual, NOW + i as u64, INSTALLED, target, &mut fake)?;
        let Outcome::Offered(offer) = report.outcome else {
            panic!("missing offer for {target:?}")
        };
        let expected = offer.comparison().expect("missing GitHub digest");
        assert!(files.insert(expected.name.clone()));
        let mut bytes = 0;
        let result = expected.check(&dir.join(&expected.name), |n| {
            bytes = n;
            true
        });
        assert_eq!(result, Verdict::Matched, "{}", expected.name);
        assert_eq!(bytes, expected.size);
        eprintln!("Matched {} ({bytes} bytes)", expected.name);
        fake.reply = Some(Response::Unchanged);
    }
    assert!(fake.requests[0].is_none());
    assert!(fake.requests[1..].iter().all(|etag| etag.as_deref() == Some("\"release\"")));
    Ok(())
}
